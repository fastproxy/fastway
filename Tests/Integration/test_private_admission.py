"""TLS admission checks against the loopback gateway with temporary identities."""
import ssl
import subprocess
import unittest

from test_core import verify
from test_private_proxy import GatewayTestCase, LOCAL, OPENSSL, context, issue


class PrivateAdmission(GatewayTestCase):
    def test_client_certificate_required_without_ca_hints(self):
        port = self.start_server()
        result = subprocess.run(
            [OPENSSL, "s_client", "-connect", f"{LOCAL}:{port}", "-tls1_3", "-ign_eof",
             "-verify_ip", LOCAL, "-verify_return_error", "-CAfile", self.pair / "client/server-ca.crt"],
            input=b"", capture_output=True, timeout=5,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue(b"alert number 116" in result.stderr, "expected certificate_required")
        self.assertTrue(b"No client certificate CA names sent" in result.stdout,
                        "server advertised client CA names")

    def test_failed_authentication_releases_capacity_for_h2(self):
        port = self.start_server()
        untrusted = context(self.pair, issue(self.root / "other"))
        untrusted.set_alpn_protocols(["h2"])
        for _ in range(8):
            with self.assertRaises((ssl.SSLError, ConnectionResetError)):
                with verify.dial(port) as raw, untrusted.wrap_socket(raw, server_hostname=LOCAL) as client:
                    client.recv(1)
        trusted = context(self.pair, self.pair)
        trusted.set_alpn_protocols(["h2"])
        with verify.dial(port) as raw, trusted.wrap_socket(raw, server_hostname=LOCAL) as client:
            self.assertEqual(client.selected_alpn_protocol(), "h2")
            self.assertTrue(client.recv(1), "expected the server's HTTP/2 preface")

    def test_only_pending_handshakes_count_toward_source_limit(self):
        port = self.start_server()
        trusted = context(self.pair, self.pair)
        with verify.dial(port) as raw, trusted.wrap_socket(raw, server_hostname=LOCAL) as client:
            self.assertEqual(client.selected_alpn_protocol(), "http/1.1")
            for _ in range(8):
                pending = self.ctx.enter_context(verify.dial(port))
                pending.settimeout(2)
                # Keep each handshake pending after the server responds to ClientHello.
                outgoing = ssl.MemoryBIO()
                tls = trusted.wrap_bio(ssl.MemoryBIO(), outgoing, server_hostname=LOCAL)
                with self.assertRaises(ssl.SSLWantReadError):
                    tls.do_handshake()
                pending.sendall(outgoing.read())
                self.assertTrue(pending.recv(1))
            with verify.dial(port) as excess:
                excess.settimeout(2)
                self.assertFalse(excess.recv(1))
            client.sendall(b"CONNECT 127.0.0.1:443 HTTP/1.1\r\nHost: 127.0.0.1:443\r\n\r\n")
            self.assertTrue(client.recv(1024).startswith(b"HTTP/1.1 403 "))


if __name__ == "__main__":
    unittest.main()
