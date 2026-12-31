from concurrent.futures import ThreadPoolExecutor
import socket
import ssl
import unittest

from test_private_cli import LocalCLI
from test_private_proxy import LOCAL


class PrivateDeploymentTests(LocalCLI):
    @unittest.skipUnless(ssl.HAS_TLSv1_3, "Python linked with TLS 1.3 is required")
    def test_offline_pairing_and_configuration(self):
        device = self.home / "device"
        pair = self.home / "gateway"
        self.report("identity", "request", "--out", device, "--json")
        self.assertEqual({p.name for p in device.iterdir()}, {"client.key", "client.csr"})
        self.report("--json", "identity", "issue", "--ip", LOCAL,
                    "--client-csr", device / "client.csr", "--out", pair)
        server, client = pair / "server", pair / "client"
        self.assertEqual({p.name for p in server.iterdir()}, {"server.key", "server.crt", "client-ca.crt"})
        self.assertEqual({p.name for p in client.iterdir()}, {"client.crt", "server-ca.crt"})
        for key in (device / "client.key", server / "server.key"):
            self.assertEqual(key.stat().st_mode & 0o077, 0)
        self.assertNotEqual((server / "client-ca.crt").read_bytes(), (client / "server-ca.crt").read_bytes())

        gateway = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        gateway.minimum_version = ssl.TLSVersion.TLSv1_3
        gateway.verify_mode = ssl.CERT_REQUIRED
        gateway.load_verify_locations(server / "client-ca.crt")
        gateway.load_cert_chain(server / "server.crt", server / "server.key")
        peer = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        peer.load_verify_locations(client / "server-ca.crt")
        peer.load_cert_chain(client / "client.crt", device / "client.key")
        left, right = socket.socketpair()
        with left, right, ThreadPoolExecutor(max_workers=1) as pool:
            left.settimeout(5)
            right.settimeout(5)
            handshake = pool.submit(gateway.wrap_socket, left, server_side=True)
            with peer.wrap_socket(right, server_hostname=LOCAL), handshake.result() as stream:
                self.assertEqual(stream.version(), "TLSv1.3")

        with socket.socket() as busy:
            busy.bind((LOCAL, 0))
            busy.listen()
            options = ["--listen", f"{LOCAL}:{busy.getsockname()[1]}", "--credentials-dir", server]
            checked = self.report("config", "validate", *options, "--json")
            self.assertTrue(checked["valid"])
            lifetime = checked["valid_for"]
            self.assertGreater(lifetime["server_seconds"], 364 * 86400)
            self.assertGreater(lifetime["client_ca_seconds"], lifetime["server_seconds"])
            self.assertTrue(self.report("--check", *options, "--json")["valid"])
            (server / "server.key").write_bytes((device / "client.key").read_bytes())
            self.report("--json", "config", "validate", *options, expect=1)

    def test_identity_errors_preserve_existing_keys_and_redact_bad_requests(self):
        device = self.home / "device"
        self.report("identity", "request", "--out", device, "--json")
        original = (device / "client.key").read_bytes()
        self.report("identity", "request", "--out", device, "--json", expect=1)
        self.assertTrue(original == (device / "client.key").read_bytes(), "existing client key changed")
        csr = self.home / "invalid.csr"
        csr.write_text("synthetic-invalid-request")
        pair = self.home / "gateway"
        result = self.report("identity", "issue", "--ip", LOCAL, "--client-csr", csr,
                             "--out", pair, "--json", expect=1)
        self.assertNotIn(csr.read_text(), result["error"])
        self.assertFalse(pair.exists())
