"""Paired WireGuard controls and encrypted first flight on loopback, without a TUN."""
import base64
import contextlib
import hashlib
import json
import select
import shutil
import subprocess
import time
import unittest

from test_core import Engine, node, server, verify
from test_private_h2 import StandbyPeer
from test_private_proxy import GatewayTestCase, LOCAL, OPENSSL
from test_private_transports import API, COMPARE, profile, row
from test_udp import associate, frame, udp


PORT = "x-fastway-wireguard-port"
MANUAL = {"mode": "manual", "protocol": "wireguard"}
COMPARE_WG = {"protocols": ["wireguard"]}


def ephemeral_key(*, public):
    key = subprocess.run([OPENSSL, "genpkey", "-algorithm", "X25519", "-outform", "DER"],
                         capture_output=True, check=True, timeout=5).stdout
    if public:
        key = subprocess.run([OPENSSL, "pkey", "-inform", "DER", "-pubout", "-outform", "DER"],
                             input=key, capture_output=True, check=True, timeout=5).stdout
    # The last 32 bytes of these OpenSSL X25519 PKCS#8 and SPKI encodings are the raw key.
    return base64.b64encode(key[-32:]).decode("ascii")


class PrivateWireGuard(GatewayTestCase):
    def setUp(self):
        super().setUp()
        self.primary = self.ctx.enter_context(server(StandbyPeer))
        self.endpoint = self.ctx.enter_context(udp())
        if self.endpoint.getsockname()[1] == self.primary.port:
            self.endpoint = self.ctx.enter_context(udp())
        self.port = self.endpoint.getsockname()[1]
        self.config = profile(self.primary.port)
        self.config[PORT] = self.port
        directory = self.root / ".fastway/identities" / f"{LOCAL}-{self.primary.port}"
        shutil.copytree(self.pair / "client", directory)
        self.key = directory / "wireguard.key"
        self.metadata = directory / "wireguard.json"
        self.key.write_text(ephemeral_key(public=False) + "\n")
        self.metadata.write_text(json.dumps({"address": "10.207.72.2", "public-key": ephemeral_key(public=True)}))
        for path in (self.key, self.metadata):
            path.chmod(0o600)
        self.ctx.callback(self.assertEqual, self.primary.hits, [])

    def start(self, stack, config):
        engine = Engine(self.root, config, {})
        engine.start(stack)
        return engine

    def request(self, engine, method="GET", body=None, path=API):
        code, response = engine.api(path, method, body)
        self.assertEqual(code, 200, (method, path))
        return json.loads(response)

    def assert_quiet(self):
        self.assertFalse(select.select([self.endpoint], [], [], 0.15)[0], "unexpected UDP dial")

    def assert_handshake(self):
        packet, address = self.endpoint.recvfrom(2048)
        self.assertEqual(address[0], LOCAL)
        self.assertEqual((len(packet), packet[:4]), (148, b"\x01\0\0\0"))

    def unavailable(self, config):
        with contextlib.ExitStack() as stack:
            engine = self.start(stack, config)
            initial = self.request(engine)
            self.assertEqual(initial["selected"], "h2")
            ids = [entry["id"] for entry in initial["rows"]]
            self.assertNotIn("wireguard", ids)
            self.assertEqual(engine.api(API, "PUT", MANUAL)[0], 400)
            self.assertEqual(engine.api(COMPARE, "POST", COMPARE_WG)[0], 400)
            self.assertEqual(self.request(engine), initial)
            return ids

    def test_requires_opt_in_and_private_regular_files(self):
        legacy = profile(self.primary.port)
        ids = self.unavailable(legacy)
        for path in (self.key, self.metadata):
            with self.subTest(file=path.name):
                path.chmod(0o644)
                self.assertEqual(self.unavailable(self.config), ids)
                path.chmod(0o600)
                saved = path.rename(path.with_name(path.name + ".saved"))
                self.assertEqual(self.unavailable(self.config), ids)
                path.symlink_to(saved)
                self.assertEqual(self.unavailable(self.config), ids)
                path.unlink()
                saved.rename(path)
        engine = self.start(self.ctx, self.config)
        snapshot = self.request(engine)
        self.assertCountEqual([entry["id"] for entry in snapshot["rows"]], ids + ["wireguard"])
        wg = row(snapshot, "wireguard")
        self.assertEqual((wg["label"], wg["udpPort"]), ("WireGuard", self.port))
        self.assertEqual(engine.reload(legacy), 400)
        self.assert_quiet()

    def test_selection_is_ephemeral_and_respects_explicit_routes(self):
        self.config["rules"] = ["DOMAIN,blocked.test,REJECT", "IP-CIDR,127.0.0.0/8,DIRECT,no-resolve",
                                "MATCH,Personal"]
        engine = self.start(self.ctx, self.config)
        original = engine.config.read_bytes()
        initial = self.request(engine)
        self.assertEqual((initial["configured"], initial["mode"], initial["selected"]), ("h2", "default", "h2"))
        chosen = self.request(engine, "PUT", MANUAL)
        self.assertEqual((chosen["configured"], chosen["mode"], chosen["selected"]), ("h2", "manual", "wireguard"))
        self.assertTrue(engine.status()["groups"][0]["nodes"][0].get("udp"))
        with server(verify.Echo) as echo, verify.socks(engine.proxy, LOCAL, echo.port) as sock:
            sock.sendall(b"ping")
            self.assertEqual(verify.receive(sock, 4), b"ping")
        sock, header = verify.connect(engine.proxy, "blocked.test:443")
        sock.close()
        self.assertRegex(header, r"^HTTP/1\.1 403 ")
        for mode in ("smart", "default"):
            status = self.request(engine, "PUT", {"mode": mode})
            self.assertEqual((status["mode"], status["selected"]), (mode, "h2"))
            self.assertFalse(engine.status()["groups"][0]["nodes"][0].get("udp"))
        self.assertEqual(engine.config.read_bytes(), original)
        self.assert_quiet()

    def test_comparison_uses_only_the_pinned_udp_peer_without_switching(self):
        engine = self.start(self.ctx, self.config)
        status = self.request(engine, "POST", COMPARE_WG, COMPARE)
        self.assertTrue(status["running"])
        self.assertEqual(status["total"], 1)
        self.assert_handshake()
        stopped = self.request(engine, "DELETE", path=COMPARE)
        self.assertFalse(stopped["running"])
        self.assertEqual((stopped["mode"], stopped["selected"]), ("default", "h2"))
        self.assertIsNone(stopped.get("negotiated"))
        self.assertFalse(row(stopped, "wireguard")["history"])

    def test_failed_handshake_never_falls_back_to_h2_or_standby(self):
        backup = self.ctx.enter_context(server(StandbyPeer))
        cache = self.root / ".fastway" / ("b" * 64 + ".yaml")
        until = int(time.time()) + 120
        body = json.dumps({"proxies": [node("standby", backup)]})
        cache.write_text('# Fastway-Usage: {"Upload":0,"Download":0,"Total":100,"Expire":%d}\n%s' % (until, body))
        cache.chmod(0o600)
        self.config["x-fastway-standby"] = {
            "cache": cache.stem, "sha256": hashlib.sha256(cache.read_bytes()).hexdigest(),
            "indices": [0], "until": until,
        }
        engine = self.start(self.ctx, self.config)
        self.assertEqual(engine.status()["standby"]["state"], "ready")
        self.request(engine, "PUT", MANUAL)
        sock, header = verify.connect(engine.proxy, "10.0.0.1:443")
        sock.close()
        self.assertRegex(header, r"^HTTP/1\.1 502 ")
        self.assert_quiet()
        with verify.dial(engine.proxy) as sock:
            sock.settimeout(18)
            sock.sendall(b"CONNECT unavailable.example.com:443 HTTP/1.1\r\nHost: unavailable.example.com:443\r\n\r\n")
            self.assert_handshake()
            self.assertRegex(verify.read_header(sock), r"^HTTP/1\.1 502 ")
        self.assertEqual(self.request(engine)["selected"], "wireguard")
        self.assertEqual(engine.status()["quality"]["standbyRecoveries"], 0)
        self.assertFalse(backup.hits)

    def test_group_can_disallow_udp_even_when_wireguard_is_selected(self):
        self.config["proxy-groups"][0]["disable-udp"] = True
        self.config["proxies"][0]["udp"] = True
        self.assert_udp_disabled()

    def test_node_can_disallow_udp_on_both_private_paths(self):
        self.config["proxies"][0]["udp"] = False
        self.assert_udp_disabled()

    def assert_udp_disabled(self):
        engine = self.start(self.ctx, self.config)
        with udp() as client:
            control, relay = associate(engine.proxy)
            with control:
                for choice in ({"mode": "default"}, MANUAL, {"mode": "manual", "protocol": "http1"}):
                    self.request(engine, "PUT", choice)
                    self.assertFalse(engine.status()["groups"][0]["nodes"][0].get("udp"))
                    client.sendto(frame(("unavailable.example.com", 443), b"sample"), relay)
                    self.assert_quiet()
                    self.assertEqual(self.primary.hits, [])

    def test_udp_depends_on_active_transport(self):
        engine = self.start(self.ctx, self.config)
        with udp() as client:
            control, relay = associate(engine.proxy)
            with control:
                data = frame(("unavailable.example.com", 443), b"sample")
                client.sendto(data, relay)
                self.assert_quiet()
                self.request(engine, "PUT", MANUAL)
                client.sendto(data, relay)
                self.assert_handshake()


if __name__ == "__main__":
    unittest.main()
