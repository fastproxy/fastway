import contextlib
import json
import os
from pathlib import Path
import shutil
import socket
import socketserver
import ssl
import subprocess
import tempfile
import time
import unittest
from unittest.mock import patch

from test_core import Engine, by_file, group, server, verify


SERVER = os.environ.get("FASTWAY_SERVER_EXECUTABLE", "Server/target/release/fastway-server")
OPENSSL = os.environ.get("OPENSSL", "openssl")
LOCAL = "127.0.0.1"


def issue(root, address=LOCAL, *, privacy=False):
    root.mkdir(mode=0o700)
    key = root / "server.key"
    csr = root / "server.csr"
    subprocess.run([OPENSSL, "req", "-new", "-newkey", "ec", "-pkeyopt",
                    "ec_paramgen_curve:P-256", "-noenc", "-subj", "/CN=fastway-server",
                    "-keyout", key, "-out", csr], check=True, capture_output=True, timeout=10)
    key.chmod(0o600)
    pair = root / "pair"
    flags = ["--privacy"] if privacy else []
    subprocess.run(["scripts/issue-identity.sh", *flags, address, csr, pair],
                   check=True, capture_output=True, timeout=10)
    key.rename(pair / "server/server.key")
    return pair


def context(pair, client=None):
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    ctx.load_verify_locations(pair / "client/server-ca.crt")
    if client:
        ctx.load_cert_chain(client / "client/client.crt", client / "client/client.key")
    ctx.set_alpn_protocols(["http/1.1"])
    return ctx


class Peer(socketserver.BaseRequestHandler):
    def handle(self):
        self.request.settimeout(5)
        try:
            with self.server.tls.wrap_socket(self.request, server_side=True) as stream:
                head = verify.read_header(stream)
                self.server.hits.append((stream.version(), head))
                stream.sendall(b"HTTP/1.1 200 Connection Established\r\n\r\n" + self.server.greeting)
                data = stream.recv(4)
                if data:
                    stream.sendall(data + verify.receive(stream, 4 - len(data)))
        except (ssl.SSLError, ConnectionError):
            pass


@unittest.skipUnless(ssl.HAS_TLSv1_3, "Python linked with TLS 1.3 is required")
class GatewayTestCase(unittest.TestCase):
    def setUp(self):
        self.ctx = contextlib.ExitStack()
        self.addCleanup(self.ctx.close)
        self.root = Path(self.ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp")))
        self.pair = issue(self.root / "primary")
        self.ctx.enter_context(patch.dict(os.environ, HOME=str(self.root)))

    def start_server(self):
        with socket.socket() as probe:
            probe.bind((LOCAL, 0))
            port = probe.getsockname()[1]
        command = [SERVER, "--listen", f"{LOCAL}:{port}",
                   "--credentials-dir", self.pair / "server"]
        key = self.pair / "server/server.key"
        key.chmod(0o644)
        bad = subprocess.run(command, timeout=3, capture_output=True)
        self.assertNotEqual(bad.returncode, 0)
        key.chmod(0o400)
        process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        def stop():
            process.terminate()
            self.assertEqual(process.communicate(timeout=5), (b"", b""))
        self.ctx.callback(stop)
        for _ in range(100):
            self.assertIsNone(process.poll())
            try:
                with verify.dial(port):
                    return port
            except ConnectionRefusedError:
                time.sleep(0.02)
        self.fail("server never accepted a local connection")


class PrivateProxy(GatewayTestCase):
    def engine(self, port, preconnect=False):
        endpoint = self.root / ".fastway/identities" / f"{LOCAL}-{port}"
        shutil.copytree(self.pair / "client", endpoint)
        node = {"name": "Private", "type": "fastway-mtls", "server": LOCAL, "port": port}
        profile = {"proxies": [node], "proxy-groups": [group("Personal", ["Private"])],
                   "rules": ["MATCH,Personal"], "x-fastway-preconnect": preconnect}
        return Engine(self.root, profile, {}), node, endpoint

    def mock_peer(self, pair, preconnect=False):
        mock = self.ctx.enter_context(server(Peer))
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.minimum_version = ssl.TLSVersion.TLSv1_3
        tls.verify_mode = ssl.CERT_REQUIRED
        tls.load_verify_locations(self.pair / "server/client-ca.crt")
        tls.load_cert_chain(pair / "server/server.crt", pair / "server/server.key")
        mock.tls = tls
        mock.greeting = b"" if preconnect else b"first"
        engine, _, _ = self.engine(mock.port, preconnect)
        engine.start(self.ctx)
        return engine, mock

    def test_real_core_preserves_domains_and_first_bytes(self):
        engine, mock = self.mock_peer(self.pair)
        sock, head = verify.connect(engine.proxy, "origin.test:443")
        with sock:
            self.assertIn("200 OK", head)
            sock.sendall(b"ping")
            self.assertEqual(verify.receive(sock, 9), b"firstping")
        with verify.socks(engine.proxy, "second.test", 80) as sock:
            sock.sendall(b"pong")
            self.assertEqual(verify.receive(sock, 9), b"firstpong")
        quality = engine.status()["quality"]
        self.assertEqual(quality["successes"], 2)
        self.assertGreaterEqual(quality["medianDialMs"], 0)
        for name in ("origin.test:443", "second.test:80"):
            self.assertIn(("TLSv1.3", f"CONNECT {name} HTTP/1.1\r\nHost: {name}\r\n\r\n"),
                          mock.hits)

    def test_quality_excludes_direct_and_rejected_connections(self):
        engine, _ = self.mock_peer(self.pair)
        profile = json.loads(engine.config.read_text())
        profile["rules"] = ["DOMAIN,blocked.test,REJECT", "MATCH,DIRECT"]
        self.assertEqual(engine.reload(profile), 204)
        with server(verify.Echo) as echo, verify.socks(engine.proxy, LOCAL, echo.port) as sock:
            sock.sendall(b"ok")
            self.assertEqual(verify.receive(sock, 2), b"ok")
        sock, head = verify.connect(engine.proxy, "blocked.test:443")
        sock.close()
        self.assertNotIn("200 OK", head)
        self.assertEqual(engine.status()["quality"], {"successes": 0, "failures": 0,
                         "standbyRecoveries": 0, "preconnectHits": 0, "medianDialMs": None,
                         "tcpFailures": 0, "tlsFailures": 0, "connectFailures": 0, "backoffWaits": 0})

    def test_real_core_refuses_wrong_server_ip(self):
        self.pair = issue(self.root / "wrong-ip", "192.0.2.1")
        engine, mock = self.mock_peer(self.pair)
        sock, head = verify.connect(engine.proxy, "origin.test:443")
        sock.close()
        self.assertIn("502", head)
        self.assertEqual(engine.status()["quality"]["tlsFailures"], 1)
        self.assertEqual(mock.hits, [])

    def test_core_rejects_a_different_issuer_for_the_same_ip(self):
        engine, mock = self.mock_peer(issue(self.root / "different-ca"))
        sock, head = verify.connect(engine.proxy, "origin.test:443")
        sock.close()
        self.assertIn("502", head)
        self.assertEqual(engine.status()["quality"]["tlsFailures"], 1)
        self.assertEqual(mock.hits, [])

    def test_private_preconnection_is_used_once_and_cleared_on_opt_out(self):
        engine, mock = self.mock_peer(self.pair, preconnect=True)

        def exchange(prepared):
            with verify.socks(engine.proxy, "chatgpt.com", 443) as sock:
                flows = json.loads(engine.api("/connections")[1])["connections"]
                self.assertIn(prepared, [flow["metadata"]["preconnected"] for flow in flows])
                sock.sendall(b"ping")
                self.assertEqual(verify.receive(sock, 4), b"ping")

        def wait_for_spare(count):
            for _ in range(100):
                if len(mock.hits) >= count:
                    break
                time.sleep(0.01)
            self.assertEqual(len(mock.hits), count)
            time.sleep(0.05)

        exchange(False)
        wait_for_spare(2)
        exchange(True)
        wait_for_spare(3)
        quality = engine.status()["quality"]
        self.assertEqual(quality["successes"], 1)
        self.assertEqual(quality["preconnectHits"], 1)
        profile = json.loads(engine.config.read_text())
        profile["x-fastway-preconnect"] = False
        self.assertEqual(engine.reload(profile), 204)
        exchange(False)
        self.assertEqual(len(mock.hits), 4)

    def test_unsupported_web_port_never_reaches_peer(self):
        engine, mock = self.mock_peer(self.pair)
        sock, head = verify.connect(engine.proxy, "origin.test:22")
        sock.close()
        self.assertIn("502", head)
        self.assertEqual(mock.hits, [])

    def test_identity_never_loaded_from_provider_or_exposed_key(self):
        engine, node, identity = self.engine(443)
        self.assertEqual(engine.check(), 0)
        key = identity / "client.key"
        key.chmod(0o644)
        self.assertNotEqual(engine.check(), 0)
        key.chmod(0o600)
        provider = Engine(self.root, {"proxy-providers": {"feed": by_file("feed")}},
                          {"feed": [node]})
        self.assertNotEqual(provider.check(), 0)

    def test_real_server_authentication_and_destination_policy(self):
        port = self.start_server()

        def request(tls, target):
            with verify.dial(port) as raw, tls.wrap_socket(raw, server_hostname=LOCAL) as stream:
                stream.sendall(f"CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n".encode())
                return stream.recv(1024)

        trusted = context(self.pair, self.pair)
        self.assertIn(b"403 Forbidden", request(trusted, "127.0.0.1:443"))
        for target in ("192.0.2.1:443", "169.254.169.254:80", "example.test:22", "[::1]:443"):
            self.assertRegex(request(trusted, target), rb"^HTTP/1\.1 40[03] ")
        legacy = context(self.pair, self.pair)
        legacy.maximum_version = ssl.TLSVersion.TLSv1_2
        for denied in [context(self.pair), context(self.pair, issue(self.root / "other")), legacy]:
            with self.assertRaises((ssl.SSLError, ConnectionResetError)):
                request(denied, "127.0.0.1:443")
        engine, _, _ = self.engine(port)
        engine.start(self.ctx)
        sock, head = verify.connect(engine.proxy, "192.0.2.1:443")
        sock.close()
        self.assertIn("502", head)


if __name__ == "__main__":
    unittest.main()
