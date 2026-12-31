"""Run the shipped profiles with two independent sources and synthetic loopback peers."""
import contextlib
import json
import os
from pathlib import Path
import select
import shutil
import socketserver
import ssl
import subprocess
import tempfile
import time
import unittest
from unittest.mock import patch

from test_core import CatalogSubscription, Engine, node, server, verify
from test_private_h2 import MultiplexPeer, h2
from test_private_proxy import LOCAL, issue
from test_udp import associate, frame, udp


PROBE = "probe.example.com:80"
ASSET = "downloads.example.com:443"
WORK = "work-b.example.com:443"
MAIN = "home.example.com:443"
HEALTHY = b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n"


class PublicPeer(socketserver.StreamRequestHandler):
    def handle(self):
        self.request.settimeout(10)
        if self.server.name == "HTTP":
            fields = self.rfile.readline(1024).split()
            if not fields:
                return
            assert fields[0] == b"CONNECT"
            authority = fields[1].decode()
            self.headers()
            if authority != PROBE and self.server.drop:
                self.server.hits.append(authority)
                return
            self.wfile.write(b"HTTP/1.1 200 OK\r\n\r\n")
        else:
            assert self.rfile.read(3) == b"\x05\x01\x00"
            self.wfile.write(b"\x05\x00")
            command = self.rfile.read(4)
            if command == b"\x05\x03\x00\x01":
                self.rfile.read(6)
                self.server.hits.append("UDP")
                self.wfile.write(b"\x05\x00\x00" + frame(self.server.relay.getsockname(), b"")[3:])
                self.rfile.read(1)
                return
            assert command == b"\x05\x01\x00\x03"
            host = self.rfile.read(self.rfile.read(1)[0]).decode()
            authority = f"{host}:{int.from_bytes(self.rfile.read(2), 'big')}"
            self.wfile.write(b"\x05\x00\x00\x01\x7f\x00\x00\x01\x1f\x40")
        self.server.hits.append(authority)
        if authority == PROBE:
            assert self.rfile.readline(1024).startswith(b"GET /ok ")
            self.headers()
            if self.server.delay:
                time.sleep(self.server.delay)
            self.wfile.write(HEALTHY if self.server.healthy else b"HTTP/1.1 503 Down\r\n\r\n")
            return
        while line := self.rfile.readline(128):
            if line == b"bulk\n":
                self.wfile.write(b"x" * (8 * 1024 * 1024))
            elif line == b"route\n":
                self.wfile.write(self.server.name.encode() + b"\n")

    def headers(self):
        while self.rfile.readline(1024) not in (b"\r\n", b""):
            pass


class AdaptiveRouting(unittest.TestCase):
    def setUp(self):
        self.ctx = contextlib.ExitStack()
        self.addCleanup(self.ctx.close)
        self.root = Path(self.ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp")))
        self.ctx.enter_context(patch.dict(os.environ, HOME=str(self.root)))
        self.http, self.socks = [self.ctx.enter_context(server(PublicPeer, n)) for n in ("HTTP", "SOCKS")]
        self.http.healthy, self.socks.healthy = True, False
        self.http.drop = False
        self.http.delay = self.socks.delay = 0
        self.socks.relay = self.ctx.enter_context(udp())
        self.a, self.b = [self.ctx.enter_context(server(CatalogSubscription)) for _ in range(2)]
        self.a.nodes = [node("shared", self.http)]
        self.b.nodes = [dict(node("shared", self.socks), type="socks5", udp=True)]
        self.a.status = self.b.status = "200 OK"
        self.engine = Engine(self.root, {}, {})

    def gateway(self, name):
        pair = issue(self.root / name)
        peer = self.ctx.enter_context(server(MultiplexPeer))
        peer.responses, peer.protocols, peer.replies = {}, [], {PROBE: HEALTHY}
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.minimum_version = ssl.TLSVersion.TLSv1_3
        tls.verify_mode = ssl.CERT_REQUIRED
        tls.load_verify_locations(pair / "server/client-ca.crt")
        tls.load_cert_chain(pair / "server/server.crt", pair / "server/server.key")
        tls.set_alpn_protocols(["h2"])
        peer.tls = tls
        shutil.copytree(pair / "client", self.root / f".fastway/identities/{LOCAL}-{peer.port}")
        return peer

    def setup_example(self, mixed=False, extra=None):
        name = "multiple-gateways" if mixed else "adaptive"
        config = Path(f"examples/{name}.example.yaml").read_text()
        for label, provider in (("a", self.a), ("b", self.b)):
            config = config.replace(f"https://{label}.example.com/subscription",
                                    f"http://{LOCAL}:{provider.port}/subscription")
        config = config.replace("https://cp.cloudflare.com/generate_204", "http://probe.example.com/ok")
        if mixed:
            self.v1, self.v2 = self.gateway("one"), self.gateway("two")
            for ip, v in (("192.0.2.10", self.v1), ("192.0.2.20", self.v2)):
                config = config.replace(f"server: {ip}, port: 443", f"server: {LOCAL}, port: {v.port}")
        self.assertNotIn("https://", config)
        self.assertNotIn("192.0.2.", config)
        self.engine.config.write_text(config)
        self.assertEqual(self.engine.check(), 0)
        if extra:
            command = self.engine.command + ["--add-subscription", "45"]
            output = subprocess.check_output(command, input=f"http://{LOCAL}:{extra.port}/more".encode(), timeout=10)
            self.engine.config.write_bytes(output)
            self.assertEqual(extra.hits, [])
        result = subprocess.run(self.engine.command + ["--check-import"], capture_output=True, check=True)
        report = json.loads(result.stdout)
        self.assertEqual(report["groups"], 2 if mixed else 1)
        self.assertTrue(any("自适应" in message for message in report["warnings"]))
        self.assertEqual((self.a.hits, self.b.hits), ([], []))
        self.engine.start(self.ctx)
        self.assertEqual((len(self.a.hits), len(self.b.hits)), (1, 1))

    def flow(self, target):
        client, head = verify.connect(self.engine.proxy, target)
        self.ctx.callback(client.close)
        self.assertIn("200 OK", head)
        return client

    def check_flow(self, client, expected):
        client.sendall(b"route\n")
        self.assertEqual(verify.receive(client, len(expected) + 1), expected.encode() + b"\n")

    def blocked(self, target):
        client, head = verify.connect(self.engine.proxy, target)
        client.close()
        self.assertRegex(head, r"^HTTP/1\.1 (403|502) ")

    def probe(self, group="AUTO"):
        self.assertEqual(self.engine.api(f"/groups/{group}/probe", "PUT")[0], 204)

    def group(self, name="AUTO"):
        return next(g for g in self.engine.status()["groups"] if g["name"] == name)

    def users(self, peer):
        return [t for t in peer.hits if t != PROBE]

    def test_changing_auto_policy_keeps_provider_order_and_probe_details(self):
        config = Path("examples/adaptive.example.yaml").read_bytes()
        self.engine.config.write_bytes(config)

        def profile():
            return json.loads(subprocess.check_output(self.engine.command + ["--profile-json"], timeout=10))

        expected = profile()
        for kind in ("url-test", "adaptive"):
            output = subprocess.check_output(self.engine.command + ["--set-auto-policy", kind], timeout=10)
            self.engine.config.write_bytes(output)
            expected["proxy-groups"][0]["type"] = kind
            self.assertEqual(profile(), expected)
        for kind in ("select", "fallback", "DIRECT"):
            result = subprocess.run(self.engine.command + ["--set-auto-policy", kind], capture_output=True, timeout=10)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(result.stdout, b"")

    @unittest.skipUnless(ssl.HAS_TLSv1_3 and h2, "requires TLS 1.3 and Python h2")
    def test_adding_a_third_source_cannot_expand_private_group(self):
        other = self.ctx.enter_context(server(CatalogSubscription))
        other.nodes, other.status = [node("additional", self.http)], "200 OK"
        self.setup_example(mixed=True, extra=other)
        self.assertEqual(len(other.hits), 1)
        self.assertEqual([n["name"] for n in self.group("Private")["nodes"]], ["VPS-A", "VPS-B"])
        self.assertEqual([n["name"] for n in self.group("Public")["nodes"]],
                         ["shared [PlanA]", "shared [PlanB]", "additional"])
        options = json.loads(subprocess.check_output(self.engine.command + ["--subscription-settings"], timeout=10))
        self.assertEqual(len(options), 3)
        self.assertTrue(all(item["addGroup"] == "Public" and not item["canRemove"]
                            and item["autoPolicy"] is None for item in options))
        result = subprocess.run(self.engine.command + ["--set-auto-policy", "url-test"],
                                capture_output=True, timeout=10)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, b"")

    def test_exclusion_recovery_and_pins_do_not_replay_or_migrate(self):
        self.setup_example()
        self.probe()
        self.assertEqual([n["name"] for n in self.group()["nodes"]], ["shared [PlanA]", "shared [PlanB]"])
        first = self.flow(ASSET)
        self.check_flow(first, "HTTP")
        self.http.healthy = False
        self.probe()
        self.assertTrue(all(n.get("excluded") and n["available"] for n in self.group()["nodes"]))
        self.assertIsNone(self.group()["current"])
        self.blocked(MAIN)
        code, _ = self.engine.api("/configs", "PUT", {"payload": self.engine.config.read_text()})
        self.assertEqual(code, 204)
        self.blocked(MAIN)
        self.socks.healthy = True
        self.probe()
        self.check_flow(self.flow(ASSET), "SOCKS")
        self.check_flow(first, "HTTP")
        choice = "/groups/AUTO/selection"
        self.assertEqual(self.engine.api(choice, "PUT", {"name": "shared [PlanA]"})[0], 204)
        self.check_flow(self.flow(WORK), "HTTP")
        self.assertEqual(self.engine.api(choice, "DELETE")[0], 204)
        self.check_flow(self.flow(WORK), "SOCKS")
        for peer in (self.http, self.socks):
            self.assertEqual(self.users(peer), [ASSET, WORK])

    def test_failed_setups_block_new_traffic_until_a_later_successful_probe(self):
        self.setup_example()
        self.socks.healthy, self.socks.delay = True, .16
        self.probe()
        self.http.drop = True
        self.blocked(MAIN)
        self.assertFalse(self.group()["nodes"][0]["excluded"])
        self.blocked(MAIN)
        self.assertTrue(self.group()["nodes"][0]["excluded"])
        self.check_flow(self.flow(MAIN), "SOCKS")
        self.assertEqual(self.users(self.http), [MAIN, MAIN])
        self.assertEqual(self.users(self.socks), [MAIN])
        self.http.drop = False
        self.probe()
        self.check_flow(self.flow(MAIN), "HTTP")

    def test_bulk_learning_applies_to_new_downloads_without_moving_other_traffic(self):
        self.setup_example()
        self.socks.healthy, self.socks.delay = True, .16
        self.probe()
        choice = "/groups/AUTO/selection"
        self.assertEqual(self.engine.api(choice, "PUT", {"name": "shared [PlanB]"})[0], 204)
        download = self.flow(ASSET)
        download.sendall(b"bulk\n")
        self.assertEqual(verify.receive(download, 8 * 1024 * 1024), b"x" * (8 * 1024 * 1024))
        self.assertEqual(self.engine.api(choice, "DELETE")[0], 204)
        group = self.group()
        self.assertEqual(group["current"], "shared [PlanA]")
        self.assertEqual(group["bulkCurrent"], "shared [PlanB]")
        for target in [ASSET, "cdn.googlevideo.com:443", "files.pythonhosted.org:443"]:
            self.check_flow(self.flow(target), "SOCKS")
        for target in ["downloads.example.com:80", "api.openai.com:443", MAIN]:
            self.check_flow(self.flow(target), "HTTP")
        flows = json.loads(self.engine.api("/connections")[1])["connections"]
        self.assertTrue(all(f["metadata"].get("privateTransport") is None for f in flows))
        classes = {f["metadata"]["trafficClass"]: f["chains"] for f in flows}
        for key in ("video", "learned", "download"):
            self.assertEqual(classes[key], ["shared [PlanB]", "AUTO"])
        self.assertEqual(classes["ai"], ["shared [PlanA]", "AUTO"])
        self.socks.healthy = False
        self.probe()
        self.check_flow(self.flow(ASSET), "HTTP")
        self.check_flow(download, "SOCKS")

    def test_udp_skips_ineligible_peers_and_never_crosses_a_pin(self):
        self.setup_example()
        self.probe()
        control, relay = associate(self.engine.proxy)
        with control, udp() as client:
            def send(port):
                packet = frame(("asset.example.com", port), b"udp")
                client.sendto(packet, relay)
                return packet

            send(4040)
            self.assertFalse(select.select([self.socks.relay], [], [], .15)[0])
            self.socks.healthy = True
            self.probe()
            packet = send(4041)
            data, source = self.socks.relay.recvfrom(2048)
            self.assertEqual(data, packet)
            self.socks.relay.sendto(data, source)
            self.assertEqual(client.recvfrom(2048), (packet, relay))
            self.assertEqual(self.engine.api("/groups/AUTO/selection", "PUT", {"name": "shared [PlanA]"})[0], 204)
            send(4042)
            self.assertFalse(select.select([self.socks.relay], [], [], .15)[0])
            self.assertEqual(self.users(self.socks), ["UDP"])

    def test_bad_source_update_never_replaces_a_route_or_clears_exclusion(self):
        self.setup_example()
        self.probe()
        self.a.nodes = []
        self.assertNotEqual(self.engine.api("/subscriptions/PlanA", "PUT")[0], 204)
        self.assertEqual(self.engine.api("/subscriptions/PlanB", "PUT")[0], 204)
        self.assertTrue(self.group()["nodes"][1]["excluded"])
        self.b.nodes.append(dict(self.b.nodes[0], name="new"))
        self.assertEqual(self.engine.api("/subscriptions/PlanB", "PUT")[0], 204)
        self.assertTrue(self.group()["nodes"][1]["excluded"])
        self.assertFalse(self.group()["nodes"][2]["tested"])
        self.check_flow(self.flow(MAIN), "HTTP")
        self.assertEqual(self.users(self.socks), [])

    def test_remembered_pin_survives_a_name_collision_but_cannot_move_to_another_provider(self):
        self.b.nodes[0]["name"] = "different"
        self.setup_example()
        pin = "/groups/AUTO/selection"
        self.assertEqual(self.engine.api(pin, "PUT", {"name": "shared"})[0], 204)
        identity = self.group()["fixedIdentity"]
        self.assertEqual(self.engine.api(pin, "DELETE")[0], 204)

        def rename(name):
            self.b.nodes[0]["name"] = name
            self.assertEqual(self.engine.api("/subscriptions/PlanB", "PUT")[0], 204)

        def restore(label):
            choice = {"name": label, "identity": identity}
            return self.engine.api("/selections/restore", "PUT", {"AUTO": choice})[0]

        rename("shared")
        self.assertEqual(restore("shared [PlanB]"), 400)
        self.assertEqual(restore("shared"), 204)
        self.assertEqual(self.group()["fixed"], "shared [PlanA]")
        self.check_flow(self.flow(MAIN), "HTTP")
        self.assertEqual(self.engine.api(pin, "DELETE")[0], 204)
        rename("different")
        self.assertEqual(restore("shared [PlanA]"), 204)
        self.assertEqual(self.group()["fixed"], "shared")
        self.assertEqual(self.engine.api(pin, "DELETE")[0], 204)
        self.a.nodes[0]["port"] = self.socks.port
        self.assertEqual(self.engine.api("/subscriptions/PlanA", "PUT")[0], 204)
        self.assertEqual(restore("shared"), 400)

    @unittest.skipUnless(ssl.HAS_TLSv1_3 and h2, "requires TLS 1.3 and Python h2")
    def test_two_gateways_and_two_subscriptions_stay_independent(self):
        self.setup_example(mixed=True)
        self.assertEqual(self.engine.api("/private/transports")[0], 404)
        self.v2.responses[PROBE] = "403"
        self.probe("Private")
        self.probe("Public")
        main, work, asset = self.flow(MAIN), self.flow(WORK), self.flow(ASSET)
        self.check_flow(main, "route")
        self.check_flow(work, "route")
        self.check_flow(asset, "HTTP")
        self.v2.responses[PROBE] = "200"
        self.probe("Private")
        self.assertFalse(any(n["excluded"] for n in self.group("Private")["nodes"]))
        self.v1.responses["deny.example.com:443"] = "403"
        self.blocked("deny.example.com:443")
        self.blocked("deny.example.com:443")
        self.assertFalse(self.group("Private")["nodes"][0]["excluded"])
        self.http.healthy, self.socks.healthy = False, True
        self.probe("Public")
        self.check_flow(self.flow(ASSET), "SOCKS")
        self.check_flow(asset, "HTTP")
        self.v2.responses[PROBE], self.v1.responses[PROBE] = "200", "403"
        self.probe("Private")
        self.check_flow(self.flow(MAIN), "route")
        self.check_flow(main, "route")
        self.assertEqual(self.users(self.v1), [MAIN, "deny.example.com:443", "deny.example.com:443"])
        self.assertEqual(self.users(self.v2), [WORK, MAIN])
        self.assertEqual((self.v1.protocols, self.v2.protocols), (["h2"], ["h2"]))
        for peer in (self.http, self.socks):
            self.assertEqual(self.users(peer), [ASSET])

    @unittest.skipUnless(ssl.HAS_TLSv1_3 and h2, "requires TLS 1.3 and Python h2")
    def test_unavailable_sources_do_not_disable_private_or_disclose_public_targets(self):
        self.a.status = self.b.status = "503 Down"
        self.setup_example(mixed=True)
        self.assertEqual(self.group("Public")["current"], "REJECT")
        self.blocked(ASSET)
        self.check_flow(self.flow(MAIN), "route")
        self.assertEqual(self.users(self.v1) + self.users(self.v2), [MAIN])


if __name__ == "__main__":
    unittest.main()
