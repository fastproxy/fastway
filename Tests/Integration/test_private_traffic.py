import contextlib
import json
import os
import select
import shutil
import ssl
import subprocess
import unittest

from test_core import Engine, server, verify
from test_private_h2 import MultiplexPeer, h2
from test_private_proxy import GatewayTestCase, LOCAL
from test_private_transports import API, profile, row
from test_private_wireguard import PORT, ephemeral_key
from test_udp import associate, frame, udp


TRAFFIC = {"mode": "traffic"}
MEDIA = "edge.googlevideo.com"


@unittest.skipUnless(ssl.HAS_TLSv1_3 and h2, "requires TLS 1.3 and Python h2")
class PrivateTraffic(GatewayTestCase):
    def setUp(self):
        super().setUp()
        self.peer = self.ctx.enter_context(server(MultiplexPeer))
        self.peer.protocols, self.peer.responses = [], {}
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.minimum_version = ssl.TLSVersion.TLSv1_3
        tls.verify_mode = ssl.CERT_REQUIRED
        tls.load_verify_locations(self.pair / "server/client-ca.crt")
        tls.load_cert_chain(self.pair / "server/server.crt", self.pair / "server/server.key")
        tls.set_alpn_protocols(["h2"])
        self.peer.tls = tls
        self.endpoint = self.ctx.enter_context(udp())
        if self.endpoint.getsockname()[1] == self.peer.port:
            self.endpoint = self.ctx.enter_context(udp())
        directory = self.root / ".fastway/identities" / f"{LOCAL}-{self.peer.port}"
        shutil.copytree(self.pair / "client", directory)
        metadata = {"address": "10.207.72.2", "public-key": ephemeral_key(public=True)}
        for name, value in (("wireguard.key", ephemeral_key(public=False)),
                            ("wireguard.json", json.dumps(metadata))):
            path = directory / name
            path.write_text(value + "\n")
            path.chmod(0o600)
        self.config = profile(self.peer.port)
        self.config[PORT] = self.endpoint.getsockname()[1]

    def start(self, *, monitor=True):
        self.engine = Engine(self.root, self.config, {})
        if monitor:
            self.engine.start(self.ctx)
        else:
            env = {k: v for k, v in os.environ.items() if not k.startswith("FASTWAY_")}
            env["FASTWAY_CONTROL_TOKEN"] = self.engine.token
            command = self.engine.command + ["--control-port", "0", "--proxy-port", "0", "--supervised"]
            process = subprocess.Popen(command, stdin=subprocess.PIPE,
                                       stdout=subprocess.PIPE, env=env)
            self.ctx.callback(self.engine.stop, process)
            self.assertTrue(select.select([process.stdout], [], [], 12)[0])
            ready = json.loads(process.stdout.readline())
            self.engine.proxy, self.engine.control = ready["proxyPort"], ready["controlPort"]
        status = self.request("PUT", TRAFFIC)
        self.assertEqual((status["mode"], status["selected"]), ("traffic", "h2"))

    def request(self, method="GET", body=None, path=API):
        code, data = verify.local_http(self.engine.control, path, method, self.engine.token, body)
        self.assertEqual(code, 200, (method, path))
        return json.loads(data)

    def handshake(self):
        packet, peer = self.endpoint.recvfrom(2048)
        self.assertEqual((peer[0], len(packet), packet[:4]), (LOCAL, 148, b"\x01\0\0\0"))

    def quiet(self):
        self.assertFalse(select.select([self.endpoint], [], [], 0.15)[0], "unexpected WireGuard dial")

    def echo(self, host, port=443):
        stream = self.ctx.enter_context(verify.socks(self.engine.proxy, host, port))
        stream.sendall(b"ping")
        self.assertEqual(verify.receive(stream, 4), b"ping")
        self.assertIn(f"{host}:{port}", self.peer.hits)
        return stream

    def wireguard_request(self, host):
        stream = self.ctx.enter_context(verify.dial(self.engine.proxy))
        stream.settimeout(15)
        stream.sendall(f"CONNECT {host}:443 HTTP/1.1\r\nHost: {host}:443\r\n\r\n".encode())
        self.handshake()
        return stream

    def test_requires_pairing_and_rejects_a_fixed_protocol(self):
        with contextlib.ExitStack() as ctx:
            engine = Engine(self.root, profile(self.peer.port), {})
            engine.start(ctx)
            self.assertEqual(engine.api(API, "PUT", TRAFFIC)[0], 400)
            self.assertEqual(json.loads(engine.api(API)[1])["mode"], "default")
        self.start()
        self.assertEqual(self.engine.api(API, "PUT", {**TRAFFIC, "protocol": "h2"})[0], 400)
        self.assertEqual(self.request()["mode"], "traffic")
        self.assertEqual(self.peer.hits, [])
        self.quiet()

    def test_explicit_routes_precede_classification(self):
        self.config["rules"] = [f"DOMAIN,{MEDIA},REJECT", "IP-CIDR,127.0.0.0/8,DIRECT,no-resolve",
                                "MATCH,Personal"]
        self.start()
        sock, head = verify.connect(self.engine.proxy, MEDIA + ":443")
        sock.close()
        self.assertRegex(head, r"^HTTP/1\.1 403 ")
        with server(verify.Echo) as origin, verify.socks(self.engine.proxy, LOCAL, origin.port) as stream:
            stream.sendall(b"direct")
            self.assertEqual(verify.receive(stream, 6), b"direct")
            flow, = json.loads(self.engine.api("/connections")[1])["connections"]
            self.assertEqual(flow["chains"], ["DIRECT"])
            self.assertIsNone(flow["metadata"].get("privateTransport"))
            self.assertIsNone(flow["metadata"].get("trafficClass"))
        self.assertIsNone(self.request().get("negotiated"))
        self.assertEqual(self.peer.hits, [])
        self.quiet()

    def test_video_failure_does_not_replay_or_move_web_and_ai_connections(self):
        self.start()
        web = ["youtube.com", "github.com", "notgooglevideo.com", "googlevideo.com.example.com"]
        for host in web:
            self.echo(host)
        self.quiet()
        video = self.wireguard_request("Edge.GoogleVideo.Com.")
        ai = self.echo("api.openai.com")
        flows = json.loads(self.engine.api("/connections")[1])["connections"]
        actual = {f["metadata"]["host"]: (f["metadata"]["privateTransport"], f["metadata"]["trafficClass"])
                  for f in flows}
        self.assertEqual(actual, {**dict.fromkeys(web, ("h2", "general")), "api.openai.com": ("h2", "ai")})
        self.assertRegex(verify.read_header(video), r"^HTTP/1\.1 502 ")
        ai.sendall(b"still open")
        self.assertEqual(verify.receive(ai, 10), b"still open")
        status = self.request()
        self.assertEqual((status["selected"], status["negotiated"], status["trafficClass"]), ("h2", "h2", "ai"))
        self.assertEqual(row(status, "wireguard")["attempts"], 1)
        self.assertEqual(self.peer.hits, [host + ":443" for host in web + ["api.openai.com"]])

    def test_download_uses_wireguard_only_after_manual_override_is_released(self):
        self.start()
        host = "release-assets.githubusercontent.com"
        self.request("PUT", {"mode": "manual", "protocol": "h2"})
        existing = self.echo(host)
        self.quiet()
        self.request("PUT", TRAFFIC)
        self.wireguard_request(host)
        existing.sendall(b"same")
        self.assertEqual(verify.receive(existing, 4), b"same")
        self.assertEqual(self.peer.hits, [host + ":443"])

    def test_learns_exact_destination_for_new_flows_without_monitoring(self):
        self.start(monitor=False)

        def transfer(host):
            stream = self.echo(host)
            remaining = 8 * 1024 * 1024 - len(b"ping") - 1
            while remaining:
                block = bytes(min(16384, remaining))
                stream.sendall(block)
                self.assertEqual(verify.receive(stream, len(block)), block)
                remaining -= len(block)
            self.echo(host)
            stream.sendall(b"!")
            self.assertEqual(verify.receive(stream, 1), b"!")
            return stream

        transfer("api.openai.com")
        self.echo("api.openai.com")
        stream = transfer("files.example.com")
        self.echo("files.example.com", 80)
        self.echo("other.example.com")
        self.quiet()
        self.wireguard_request("files.example.com")
        stream.sendall(b"more")
        self.assertEqual(verify.receive(stream, 4), b"more")
        status = self.request("DELETE", path=API + "/history")
        self.assertEqual(status["mode"], "traffic")
        self.echo("files.example.com")
        self.assertEqual(self.peer.hits.count("files.example.com:443"), 3)

    def test_udp_obeys_group_and_node_restrictions(self):
        for group_disabled, node_udp in [(True, True), (False, False), (False, True), (False, None)]:
            with self.subTest(group=group_disabled, udp=node_udp), contextlib.ExitStack() as ctx:
                self.config["proxy-groups"][0]["disable-udp"] = group_disabled
                node = self.config["proxies"][0]
                if node_udp is None:
                    node.pop("udp", None)
                else:
                    node["udp"] = node_udp
                disabled = group_disabled or node_udp is False
                engine = Engine(self.root, self.config, {})
                engine.start(ctx)
                self.assertEqual(engine.api(API, "PUT", TRAFFIC)[0], 200)
                self.assertEqual(bool(engine.status()["groups"][0]["nodes"][0].get("udp")), not disabled)
                control, relay = associate(engine.proxy)
                with control, udp() as client:
                    if node_udp is None:
                        client.sendto(frame(("chatgpt.com", 443), b"payload"), relay)
                        self.quiet()
                    client.sendto(frame((MEDIA, 443), b"payload"), relay)
                    if disabled:
                        self.quiet()
                    else:
                        self.handshake()
                    self.assertEqual(self.peer.hits, [])
                    self.assertIsNone(json.loads(engine.api(API)[1]).get("negotiated"))
                if node_udp is None:
                    self.assertEqual(engine.api(API, "PUT", {"mode": "default"})[0], 200)
                    self.assertFalse(engine.status()["groups"][0]["nodes"][0].get("udp"))


if __name__ == "__main__":
    unittest.main()
