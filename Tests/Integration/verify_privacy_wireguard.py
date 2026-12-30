"""Run from the repository root with the release binaries, OpenSSL 3 and Go 1.26.

The build uses cached Go modules only. Populate the cache separately with
`cd Tests/Integration/privacy_wireguard && go mod download` if needed.
The WireGuard backend and all inner DNS, TCP and UDP services are synthetic.
"""
import os
from pathlib import Path
import select
import shutil
import socket
import subprocess
import tempfile
import time
import unittest

from test_core import verify
from test_private_proxy import LOCAL, SERVER, issue
from test_private_udp import PrivateUdpFixture
from test_udp import associate, frame, udp
from verify_private_udp import short_certificate


TARGET = ("voice.example.org", 443)


class ProtectedWireGuard(PrivateUdpFixture):
    @classmethod
    def setUpClass(cls):
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.backend = Path(tmp.name).resolve() / "peer"
        subprocess.run(["go", "build", "-mod=readonly", "-o", cls.backend, "."],
                       cwd=Path(__file__).with_name("privacy_wireguard"),
                       env=dict(os.environ, GOWORK="off", GOPROXY="off"),
                       check=True, timeout=180)

    def read_peer(self):
        self.assertTrue(select.select([self.peer.stdout], [], [], 5)[0], "peer timeout")
        reply = self.peer.stdout.readline()
        self.assertTrue(reply, "peer stopped unexpectedly")
        return [int(n) for n in reply.split()]

    def counts(self):
        self.peer.stdin.write(b"counts\n")
        self.peer.stdin.flush()
        queries, packets, messages = self.read_peer()
        return queries, packets, messages

    def stop_peer(self):
        try:
            self.peer.communicate(timeout=4)
        except subprocess.TimeoutExpired:
            self.peer.kill()
            self.peer.communicate()
            raise
        self.assertEqual(self.peer.returncode, 0)

    def start_peer(self, port, *options):
        identity = self.root / ".fastway/identities" / f"{LOCAL}-{port}"
        identity.mkdir(mode=0o700, parents=True)
        self.peer = subprocess.Popen([self.backend, *options], cwd=identity,
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.ctx.callback(self.stop_peer)
        backend_port, = self.read_peer()
        self.assertEqual(self.counts(), (0, 0, 0))
        return backend_port

    def start_gateway(self, port, backend_port):
        gateway = subprocess.Popen([SERVER, "--listen", f"{LOCAL}:{port}", "--credentials-dir",
                                    self.pair / "server", "--fwp-wg", str(backend_port)])
        self.ctx.callback(gateway.wait, timeout=4)
        self.ctx.callback(gateway.terminate)
        for _ in range(100):
            self.assertIsNone(gateway.poll(), "gateway failed during startup")
            try:
                with verify.dial(port):
                    return gateway
            except ConnectionRefusedError:
                time.sleep(0.02)
        self.fail("gateway not ready")

    def start_dot(self, mode):
        with socket.socket(type=socket.SOCK_DGRAM) as reservation:
            port = self.reserve_port(reservation)
            backend = self.start_peer(port, mode)
        shutil.copy(self.pair / "client/client.crt", self.pair / "server/privacy-client.crt")
        self.start_gateway(port, backend)
        return self.engine(port, network="fwp-wg")

    def assert_dot(self, *, connections, handshakes, queries, udp=0, tcp=0):
        plain_udp, packets, messages = self.counts()
        self.peer.stdin.write(b"dot\n")
        self.peer.stdin.flush()
        accepted, verified, questions, plain_tcp, origin_tcp = self.read_peer()
        self.assertEqual((plain_udp, plain_tcp), (0, 0))
        self.assertEqual((origin_tcp, packets, messages), (tcp, udp, tcp))
        self.assertEqual((accepted, verified, questions), (connections, handshakes, queries))

    def test_dot_cache_and_connection_lifetime(self):
        engine = self.start_dot("valid")

        def exchange(host):
            target = (host, 443)
            self.client.sendto(frame(target, b"query"), self.relay)
            self.assertEqual(self.client.recvfrom(2048), (frame(target, b"udp:query"), self.relay))

        exchange(TARGET[0])
        self.assert_dot(connections=1, handshakes=1, queries=1, udp=1)
        with verify.socks(engine.proxy, *TARGET) as stream:
            stream.sendall(b"ping")
            self.assertEqual(verify.receive(stream, 8), b"tcp:ping")
        self.assert_dot(connections=1, handshakes=1, queries=1, udp=1, tcp=1)
        exchange("video.example.org")
        self.assert_dot(connections=1, handshakes=1, queries=2, udp=2, tcp=1)
        time.sleep(5.25)
        exchange("screen.example.org")
        self.assert_dot(connections=2, handshakes=2, queries=3, udp=3, tcp=1)

    def check_dot_denied(self, mode, *, queries):
        engine = self.start_dot(mode)
        sock, response = verify.connect(engine.proxy, "voice.example.org:443")
        sock.close()
        self.assertRegex(response, r"^HTTP/1\.1 502 ")
        self.assert_dot(connections=1, handshakes=queries, queries=queries)
        self.client.sendto(frame(TARGET, b"denied"), self.relay)
        self.assertFalse(select.select([self.client], [], [], 0.4)[0])
        self.assert_dot(connections=2, handshakes=2 * queries, queries=2 * queries)
        self.assertEqual(engine.status()["quality"]["standbyRecoveries"], 0)

    def test_dot_wrong_name(self):
        self.check_dot_denied("wrong-name", queries=0)

    def test_dot_expired_leaf(self):
        self.check_dot_denied("expired", queries=0)

    def test_dot_mismatched_id(self):
        self.check_dot_denied("mismatch", queries=1)

    def test_dot_truncated_answer(self):
        self.check_dot_denied("truncated", queries=1)

    def exercise(self, role=None):
        with socket.socket(type=socket.SOCK_DGRAM) as reservation:
            port = self.reserve_port(reservation)
            backend_port = self.start_peer(port)
        end = short_certificate(self.pair, role) if role else None
        pin = self.pair / "server/privacy-client.crt"
        shutil.copy(self.pair / "client/client.crt", pin)
        gateway = self.start_gateway(port, backend_port)
        engine = self.engine(port, network="fwp-wg")
        self.assertEqual(self.relay[0], LOCAL)
        for payload in [b"voice", bytes(range(256)) * 4, b"last"]:
            self.client.sendto(frame(TARGET, payload), self.relay)
            self.assertEqual(self.client.recvfrom(2048), (frame(TARGET, b"udp:" + payload), self.relay))
        stream = self.ctx.enter_context(verify.socks(engine.proxy, *TARGET))
        stream.sendall(b"ping")
        self.assertEqual(verify.receive(stream, 8), b"tcp:ping")
        before = self.counts()
        self.assertGreater(before[0], 0)
        self.assertEqual(before[1:], (3, 1))
        self.assertIsNone(gateway.poll())

        if end:
            self.assertLess(time.time(), end)
            time.sleep(max(0, end - time.time()))
        else:
            pin.unlink()
            self.assertEqual(gateway.wait(timeout=2), 0)
        self.client.sendto(frame(TARGET, b"late"), self.relay)
        stream.settimeout(0.3)
        try:
            stream.sendall(b"late")
            self.assertEqual(stream.recv(1), b"")
        except (ConnectionError, socket.timeout):
            pass
        self.assertEqual(gateway.wait(timeout=2), 0)
        retired = self.ctx.enter_context(socket.socket(type=socket.SOCK_DGRAM))
        retired.bind((LOCAL, port))
        control, relay = associate(engine.proxy)
        with control, udp() as fresh:
            self.assertEqual(relay[0], LOCAL)
            fresh.sendto(frame(TARGET, b"new"), relay)
            readable, _, _ = select.select([self.client, fresh, retired], [], [], 0.4)
            self.assertNotIn(retired, readable, "UDP sent without a live TLS authorization")
            self.assertFalse(readable, "unexpected UDP reply after authorization ended")
        self.assertEqual(self.counts(), before)

    def test_active_flow_revocation(self):
        self.exercise()

    def test_device_expiry(self):
        self.exercise("client")

    def test_server_expiry(self):
        self.exercise("server")

    def check_rejected_pair(self, pin):
        with socket.socket(type=socket.SOCK_DGRAM) as reservation:
            port = self.reserve_port(reservation)
            backend_port = self.start_peer(port)
        shutil.copy(pin, self.pair / "server/privacy-client.crt")
        gateway = self.start_gateway(port, backend_port)
        engine = self.engine(port, network="fwp-wg")
        self.client.sendto(frame(TARGET, b"test"), self.relay)
        sock, response = verify.connect(engine.proxy, "voice.example.org:443")
        sock.close()
        self.assertRegex(response, r"^HTTP/1\.1 502 ")
        self.assertFalse(select.select([self.client], [], [], 0.3)[0])
        self.assertIsNone(gateway.poll())
        self.assertEqual(self.counts(), (0, 0, 0))
        self.assertEqual(engine.status()["quality"]["standbyRecoveries"], 0)

    def test_trusted_client_must_match_the_paired_certificate(self):
        other = issue(self.root / "other")
        self.check_rejected_pair(other / "client/client.crt")

    def test_client_rejects_wrong_server_ip(self):
        self.pair = issue(self.root / "other", "192.0.2.44")
        self.check_rejected_pair(self.pair / "client/client.crt")

    def test_both_edges_protect_native_headers_on_loopback(self):
        outside = self.ctx.enter_context(socket.socket(type=socket.SOCK_DGRAM))
        port = self.reserve_port(outside)
        listener = self.ctx.enter_context(socket.socket())
        listener.bind((LOCAL, port))
        listener.listen()
        listener.settimeout(3)
        backend = self.start_peer(port)
        with socket.socket(type=socket.SOCK_DGRAM) as reservation:
            gateway = self.reserve_port(reservation)
        shutil.copy(self.pair / "client/client.crt", self.pair / "server/privacy-client.crt")
        self.start_gateway(gateway, backend)
        self.engine(port, network="fwp-wg")
        upstream = self.ctx.enter_context(udp())
        upstream.connect((LOCAL, gateway))
        self.client.sendto(frame(TARGET, b"voice"), self.relay)
        incoming = self.ctx.enter_context(listener.accept()[0])
        incoming.settimeout(2)
        outgoing = self.ctx.enter_context(socket.create_connection((LOCAL, gateway), 2))
        # Pass the test pair's TLS records through unchanged. Keep only UDP lengths.
        streams = {incoming: outgoing, outgoing: incoming}
        lengths = {outside: [], upstream: []}
        remote = None
        end = time.monotonic() + 5
        sockets = [*streams, *lengths, self.client]
        while True:
            ready, _, _ = select.select(sockets, [], [], max(0, end - time.monotonic()))
            if self.client in ready:
                break
            self.assertTrue(ready and time.monotonic() < end, "protected echo timed out")
            for sock in ready:
                if sock in streams:
                    chunk = sock.recv(16384)
                    self.assertTrue(chunk, "early control close")
                    streams[sock].sendall(chunk)
                    continue
                data, source = sock.recvfrom(2048)
                if len(data) != 24:  # Initial address confirmation
                    self.assertGreaterEqual(len(data), 32)
                    self.assertTrue(data[1:4] != bytes(3), "exposed native header")
                    lengths[sock].append(len(data))
                if sock is outside:
                    if remote is None:
                        remote = source
                    self.assertEqual(source, remote)
                    upstream.send(data)
                else:
                    self.assertIsNotNone(remote)
                    outside.sendto(data, remote)
        self.assertEqual(self.client.recvfrom(2048), (frame(TARGET, b"udp:voice"), self.relay))
        for sock, handshake in ((outside, 148), (upstream, 92)):
            self.assertGreaterEqual(len(lengths[sock]), 2)
            self.assertEqual(lengths[sock][0], handshake)


if __name__ == "__main__":
    unittest.main()
