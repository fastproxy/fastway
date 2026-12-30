"""Exercise the release core and server against an independent HTTP/3 implementation.

Run from the repository root with Go 1.26 and populated privacy_masque module cache.
All physical and simulated sockets are on loopback. No production DNS is used.
"""
import json
import os
from pathlib import Path
import select
import shutil
import socket
import subprocess
import tempfile
import unittest

from test_core import verify
from test_private_proxy import LOCAL
from test_private_udp import PrivateUdpFixture
from test_udp import frame, udp


class NativeMasque(PrivateUdpFixture):
    @classmethod
    def setUpClass(cls):
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.reference = Path(tmp.name).resolve() / "reference"
        subprocess.run(["go", "build", "-mod=readonly", "-o", cls.reference, "."],
                       cwd=Path(__file__).with_name("privacy_masque"),
                       env=dict(os.environ, GOWORK="off", GOPROXY="off"),
                       timeout=180, check=True)

    def start_peer(self, mode="serve"):
        proc = subprocess.Popen([self.reference, mode], cwd=self.pair,
                                stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        def stop():
            try:
                proc.communicate(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.communicate()
                raise
            self.assertEqual(proc.returncode, 0)
        self.ctx.callback(stop)
        self.assertTrue(select.select([proc.stdout], [], [], 5)[0])
        port = int(proc.stdout.readline())
        self.peer_output = proc.stdout
        self.assertIsNone(proc.poll())
        return port

    def test_independent_peer_tcp_and_interleaved_udp(self):
        port = self.start_peer()
        engine = self.engine(port, network="fwp-h3")
        targets = [("voice.example.org", 443), ("video.example.org", 443)]
        for i in range(5):
            expected = set()
            for addr in targets:
                msg = bytes(range(250)) * i
                self.client.sendto(frame(addr, msg), self.relay)
                expected.add(frame(addr, f"{addr[0]}:443|".encode() + msg))
            for _ in targets:
                data, peer = self.client.recvfrom(2048)
                self.assertEqual(peer, self.relay)
                self.assertIn(data, expected)
                expected.remove(data)
        with verify.socks(engine.proxy, "stream.example.org", 443) as stream:
            stream.sendall(b"test")
            self.assertEqual(verify.receive(stream, 8), b"tcp:test")
        code, data = engine.api("/connections")
        self.assertEqual(code, 200)
        self.assertEqual(json.loads(data)["connections"], [])

    def test_missing_datagrams_never_dials_tcp_or_sends_direct(self):
        port = self.start_peer("no-datagrams")
        with socket.socket() as tcp, udp() as destination:
            tcp.bind((LOCAL, port))
            tcp.listen()
            engine = self.engine(port, network="fwp-h3")
            self.client.sendto(frame(("voice.example.org", 443), b"test"), self.relay)
            self.assertTrue(select.select([self.peer_output], [], [], 3)[0])
            self.assertEqual(self.peer_output.readline(), b"authenticated\n")
            self.client.sendto(frame(destination.getsockname(), b"private"), self.relay)
            self.assertFalse(select.select([tcp, destination, self.client], [], [], 0.6)[0])
            self.assertEqual(engine.status()["quality"]["standbyRecoveries"], 0)

    def test_reference_client_observes_authenticated_403(self):
        shutil.copy(self.pair / "client/client.crt", self.pair / "server/privacy-client.crt")
        port = self.gateway("--fwp-h3", "--udp-ports", "443")
        status = subprocess.check_output([self.reference, "denied", str(port)],
                                         cwd=self.pair, timeout=6)
        self.assertEqual(status.strip(), b"403")


if __name__ == "__main__":
    unittest.main()
