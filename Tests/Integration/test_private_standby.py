import base64
import contextlib
import hashlib
import json
import os
from pathlib import Path
import select
import shutil
import socket
import socketserver
import ssl
import struct
import subprocess
import tempfile
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from unittest.mock import patch

from test_core import Engine, LocalServer, group, node, server, verify
from test_private_proxy import LOCAL, issue
from test_udp import associate, frame, udp


class Peer(socketserver.BaseRequestHandler):
    def handle(self):
        try:
            self.request.settimeout(8)
            if self.server.action == "reset":
                self.request.recv(1)
                self.request.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
                self.request.close()
                return
            if self.server.action == "stall":
                self.server.finish.wait(timeout=7)
                return
            raw = self.request
            tls = self.server.tls
            with tls.wrap_socket(raw, server_side=True) if tls else raw as stream:
                head = verify.read_header(stream)
                self.server.hits.append(head.splitlines()[0])
                status = self.server.status
                stream.sendall(f"HTTP/1.1 {status} Result\r\n\r\n".encode())
                if status == 200:
                    while data := stream.recv(1024):
                        stream.sendall(self.server.name.encode() + data)
        except (AssertionError, OSError):
            pass


@unittest.skipUnless(ssl.HAS_TLSv1_3, "Python linked with TLS 1.3 is required")
class PrivateStandby(unittest.TestCase):
    def setUp(self):
        self.ctx = contextlib.ExitStack()
        self.addCleanup(self.ctx.close)
        self.root = Path(self.ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp")))
        self.ctx.enter_context(patch.dict(os.environ, HOME=str(self.root)))
        self.pair = issue(self.root / "identity")
        primary = self.ctx.enter_context(server(Peer, "P"))
        primary.status, primary.action = 200, "reset"
        self.primary = primary
        identity = self.root / f".fastway/identities/{LOCAL}-{primary.port}"
        shutil.copytree(self.pair / "client", identity)
        self.first, self.second = [self.ctx.enter_context(server(Peer, name)) for name in "AB"]
        for backup in (self.first, self.second):
            backup.status, backup.action, backup.tls = 200, "accept", None
        self.nodes = [node("hidden1", self.first), node("hidden2", self.second)]
        self.cache = self.root / ".fastway" / ("a" * 64 + ".yaml")
        self.policy = {"cache": self.cache.stem, "indices": [0, 1], "until": int(time.time()) + 120}
        self.profile = {
            "proxies": [{"name": "Private", "type": "fastway-mtls", "server": LOCAL, "port": primary.port}],
            "proxy-groups": [group("AUTO", ["Private"])], "rules": ["MATCH,AUTO"],
            "x-fastway-preconnect": True, "x-fastway-standby": self.policy,
        }
        self.write_cache()

    def write_cache(self, expires=None, body=None):
        usage = {"Upload": 0, "Download": 0, "Total": 9000,
                 "Expire": self.policy["until"] if expires is None else expires}
        if body is None:
            body = json.dumps({"proxies": self.nodes, "rules": ["MATCH,DIRECT"]}).encode()
        data = ("# Fastway-Usage: " + json.dumps(usage) + "\n").encode() + body
        self.cache.write_bytes(data)
        self.cache.chmod(0o600)
        self.policy["sha256"] = hashlib.sha256(data).hexdigest()

    def restore_primary(self, wrong_identity=False):
        pair = issue(self.root / "wrong") if wrong_identity else self.pair
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.minimum_version = ssl.TLSVersion.TLSv1_3
        tls.verify_mode = ssl.CERT_REQUIRED
        tls.load_verify_locations(self.pair / "server/client-ca.crt")
        tls.load_cert_chain(pair / "server/server.crt", pair / "server/server.key")
        self.primary.tls = tls
        self.primary.action = "accept"

    def start(self):
        self.engine = Engine(self.root, self.profile, {})
        self.engine.start(self.ctx)
        return self.engine

    def open(self, expected):
        conn, header = verify.connect(self.engine.proxy, "example.com:443")
        self.ctx.callback(conn.close)
        self.assertIn("200 OK", header)
        conn.sendall(b"ping")
        self.assertEqual(verify.receive(conn, 5), expected + b"ping")
        return conn

    def denied(self, target="example.com:443"):
        conn, header = verify.connect(self.engine.proxy, target)
        conn.close()
        self.assertNotIn("200 OK", header)

    def test_encoded_standby_obeys_selected_index(self):
        body = "\n".join(f"http://127.0.0.1:{peer.port}#hidden{index}"
                         for index, peer in enumerate([self.first, self.second]))
        self.policy["indices"] = [1]
        self.write_cache(body=base64.b64encode(body.encode()))
        engine = self.start()
        self.assertEqual(engine.status()["standby"]["state"], "ready")
        self.open(b"B").close()
        self.assertFalse(self.first.hits)
        self.assertEqual(len(self.second.hits), 1)

    def test_unsupported_standby_row_cannot_redirect_the_selected_index(self):
        body = (f"[Proxy]\nfirst = unknown, 127.0.0.1, {self.first.port}\n"
                f"second = http, 127.0.0.1, {self.second.port}\n")
        self.policy["indices"] = [0]
        self.write_cache(body=body.encode())
        engine = self.start()
        self.assertEqual(engine.status()["standby"]["state"], "unavailable")
        self.denied()
        self.assertFalse(self.first.hits or self.second.hits)

    def test_h2_pre_auth_outage_still_prefers_recovered_gateway_for_new_requests(self):
        self.profile["proxies"][0]["network"] = "h2"
        self.profile["x-fastway-domestic-direct"] = True
        self.start()
        self.open(b"A").close()
        self.assertEqual(self.engine.status()["quality"]["tlsFailures"], 1)
        self.restore_primary()
        self.open(b"P").close()
        self.assertEqual(len(self.first.hits), 1)
        self.assertFalse(self.second.hits)

    def test_recovers_primary_for_new_requests_while_old_connection_stays_on_backup(self):
        engine = self.start()
        before = engine.status()
        self.assertEqual(before["standby"]["state"], "ready")
        self.assertNotIn("hidden1", json.dumps(before))
        self.assertNotIn(self.policy["sha256"], json.dumps(before))
        conn = self.open(b"A")
        query = f"/updates?catalog={before['catalogRevision']}&rules={before['rulesRevision']}"
        state = json.loads(engine.api(query)[1])
        self.assertNotIn("groups", state)
        self.assertEqual(state["quality"], {"successes": 0, "failures": 0, "standbyRecoveries": 1,
                                             "preconnectHits": 0, "medianDialMs": None,
                                             "tcpFailures": 0, "tlsFailures": 1,
                                             "connectFailures": 0, "backoffWaits": 0})
        self.assertEqual(state["standby"], {"state": "active", "activeCount": 1,
                                            "until": self.policy["until"]})
        trace = json.loads(engine.api("/connections")[1])["connections"][0]["chains"]
        self.assertNotIn("Private", trace)
        self.assertNotIn("hidden1", trace)
        self.restore_primary()
        self.open(b"P").close()
        with verify.socks(engine.proxy, "example.com", 80) as stream:
            stream.sendall(b"pong")
            self.assertEqual(verify.receive(stream, 5), b"Ppong")
        conn.sendall(b"more")
        self.assertEqual(verify.receive(conn, 5), b"Amore")
        conn.close()
        for _ in range(100):
            if engine.status()["standby"]["state"] == "ready":
                break
            time.sleep(0.01)
        self.assertEqual(engine.status()["standby"]["activeCount"], 0)
        self.assertEqual(engine.status()["quality"]["successes"], 2)
        self.assertEqual(engine.status()["quality"]["standbyRecoveries"], 1)
        self.assertEqual(len(self.first.hits), 1)
        self.assertFalse(self.second.hits)

    def test_tcp_refusals_pace_next_request_and_recovered_primary_wins(self):
        self.profile["x-fastway-preconnect"] = False
        self.restore_primary()
        engine = self.start()
        # On macOS a bound, non-listening port times out. Close it to get TCP refusals.
        old = self.primary
        old.shutdown()
        old.server_close()
        self.open(b"A").close()
        before_second = time.monotonic()
        self.open(b"A").close()
        primary = self.ctx.enter_context(LocalServer(old.server_address, Peer))
        primary.name, primary.status, primary.hits = "P", 200, []
        primary.action, primary.tls = "accept", old.tls
        primary.timeout = 4
        with ThreadPoolExecutor(max_workers=1) as pool:
            request = pool.submit(self.open, b"P")
            primary.handle_request()
            self.assertGreaterEqual(time.monotonic() - before_second, 0.2)
            request.result().close()
        quality = engine.status()["quality"]
        self.assertEqual(quality["tcpFailures"], 2)
        self.assertEqual(quality["tlsFailures"], 0)
        self.assertEqual(quality["connectFailures"], 0)
        self.assertEqual(quality["standbyRecoveries"], 2)
        self.assertEqual(quality["failures"], 0)
        self.assertEqual(quality["backoffWaits"], 1)
        self.assertEqual(len(self.first.hits), 2)
        self.assertFalse(self.second.hits)
        self.assertEqual(len(primary.hits), 1)
        self.assertFalse(select.select([primary], [], [], 0.35)[0], "unexpected idle gateway dial")

    def test_refusals_and_destination_errors_do_not_reach_subscription(self):
        self.restore_primary()
        self.start()
        self.open(b"P").close()
        for code in (400, 403, 502):
            self.primary.status = code
            self.denied()
        quality = self.engine.status()["quality"]
        self.assertEqual(quality["connectFailures"], 3)
        self.assertEqual(quality["failures"], 3)
        self.assertEqual(quality["backoffWaits"], 0)
        self.assertFalse(self.first.hits or self.second.hits)

    def test_wrong_certificate_never_switches(self):
        self.restore_primary(wrong_identity=True)
        self.start()
        self.denied()
        self.assertEqual(self.engine.status()["quality"]["failures"], 1)
        self.assertEqual(self.engine.status()["quality"]["tlsFailures"], 1)
        self.assertFalse(self.first.hits or self.second.hits)

    def test_handshake_timeout_uses_secondary_if_first_backup_fails(self):
        self.primary.action = "stall"
        self.first.status = 503
        self.start()
        self.open(b"B").close()
        quality = self.engine.status()["quality"]
        self.assertEqual(quality["tlsFailures"], 1)
        self.assertEqual(quality["connectFailures"], 0)
        self.assertEqual(quality["standbyRecoveries"], 1)
        self.assertEqual(len(self.first.hits), 1)
        self.assertEqual(len(self.second.hits), 1)

    def test_ineligible_destinations_and_latency_checks_do_not_use_standby(self):
        engine = self.start()
        before = engine.status()["quality"]
        engine.api("/groups/AUTO/nodes/Private/probe", "PUT")
        self.assertEqual(engine.status()["quality"], before)
        for target in ("127.0.0.1:443", "host.local:443", "10.0.0.1:80", "localhost:443",
                       "192.0.2.1:80", "169.254.169.254:80", "example.com:22", "[::1]:443"):
            self.denied(target)
        self.assertFalse(self.first.hits or self.second.hits)

    def test_no_automatic_direct_even_with_optimized_rules_or_failed_probes(self):
        self.profile["x-fastway-optimized"] = True
        engine = self.start()
        self.assertEqual(engine.status()["rules"], ["MATCH,AUTO"])
        for kind in ("select", "fallback", "url-test"):
            self.profile["proxy-groups"] = [group("AUTO", ["Private", "DIRECT"], kind=kind)]
            self.assertNotEqual(engine.reload(self.profile), 204)
        self.profile["proxy-groups"] = [dict(group("AUTO", ["Private"]), **{"empty-fallback": "DIRECT"})]
        self.assertNotEqual(engine.reload(self.profile), 204)

    def test_udp_never_uses_ready_tcp_standbys(self):
        self.profile["x-fastway-preconnect"] = False
        self.profile["proxies"][0]["udp"] = True
        self.restore_primary()
        self.primary.status = 403
        engine = self.start()
        self.assertEqual(engine.status()["standby"]["state"], "ready")
        for action in ("accept", "reset"):
            self.primary.action = action
            control, relay = associate(engine.proxy)
            with self.subTest(action=action), control, udp() as client:
                client.sendto(frame(("private-media.test", 443), b"test"), relay)
                client.settimeout(0.4)
                with self.assertRaises(socket.timeout):
                    client.recv(1024)
                self.assertFalse(self.first.hits or self.second.hits)
                self.assertEqual(engine.status()["standby"]["activeCount"], 0)
        self.assertEqual(self.primary.hits, ["CONNECT 192.0.2.1:65535 HTTP/1.1"])

    def test_expiry_during_primary_handshake_never_starts_backup(self):
        self.primary.action = "stall"
        self.policy["until"] = int(time.time()) + 2
        engine = self.start()
        self.assertEqual(engine.status()["standby"]["state"], "ready")
        self.denied()
        self.assertEqual(engine.status()["standby"]["state"], "expired")
        self.assertFalse(self.first.hits or self.second.hits)

    def test_provider_expiry_closes_active_stream_and_blocks_new_requests(self):
        cutoff = int(time.time()) + 3
        self.write_cache(cutoff)
        engine = self.start()
        conn = self.open(b"A")
        self.assertEqual(engine.status()["standby"]["until"], cutoff)
        conn.settimeout(5)
        try:
            self.assertEqual(conn.recv(1), b"")
        except ConnectionResetError:
            pass
        self.assertGreaterEqual(time.time() + 0.05, cutoff)
        self.denied()
        self.assertEqual(engine.status()["standby"]["state"], "expired")
        self.assertEqual(len(self.first.hits), 1)
        self.assertFalse(self.second.hits)
        self.restore_primary()
        self.open(b"P").close()

    def test_profile_cutoff_cannot_be_extended_by_provider_or_reload(self):
        self.policy["until"] = int(time.time()) - 1
        engine = self.start()
        self.assertEqual(engine.status()["standby"]["state"], "expired")
        self.policy["until"] += 90
        self.assertNotEqual(engine.reload(self.profile), 204)
        self.denied()
        self.assertFalse(self.first.hits or self.second.hits)

    def test_bad_cache_loses_only_the_standby(self):
        self.cache.write_bytes(self.cache.read_bytes() + b"\n")
        engine = self.start()
        self.assertEqual(engine.status()["standby"]["state"], "unavailable")
        self.denied()
        self.restore_primary()
        self.open(b"P").close()
        self.assertFalse(self.first.hits or self.second.hits)

    def test_disconnected_catalog_shows_cutoff_without_cache_identity(self):
        engine = Engine(self.root, self.profile, {})
        data = subprocess.check_output(engine.command + ["--subscription-catalog"], timeout=5)
        catalog = json.loads(data)
        self.assertEqual(catalog["standbyUntil"], self.policy["until"])
        self.assertEqual(catalog["providers"], [])
        for field in ("cache", "sha256"):
            self.assertNotIn(self.policy[field].encode(), data)
        self.assertNotIn(b"hidden1", data)
        self.assertFalse(self.first.hits or self.second.hits)


if __name__ == "__main__":
    unittest.main()
