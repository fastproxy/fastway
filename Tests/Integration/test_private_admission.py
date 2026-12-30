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
        import h2.config
        import h2.connection
        import h2.events

        port = self.start_server()
        trusted = context(self.pair, self.pair)
        trusted.set_alpn_protocols(["h2"])
        with verify.dial(port) as raw, trusted.wrap_socket(raw, server_hostname=LOCAL) as client:
            self.assertEqual(client.selected_alpn_protocol(), "h2")
            config = h2.config.H2Configuration(client_side=True, header_encoding="ascii",
                                                validate_outbound_headers=False)
            conn = h2.connection.H2Connection(config=config)

            def receive(kind):
                while True:
                    data = client.recv(16384)
                    self.assertTrue(data)
                    for event in conn.receive_data(data):
                        if isinstance(event, kind):
                            return event

            # A TLS 1.3 client can finish before the server processes its
            # certificate. Server SETTINGS arrive after the handshake slot is free.
            conn.initiate_connection()
            client.sendall(conn.data_to_send())
            receive(h2.events.RemoteSettingsChanged)
            pending_context = context(self.pair, self.pair)
            for index in range(8):
                pending = self.ctx.enter_context(verify.dial(port))
                pending.settimeout(2)
                outgoing = ssl.MemoryBIO()
                tls = pending_context.wrap_bio(ssl.MemoryBIO(), outgoing, server_hostname=LOCAL)
                with self.assertRaises(ssl.SSLWantReadError):
                    tls.do_handshake()
                pending.sendall(outgoing.read())
                self.assertTrue(pending.recv(1), f"handshake {index + 1} was not admitted")
            with verify.dial(port) as excess:
                excess.settimeout(2)
                self.assertFalse(excess.recv(1))
            conn.send_headers(1, [(":method", "CONNECT"), (":authority", "127.0.0.1:443")])
            client.sendall(conn.data_to_send())
            response = receive(h2.events.ResponseReceived)
            self.assertEqual(response.stream_id, 1)
            self.assertEqual(dict(response.headers)[":status"], "403")


if __name__ == "__main__":
    unittest.main()
