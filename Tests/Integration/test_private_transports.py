from concurrent.futures import ThreadPoolExecutor
import contextlib
import hashlib
import json
import select
import shutil
import socket
import socketserver
import ssl
import subprocess
import time
import unittest

from test_core import Engine, by_file, group, node, server, verify
from test_private_h2 import MultiplexPeer, StandbyPeer, h2
from test_private_proxy import GatewayTestCase, LOCAL, SERVER, context, issue


API = "/private/transports"
COMPARE = API + "/compare"


def profile(port):
    return {
        "proxies": [{"name": "Private", "type": "fastway-mtls", "server": LOCAL,
                     "port": port, "network": "h2"}],
        "proxy-groups": [group("Personal", ["Private"])],
        "rules": ["MATCH,Personal"],
    }


def row(snapshot, identifier):
    return next(entry for entry in snapshot["rows"] if entry["id"] == identifier)


class SwitchPeer(MultiplexPeer):
    def handle(self):
        self.request.settimeout(8)
        try:
            with self.server.tls.wrap_socket(self.request, server_side=True) as sock:
                alpn = sock.selected_alpn_protocol()
                self.server.protocols.append(alpn)
                if alpn == "h2":
                    self.serve(sock)
                elif alpn == "http/1.1":
                    authority = verify.read_header(sock).split()[1]
                    self.server.legacy.append(authority)
                    if authority == "burst.test:443":
                        if len(self.server.legacy) >= 6:
                            self.server.started.set()
                        self.server.finish.wait(timeout=3)
                    sock.sendall(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    if authority == "probe.test:80":
                        verify.read_header(sock)
                        sock.sendall(b"HTTP/1.1 204 OK\r\n\r\n")
                        return
                    while data := sock.recv(1024):
                        sock.sendall(data)
        except (OSError, h2.exceptions.StreamClosedError):
            pass


class ServerAuthOnlyPeer(socketserver.BaseRequestHandler):
    def handle(self):
        self.request.settimeout(3)
        with self.server.tls.wrap_socket(self.request, server_side=True) as sock:
            self.server.hits.append((sock.selected_alpn_protocol(), sock.recv(1)))
            self.server.finish.set()


class BlockedPeer(socketserver.BaseRequestHandler):
    def handle(self):
        self.server.started.set()
        self.server.finish.wait(timeout=5)


class PrivateTransports(GatewayTestCase):
    def install(self, port):
        shutil.copytree(self.pair / "client", self.root / f".fastway/identities/{LOCAL}-{port}")

    def start(self, port, *, auxiliary=None, preconnect=False):
        self.install(port)
        self.backup = self.ctx.enter_context(server(StandbyPeer))
        cache = self.root / ".fastway" / ("b" * 64 + ".yaml")
        until = int(time.time()) + 120
        body = json.dumps({"proxies": [node("standby", self.backup)]})
        cache.write_text('# Fastway-Usage: {"Upload":0,"Download":0,"Total":100,"Expire":%d}\n%s' % (until, body))
        cache.chmod(0o600)
        config = profile(port)
        config["x-fastway-standby"] = {
            "cache": cache.stem, "sha256": hashlib.sha256(cache.read_bytes()).hexdigest(),
            "indices": [0], "until": until,
        }
        config["x-fastway-preconnect"] = preconnect
        if auxiliary is not None:
            config["x-fastway-multi-port"] = auxiliary
        self.engine = Engine(self.root, config, {})
        self.ctx.callback(self.assertEqual, self.backup.hits, [])
        self.engine.start(self.ctx)
        self.assertEqual(self.engine.status()["standby"]["state"], "ready")

    def request(self, method="GET", body=None, path=API):
        code, data = self.engine.api(path, method, body)
        self.assertEqual(code, 200, (method, path))
        return json.loads(data)

    def choose(self, protocol):
        status = self.request("PUT", {"mode": "manual", "protocol": protocol})
        self.assertEqual((status["mode"], status["selected"]), ("manual", protocol))
        self.assertEqual(status["configured"], "h2")
        return status

    def refused(self, authority):
        sock, header = verify.connect(self.engine.proxy, authority)
        sock.close()
        self.assertRegex(header, r"^HTTP/1\.1 502 ")
        self.assertEqual(self.engine.status()["standby"]["activeCount"], 0)

    def test_authorized_selection_does_not_rewrite_profile_or_start_probes(self):
        primary = self.ctx.enter_context(server(StandbyPeer))
        auxiliary = self.ctx.enter_context(server(StandbyPeer))
        self.start(primary.port, auxiliary=auxiliary.port)
        original = self.engine.config.read_bytes()
        self.assertEqual(self.engine.socket.stat().st_mode & 0o777, 0o600)
        for path, method, body in [
            (API, "GET", None), (API, "PUT", {"mode": "manual", "protocol": "http1"}),
            (COMPARE, "POST", {"protocols": ["h2"]}), (COMPARE, "DELETE", None),
            (API + "/history", "DELETE", None),
        ]:
            for token in (None, "wrong"):
                code, _ = verify.local_http(self.engine.control, path, method, token, body)
                self.assertEqual(code, 401, (method, path))
        code, data = verify.local_http(self.engine.control, API, token=self.engine.token)
        self.assertEqual(code, 200)
        initial = json.loads(data)
        self.assertEqual(initial, self.request())
        self.assertEqual((initial["configured"], initial["selected"], initial["mode"]),
                         ("h2", "h2", "default"))
        self.assertIsNone(initial.get("negotiated"))
        self.assertNotIn(LOCAL, data.decode())
        for choice in ({"mode": "manual"}, {"mode": "manual", "protocol": "other"},
                       {"mode": "unknown"}, {"mode": "smart", "protocol": "http1"}):
            self.assertEqual(self.engine.api(API, "PUT", choice)[0], 400)
        for protocols in ([], ["other"], ["h2", "h2"]):
            self.assertEqual(self.engine.api(COMPARE, "POST", {"protocols": protocols})[0], 400)
        self.assertEqual(self.request(), initial)
        self.choose("anytls")
        for mode in ("smart", "fastest", "latency", "stable", "default"):
            status = self.request("PUT", {"mode": mode})
            self.assertEqual((status["mode"], status["selected"]), (mode, "h2"))
            self.assertFalse(status["running"])
        self.assertEqual(self.engine.config.read_bytes(), original)
        self.assertFalse(primary.hits)
        self.assertFalse(auxiliary.hits)

    def test_auxiliary_port_is_local_single_h2_only_and_fixed_during_reload(self):
        self.install(443)
        config = profile(443)
        valid = {**config, "x-fastway-multi-port": 9443}
        self.assertEqual(Engine(self.root, valid, {}).check(), 0)
        for port in (0, 65536):
            invalid = {**config, "x-fastway-multi-port": port}
            self.assertNotEqual(Engine(self.root, invalid, {}).check(), 0)
        for network in ("hysteria2", "tcp"):
            changed = profile(443)
            changed["proxies"][0]["network"] = network
            with contextlib.ExitStack() as stack:
                engine = Engine(self.root, changed, {})
                engine.start(stack)
                self.assertEqual(engine.api(API)[0], 404)
                self.assertEqual(engine.api(API, "PUT", {"mode": "smart"})[0], 404)
                self.assertEqual(engine.api(COMPARE, "POST", {"protocols": ["h2"]})[0], 404)
            changed["x-fastway-multi-port"] = 9443
            self.assertNotEqual(Engine(self.root, changed, {}).check(), 0)
        multi = profile(443)
        multi["proxies"].append(dict(multi["proxies"][0], name="Other"))
        multi["x-fastway-multi-port"] = 9443
        self.assertNotEqual(Engine(self.root, multi, {}).check(), 0)
        provider = {"proxy-providers": {"feed": by_file("feed")}, "x-fastway-multi-port": 9443}
        self.assertNotEqual(Engine(self.root, provider, {"feed": config["proxies"]}).check(), 0)
        engine = Engine(self.root, valid, {})
        engine.start(self.ctx)
        self.assertEqual(engine.reload(config), 400)
        self.assertEqual(engine.api(API)[0], 200)

    def test_comparison_is_single_flight_and_can_be_cancelled_during_handshake(self):
        primary = self.ctx.enter_context(server(BlockedPeer))
        self.start(primary.port)
        job = {"protocols": ["h2"]}
        self.assertTrue(self.request("POST", job, COMPARE)["running"])
        self.assertTrue(primary.started.wait(timeout=3))
        self.assertEqual(self.engine.api(COMPARE, "POST", job)[0], 409)
        self.assertFalse(self.request("DELETE", path=COMPARE)["running"])
        primary.finish.set()
        status = self.request()
        self.assertFalse(status["running"])
        self.assertFalse(row(status, "h2")["history"])
        self.assertIsNone(status.get("negotiated"))

    def listener(self, *, legacy_only=False):
        mock = self.ctx.enter_context(server(SwitchPeer))
        mock.protocols, mock.responses, mock.legacy = [], {}, []
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.minimum_version = ssl.TLSVersion.TLSv1_3
        tls.verify_mode = ssl.CERT_REQUIRED
        tls.load_verify_locations(self.pair / "server/client-ca.crt")
        tls.load_cert_chain(self.pair / "server/server.crt", self.pair / "server/server.key")
        tls.set_alpn_protocols(["http/1.1"] if legacy_only else ["h2", "http/1.1"])
        mock.tls = tls
        return mock

    def peer(self, *, legacy_only=False, preconnect=False, standby=True):
        mock = self.listener(legacy_only=legacy_only)
        if standby:
            self.start(mock.port, preconnect=preconnect)
        else:
            self.install(mock.port)
            self.engine = Engine(self.root, profile(mock.port), {})
            self.engine.start(self.ctx)
        return mock

    def echo(self, authority):
        sock, header = verify.connect(self.engine.proxy, authority)
        self.ctx.callback(sock.close)
        self.assertIn("200 OK", header)
        sock.sendall(b"ping")
        self.assertEqual(verify.receive(sock, 4), b"ping")
        return sock

    @unittest.skipUnless(h2, "requires Python h2")
    def test_generated_gateway_profile_shares_authenticated_connections(self):
        mock = self.listener()
        self.install(mock.port)
        config = subprocess.check_output([SERVER, "profile", LOCAL, "--listen", f"{LOCAL}:{mock.port}"],
                                         text=True, timeout=5)
        self.engine = Engine(self.root, {}, {})
        self.engine.config.write_text(config)
        self.engine.start(self.ctx)
        targets = ["first.example.test:443", "second.example.test:443"]
        for target in targets:
            self.echo(target)
        self.assertEqual(mock.protocols, ["h2"])
        self.assertEqual(mock.hits, targets)
        self.assertEqual(self.request()["negotiated"], "h2")

    @unittest.skipUnless(h2, "requires Python h2")
    def test_switch_bypasses_prepared_h2_and_keeps_the_existing_transfer(self):
        mock = self.peer(preconnect=True)
        target = "chatgpt.com:443"
        first = self.echo(target)
        for _ in range(150):
            if len(mock.hits) >= 2:
                break
            time.sleep(0.01)
        self.assertEqual(mock.hits, [target, target])
        self.assertEqual(self.request()["negotiated"], "h2")
        self.assertIsNone(self.choose("http1").get("negotiated"))
        second = self.echo(target)
        self.assertEqual(self.request()["negotiated"], "http1")
        self.assertIn(target, mock.legacy)
        self.request("PUT", {"mode": "default"})
        self.echo("again.example.com:443")
        status = self.request()
        self.assertEqual((status["selected"], status["negotiated"]), ("h2", "h2"))
        self.assertIn("again.example.com:443", mock.hits)
        for sock in (first, second):
            sock.sendall(b"held")
            self.assertEqual(verify.receive(sock, 4), b"held")

    def test_default_rejects_missing_device_certificate_request_before_application_data(self):
        mock = self.ctx.enter_context(server(ServerAuthOnlyPeer))
        self.start(mock.port)
        for attempt, protocol in enumerate(("h2", "http/1.1"), 1):
            with self.subTest(protocol=protocol):
                tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
                tls.minimum_version = ssl.TLSVersion.TLSv1_3
                tls.num_tickets = 0
                tls.load_cert_chain(self.pair / "server/server.crt", self.pair / "server/server.key")
                tls.set_alpn_protocols([protocol])
                mock.tls = tls
                mock.hits.clear()
                mock.finish.clear()
                self.refused("private.test:443")
                self.assertTrue(mock.finish.wait(timeout=3))
                self.assertEqual(mock.hits, [(protocol, b"")])
                quality = self.engine.status()["quality"]
                self.assertEqual(quality["tlsFailures"], attempt)
                self.assertEqual(quality["connectFailures"], 0)
                self.assertFalse(self.backup.hits)

    @unittest.skipUnless(h2, "requires Python h2")
    def test_manual_h2_refuses_implicit_h1_even_after_legacy_negotiation(self):
        mock = self.peer(legacy_only=True)
        self.echo("legacy.example.com:443")
        self.assertEqual(self.request()["negotiated"], "http1")
        self.choose("h2")
        self.refused("pinned.example.com:443")
        self.assertEqual(mock.legacy, ["legacy.example.com:443"])
        self.assertIsNone(self.request().get("negotiated"))
        self.choose("http1")
        self.echo("explicit.example.com:443")
        self.assertEqual(mock.legacy, ["legacy.example.com:443", "explicit.example.com:443"])

    @unittest.skipUnless(h2, "requires Python h2")
    def test_probe_denial_is_recorded_without_affecting_user_traffic(self):
        mock = self.peer()
        mock.responses["speed.cloudflare.com:443"] = "403"
        self.choose("http1")
        self.echo("held.example.com:443")
        self.request("POST", {"protocols": ["h2"]}, COMPARE)
        for _ in range(200):
            status = self.request()
            if not status["running"]:
                break
            time.sleep(0.01)
        self.assertFalse(status["running"])
        self.assertEqual((status["completed"], status["total"]), (1, 1))
        self.assertEqual((status["selected"], status["negotiated"]), ("http1", "http1"))
        self.assertEqual(mock.hits, ["speed.cloudflare.com:443"])
        measured = row(status, "h2")
        self.assertEqual(measured["attempts"], 0)
        sample, = measured["history"]
        self.assertEqual((sample["attempts"], sample["successes"], sample["failure"]),
                         (1, 0, "connect"))
        self.assertIsNone(sample.get("downloadMbps"))
        fresh = self.request("DELETE", path=API + "/history")
        self.assertEqual((fresh["mode"], fresh["selected"]), ("manual", "http1"))
        self.assertIsNone(fresh.get("negotiated"))
        self.assertTrue(all(not item["history"] and item["attempts"] == 0 for item in fresh["rows"]))

    def gateway(self, flag, port):
        command = [SERVER, flag, "--listen", f"{LOCAL}:{port}",
                   "--credentials-dir", self.pair / "server"]
        process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE)

        def stop():
            if process.poll() is not None:
                process.communicate(timeout=5)
                return
            process.terminate()
            self.assertEqual(process.communicate(timeout=5), (b"", b""))

        self.ctx.callback(stop)
        return process

    def auxiliary(self):
        with socket.socket() as probe, socket.socket(type=socket.SOCK_DGRAM) as udp:
            probe.bind((LOCAL, 0))
            port = probe.getsockname()[1]
            udp.bind((LOCAL, port))
        process = self.gateway("--multi", port)
        for _ in range(100):
            self.assertIsNone(process.poll(), "multi-protocol gateway exited during startup")
            try:
                with verify.dial(port):
                    self.ctx.callback(lambda: self.assertIsNone(process.poll()))
                    return port
            except ConnectionRefusedError:
                time.sleep(0.02)
        self.fail("multi-protocol gateway never accepted a local connection")

    def denied_after_authentication(self, protocol):
        before = self.engine.status()["quality"]["connectFailures"]
        self.refused(f"{LOCAL}:443")
        quality = self.engine.status()["quality"]
        self.assertEqual(quality["connectFailures"], before + 1, quality)
        self.assertEqual(quality["standbyRecoveries"], 0)
        status = self.request()
        self.assertEqual(status["selected"], protocol)
        result = row(status, protocol)
        self.assertEqual(result["successes"], 0)
        self.assertEqual(result["lastFailure"], "connect")

    def test_original_tcp_and_udp_listeners_still_work_across_mode_changes(self):
        port = self.start_server()
        udp = self.gateway("--hysteria2", port)
        self.start(port)
        self.denied_after_authentication("h2")
        for protocol in ("http1", "hysteria2", "h2"):
            self.choose(protocol)
            self.denied_after_authentication(protocol)
        self.request("PUT", {"mode": "default"})
        self.denied_after_authentication("h2")
        self.assertIsNone(udp.poll())

    def test_every_advertised_auxiliary_transport_denies_local_targets_without_fallback(self):
        primary = self.ctx.enter_context(server(StandbyPeer))
        with socket.socket(type=socket.SOCK_DGRAM) as udp:
            udp.bind((LOCAL, primary.port))
            self.start(primary.port, auxiliary=self.auxiliary())
            rows = self.request()["rows"]
            ids = {entry["id"] for entry in rows}
            self.assertEqual(len(rows), len(ids))
            self.assertTrue({"h2", "http1", "hysteria2", "tuic", "h3", "anytls",
                             "vless", "trojan", "ss", "naive", "trusttunnel"} <= ids)
            for protocol in sorted(ids - {"h2", "http1", "hysteria2"}):
                with self.subTest(protocol=protocol):
                    self.choose(protocol)
                    self.denied_after_authentication(protocol)
                    self.assertEqual(row(self.request(), protocol)["attempts"], 1)
            self.assertFalse(select.select([udp], [], [], 0)[0], "unexpected primary UDP dial")
        self.assertFalse(primary.hits, "unexpected primary TCP dial")

    def test_wrong_ip_on_authenticated_auxiliary_certificate_is_terminal(self):
        self.pair = issue(self.root / "wrong-ip", "192.0.2.1")
        primary = self.ctx.enter_context(server(StandbyPeer))
        self.start(primary.port, auxiliary=self.auxiliary())
        for protocol, stage in (("anytls", "tlsFailures"), ("tuic", "quicFailures")):
            with self.subTest(protocol=protocol):
                self.choose(protocol)
                self.refused(f"{LOCAL}:443")
                quality = self.engine.status()["quality"]
                self.assertEqual(quality[stage], 1, quality)
                self.assertEqual(quality["connectFailures"], 0)
        self.assertFalse(primary.hits)

    def test_manual_outage_does_not_use_the_primary_or_an_eligible_standby(self):
        primary = self.ctx.enter_context(server(StandbyPeer))
        with socket.socket() as unavailable:
            unavailable.bind((LOCAL, 0))
            self.start(primary.port, auxiliary=unavailable.getsockname()[1])
            self.choose("anytls")
            self.refused("unavailable.example.com:443")
            self.assertEqual(self.engine.status()["quality"]["tcpFailures"], 1)
            self.assertFalse(primary.hits)

    def test_auxiliary_tcp_requires_device_certificate_tls13_and_exact_alpn(self):
        port = self.auxiliary()
        protocol = "fastway-socks/5"

        def greet(tls, offered):
            tls.set_alpn_protocols(offered)
            with verify.dial(port) as raw, tls.wrap_socket(raw, server_hostname=LOCAL) as sock:
                sock.settimeout(2)
                sock.sendall(b"\x05\x01\x00")
                if not (first := sock.recv(1)):
                    return b""
                self.assertEqual(sock.selected_alpn_protocol(), protocol)
                self.assertEqual(first + verify.receive(sock, 1), b"\x05\x00")
                sock.sendall(b"\x05\x01\x00\x01\x7f\x00\x00\x01\x01\xbb")
                return verify.receive(sock, 10)

        wrong = issue(self.root / "untrusted")
        legacy = context(self.pair, self.pair)
        legacy.maximum_version = ssl.TLSVersion.TLSv1_2
        for name, tls, offered in [
            ("missing", context(self.pair), [protocol]),
            ("untrusted", context(self.pair, wrong), [protocol]),
            ("old TLS", legacy, [protocol]),
            ("unknown ALPN", context(self.pair, self.pair), ["h2"]),
            ("no ALPN", context(self.pair, self.pair), []),
        ]:
            with self.subTest(name=name):
                try:
                    answer = greet(tls, offered)
                except (ssl.SSLError, ConnectionError):
                    continue
                self.assertEqual(answer, b"")
        self.assertEqual(greet(context(self.pair, self.pair), [protocol]),
                         b"\x05\x02\x00\x01" + b"\x00" * 6)

    @unittest.skipUnless(h2, "requires Python h2")
    def test_pinning_private_first_in_a_fallback_group_never_uses_other_routes(self):
        mock = self.peer(standby=False)
        config = json.loads(self.engine.config.read_text())
        config["proxy-groups"] = [group("Personal", ["Private", "DIRECT"], kind="fallback")]
        self.assertEqual(self.engine.reload(config), 204)
        self.choose("http1")
        self.echo("pinned.example.com:443")
        self.assertIn("pinned.example.com:443", mock.legacy)
        self.assertNotIn("pinned.example.com:443", mock.hits)
        self.choose("socks4")
        failed = self.request("PUT", path="/groups/Personal/nodes/Private/probe")
        self.assertIsNone(failed["delay"])
        self.assertEqual(self.engine.status()["groups"][0]["current"], "Private")
        sock, header = verify.connect(self.engine.proxy, "pinned.example.com:443")
        sock.close()
        self.assertRegex(header, r"^HTTP/1\.1 502 ")
        self.assertNotIn("pinned.example.com:443", mock.hits)

    @unittest.skipUnless(h2, "requires Python h2")
    def test_handshakes_remain_bounded_until_the_gateway_acknowledges_connect(self):
        mock = self.peer()
        self.choose("http1")

        def request():
            sock, header = verify.connect(self.engine.proxy, "burst.test:443")
            with sock:
                self.assertIn("200 OK", header)
                sock.sendall(b"ping")
                self.assertEqual(verify.receive(sock, 4), b"ping")

        with ThreadPoolExecutor(max_workers=18) as pool:
            jobs = [pool.submit(request) for _ in range(18)]
            try:
                self.assertTrue(mock.started.wait(2))
                time.sleep(0.15)
                self.assertEqual(len(mock.legacy), 6)
            finally:
                mock.finish.set()
            for job in jobs:
                job.result()
        self.assertEqual(len(mock.legacy), 18)

    @unittest.skipUnless(h2, "requires Python h2")
    def test_node_probe_follows_pin_and_switch_discards_old_delay(self):
        mock = self.peer()
        self.choose("http1")
        path = "/groups/Personal/nodes/Private/probe"
        probe = self.request("PUT", path=path)
        self.assertIsNotNone(probe["delay"])
        self.assertEqual(mock.legacy, ["probe.test:80"])
        self.assertFalse(mock.hits)
        self.assertIsNotNone(self.engine.status()["groups"][0]["nodes"][0]["delay"])
        self.assertIsNone(self.request().get("negotiated"))
        self.choose("h2")
        self.assertIsNone(self.engine.status()["groups"][0]["nodes"][0]["delay"])

    def test_pinning_preserves_explicit_direct_and_reject_rules(self):
        primary = self.ctx.enter_context(server(StandbyPeer))
        auxiliary = self.ctx.enter_context(server(StandbyPeer))
        self.start(primary.port, auxiliary=auxiliary.port)
        before = self.choose("vless")
        config = json.loads(self.engine.config.read_text())
        config["rules"] = ["DOMAIN,blocked.test,REJECT", "MATCH,DIRECT"]
        self.assertEqual(self.engine.reload(config), 204)
        with server(verify.Echo) as echo, verify.socks(self.engine.proxy, LOCAL, echo.port) as sock:
            sock.sendall(b"direct")
            self.assertEqual(verify.receive(sock, 6), b"direct")
        sock, response = verify.connect(self.engine.proxy, "blocked.test:443")
        sock.close()
        self.assertRegex(response, r"^HTTP/1\.1 403 ")
        self.assertEqual(self.request(), before)
        self.assertFalse(primary.hits)
        self.assertFalse(auxiliary.hits)


if __name__ == "__main__":
    unittest.main()
