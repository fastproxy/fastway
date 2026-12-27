"""Run the private TCP and Hysteria 2 gateways on loopback with one identity."""
import contextlib
import select
import shutil
import socket
import subprocess
import time
import unittest

from test_core import Engine, by_file, group, verify
from test_private_proxy import GatewayTestCase, LOCAL, SERVER, context, issue


def profile(port):
    return {
        "proxies": [{"name": "Private", "type": "fastway-mtls", "server": LOCAL,
                     "port": port, "network": "hysteria2"}],
        "proxy-groups": [group("Personal", ["Private"])],
        "rules": ["MATCH,Personal"],
    }


class PrivateHysteria2(GatewayTestCase):
    @contextlib.contextmanager
    def udp_gateway(self, port):
        command = [SERVER, "--hysteria2", "--listen", f"{LOCAL}:{port}",
                   "--credentials-dir", self.pair / "server"]
        process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            yield
            self.assertIsNone(process.poll())
        finally:
            process.terminate()
            self.assertEqual(process.communicate(timeout=5), (b"", b""))

    def install_identity(self, port):
        identity = self.root / f".fastway/identities/{LOCAL}-{port}"
        return shutil.copytree(self.pair / "client", identity)

    def denied(self, port, expected):
        engine = Engine(self.root, profile(port), {})
        engine.start(self.ctx)
        sock, header = verify.connect(engine.proxy, f"{LOCAL}:443")
        sock.close()
        self.assertRegex(header, r"^HTTP/1\.1 502 ")
        quality = engine.status()["quality"]
        for stage in ("connectFailures", "quicFailures"):
            self.assertEqual(quality[stage], int(stage == expected), quality)
        self.assertEqual(quality["failures"], 1)
        self.assertEqual(quality["standbyRecoveries"], 0)

    def test_tcp_keeps_serving_across_udp_start_and_stop(self):
        port = self.start_server()
        self.install_identity(port)
        tls = context(self.pair, self.pair)

        def check_tcp():
            with verify.dial(port) as raw, tls.wrap_socket(raw, server_hostname=LOCAL) as stream:
                stream.sendall(b"CONNECT 127.0.0.1:443 HTTP/1.1\r\nHost: 127.0.0.1:443\r\n\r\n")
                self.assertIn("403 Forbidden", verify.read_header(stream))

        check_tcp()
        with self.udp_gateway(port):
            self.denied(port, "connectFailures")
            check_tcp()
        check_tcp()

    def test_authenticated_denial_never_retries_over_tcp(self):
        self.check_udp_only("connectFailures")

    def test_client_rejects_wrong_server_ip(self):
        self.pair = issue(self.root / "wrong-ip", "192.0.2.1")
        self.check_udp_only("quicFailures")

    def test_gateway_rejects_unrelated_device(self):
        self.check_udp_only("quicFailures", issue(self.root / "other"))

    def check_udp_only(self, expected, other=None):
        with socket.socket() as tcp:
            tcp.bind((LOCAL, 0))
            tcp.listen()
            port = tcp.getsockname()[1]
            identity = self.install_identity(port)
            if other:
                for name in ("client.crt", "client.key"):
                    shutil.copy2(other / "client" / name, identity / name)
            with self.udp_gateway(port):
                self.denied(port, expected)
            self.assertFalse(select.select([tcp], [], [], 0)[0], "unexpected TCP fallback")

    def test_status_distinguishes_private_transports_and_rejects_live_replacement(self):
        self.install_identity(443)
        for network in ("hysteria2", "h2", None):
            with self.subTest(network=network), contextlib.ExitStack() as services:
                config = profile(443)
                proxy = config["proxies"][0]
                if network is None:
                    del proxy["network"]
                else:
                    proxy["network"] = network
                engine = Engine(self.root, config, {})
                engine.start(services)
                node = engine.status()["groups"][0]["nodes"][0]
                self.assertEqual(node["kind"], "fastway-mtls")
                self.assertEqual(node.get("network"), network)
                if network is None:
                    self.assertNotIn("network", node)
                self.assertFalse({"server", "port", "password", "uuid"} & node.keys())
                proxy["network"] = "hysteria2" if network == "h2" else "h2"
                self.assertEqual(engine.reload(config), 400)
                self.assertEqual(engine.status()["groups"][0]["nodes"][0], node)

    def test_requires_a_private_local_identity_and_rejects_standby(self):
        config = profile(443)
        engine = Engine(self.root, config, {})
        self.assertNotEqual(engine.check(), 0)
        key = self.install_identity(443) / "client.key"
        self.assertEqual(engine.check(), 0)
        key.chmod(0o644)
        self.assertNotEqual(engine.check(), 0)
        key.chmod(0o600)
        provider = Engine(self.root, {"proxy-providers": {"feed": by_file("feed")}},
                          {"feed": config["proxies"]})
        self.assertNotEqual(provider.check(), 0)
        config["x-fastway-standby"] = {"cache": "a" * 64, "sha256": "b" * 64,
                                       "indices": [0], "until": int(time.time()) + 120}
        self.assertNotEqual(Engine(self.root, config, {}).check(), 0)
        del config["proxies"][0]["network"]
        self.assertEqual(Engine(self.root, config, {}).check(), 0)


if __name__ == "__main__":
    unittest.main()
