"""Only loopback peers receive connections. The public IPv6 literal is test data."""
import shutil
import socket
import ssl
import subprocess
import unittest

from test_core import Engine, server, verify
from test_private_h2 import MultiplexPeer, h2
from test_private_hysteria2 import profile as hy2_profile
from test_private_proxy import LOCAL, SERVER, Peer, context
from test_private_udp import PrivateUdpFixture


LOOP6 = "::1"
TARGET = "[2606:4700:4700::1111]:443"


class PrivateDualStack(PrivateUdpFixture):
    def issue_both(self):
        device = self.root / "device"
        self.pair = self.root / "dual"
        subprocess.run([SERVER, "identity", "request", "--out", device],
                       capture_output=True, check=True, timeout=5)
        subprocess.run([SERVER, "identity", "issue", "--ip", LOCAL, "--alternate-ip", LOOP6,
                        "--client-csr", device / "client.csr", "--out", self.pair],
                       capture_output=True, check=True, timeout=5)
        (device / "client.key").rename(self.pair / "client/client.key")

    def peer(self, ipv6, port=0, *, multiplex=False):
        peer = self.ctx.enter_context(server(MultiplexPeer if multiplex else Peer,
                                             ipv6=ipv6, port=port))
        peer.greeting, peer.protocols, peer.responses = b"", [], {}
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.minimum_version = ssl.TLSVersion.TLSv1_3
        tls.verify_mode = ssl.CERT_REQUIRED
        tls.load_verify_locations(self.pair / "server/client-ca.crt")
        tls.load_cert_chain(self.pair / "server/server.crt", self.pair / "server/server.key")
        tls.set_alpn_protocols(["h2" if multiplex else "http/1.1"])
        peer.tls = tls
        return peer

    def start(self, primary, port, alternate=None, *, hy2=False):
        shutil.copytree(self.pair / "client", self.root / f".fastway/identities/{primary}-{port}")
        if hy2:
            config = hy2_profile(port)
            node = config["proxies"][0]
            node["server"] = primary
            if alternate:
                node["x-fastway-alternate-ip"] = alternate
            engine = Engine(self.root, config, {})
        else:
            engine = Engine(self.root, {}, {})
            args = ["--alternate-ip", alternate] if alternate else []
            generated = subprocess.check_output(
                [SERVER, "profile", primary, "--listen", f"[::]:{port}", *args], timeout=5)
            engine.config.write_bytes(generated)
        engine.start(self.ctx)
        return engine

    def exchange(self, engine):
        sock, response = verify.connect(engine.proxy, TARGET)
        with sock:
            self.assertIn("200 OK", response)
            sock.sendall(b"ping")
            self.assertEqual(verify.receive(sock, 4), b"ping")

    def denied(self, engine, stage):
        sock, response = verify.connect(engine.proxy, "127.0.0.1:443")
        sock.close()
        self.assertIn("502", response)
        quality = engine.status()["quality"]
        self.assertEqual(quality[stage], 1, quality)
        self.assertEqual(quality["standbyRecoveries"], 0)

    def test_ipv6_only_peer_receives_bracketed_connect(self):
        self.issue_both()
        peer = self.peer(True)
        self.exchange(self.start(LOOP6, peer.port))
        self.assertEqual(peer.hits, [
            ("TLSv1.3", f"CONNECT {TARGET} HTTP/1.1\r\nHost: {TARGET}\r\n\r\n")])

    @unittest.skipUnless(h2, "requires Python h2")
    def test_ipv4_refusal_falls_back_to_ipv6_over_h2(self):
        self.issue_both()
        peer = self.peer(True, multiplex=True)
        with socket.socket() as unavailable:
            unavailable.bind((LOCAL, peer.port))
            self.exchange(self.start(LOCAL, peer.port, LOOP6))
        self.assertEqual(peer.hits, [TARGET])

    @unittest.skipUnless(h2, "requires Python h2")
    def test_ipv6_refusal_falls_back_to_ipv4_over_h2(self):
        self.issue_both()
        peer = self.peer(False, multiplex=True)
        with socket.socket(socket.AF_INET6) as unavailable:
            unavailable.bind((LOOP6, peer.port))
            self.exchange(self.start(LOOP6, peer.port, LOCAL))
        self.assertEqual(peer.hits, [TARGET])

    def test_silent_tls_peer_loses_to_authenticated_alternate(self):
        self.issue_both()
        peer = self.peer(False)
        with socket.socket(socket.AF_INET6) as stalled:
            stalled.bind((LOOP6, peer.port))
            stalled.listen()
            stalled.settimeout(2)
            self.exchange(self.start(LOOP6, peer.port, LOCAL))
            with stalled.accept()[0] as attempt:
                attempt.settimeout(2)
                self.assertEqual(attempt.recv(1), b"\x16")
        self.assertEqual(len(peer.hits), 1)

    def test_wrong_ip_on_primary_is_terminal_even_when_alternate_matches(self):
        # The original certificate covers the IPv4 address alone.
        first = self.peer(True)
        alternate = self.peer(False, first.port)
        self.denied(self.start(LOOP6, first.port, LOCAL), "tlsFailures")
        self.assertEqual(first.hits, [])
        self.assertEqual(alternate.hits, [])

    def test_alternate_must_present_a_certificate_for_its_own_ip(self):
        peer = self.peer(True)
        with socket.socket() as unavailable:
            unavailable.bind((LOCAL, peer.port))
            self.denied(self.start(LOCAL, peer.port, LOOP6), "tlsFailures")
        self.assertEqual(peer.hits, [])

    def test_real_ipv6_gateway_denial_cannot_retry_over_ipv4(self):
        self.issue_both()
        port = self.gateway(ipv6=True)
        alternate = self.peer(False, port)
        tls = context(self.pair, self.pair)
        for target in ("[::1]:443", "[fd00::1]:80", "[fe80::1]:443", "[::ffff:127.0.0.1]:443"):
            with self.subTest(target=target), socket.create_connection((LOOP6, port), timeout=5) as raw:
                with tls.wrap_socket(raw, server_hostname=LOOP6) as stream:
                    stream.sendall(f"CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n".encode())
                    self.assertRegex(verify.read_header(stream), r"^HTTP/1\.1 40[03] ")
        self.denied(self.start(LOOP6, port, LOCAL), "connectFailures")
        self.assertEqual(alternate.hits, [])

    def test_private_hysteria2_authenticates_over_ipv6(self):
        self.issue_both()
        port = self.gateway("--hysteria2", ipv6=True)
        self.denied(self.start(LOOP6, port, hy2=True), "connectFailures")

    def test_private_hysteria2_falls_back_within_quic(self):
        self.issue_both()
        port = self.gateway("--hysteria2", ipv6=True)
        with socket.socket(type=socket.SOCK_DGRAM) as stalled:
            stalled.bind((LOCAL, port))
            stalled.settimeout(2)
            self.denied(self.start(LOCAL, port, LOOP6, hy2=True), "connectFailures")
            self.assertTrue(stalled.recv(1500))


if __name__ == "__main__":
    unittest.main()
