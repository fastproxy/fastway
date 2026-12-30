"""Run only in the loopback-only Linux guest described in verify_private_udp.py."""
import json
import select
import shutil
import socket
import time
import unittest

from test_core import verify
from test_private_proxy import issue
from test_private_udp import PrivateUdpFixture
from test_udp import associate, frame, udp
from verify_private_udp import isolated_address, short_certificate


class MasqueGateway(PrivateUdpFixture):
    def setUp(self):
        self.address = isolated_address()
        super().setUp()
        self.pin = self.pair / "server/privacy-client.crt"

    def origin(self, port=0):
        sock = self.ctx.enter_context(socket.socket(type=socket.SOCK_DGRAM))
        sock.bind((self.address, port))
        sock.settimeout(3)
        return sock

    def start(self, *origins, paired=None):
        shutil.copy((paired or self.pair) / "client/client.crt", self.pin)
        ports = ",".join(str(sock.getsockname()[1]) for sock in origins)
        options = ["--udp-ports", ports] if ports else []
        port = self.gateway("--fwp-h3", *options)
        return self.engine(port, network="fwp-h3")

    def exchange(self, origin, data, *, domain=False):
        target = origin.getsockname()
        if domain:
            target = ("private-gateway.test", target[1])
        self.client.sendto(frame(target, data), self.relay)
        received, peer = origin.recvfrom(4096)
        self.assertEqual(received, data)
        origin.sendto(data[::-1], peer)
        self.assertEqual(self.client.recvfrom(4096), (frame(target, data[::-1]), self.relay))
        return peer

    def listen(self):
        listener = self.ctx.enter_context(socket.socket())
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        listener.bind((self.address, 443))
        listener.listen()
        listener.settimeout(3)
        return listener

    def test_multiple_datagram_flows_and_tcp(self):
        first, second = self.origin(443), self.origin()
        engine = self.start(first, second)
        listener = self.listen()
        with verify.socks(engine.proxy, *first.getsockname()) as stream, listener.accept()[0] as peer:
            stream.settimeout(3)
            peer.settimeout(3)
            for size in [10, 0, 1100, 1200, 35]:
                msg = bytes(i % 251 for i in range(size))
                stream.sendall(b"tcp")
                source = self.exchange(first, msg)
                self.exchange(second, msg[::-1], domain=True)
                self.assertEqual(verify.receive(peer, 3), b"tcp")
                peer.sendall(b"ok")
                self.assertEqual(verify.receive(stream, 2), b"ok")
            self.assertEqual(json.loads(engine.api("/connections")[1])["connections"], [])
            self.client.sendto(frame(first.getsockname(), bytes(4096)), self.relay)
            self.assertFalse(select.select([first, self.client], [], [], 0.2)[0])
            first.sendto(bytes(4096), source)
            self.assertFalse(select.select([self.client], [], [], 0.2)[0])
            self.exchange(second, b"unrelated", domain=True)
            self.assertEqual(self.exchange(first, b"after"), source)

    def test_no_udp_port_grant(self):
        denied = self.origin()
        self.start()
        self.client.sendto(frame(denied.getsockname(), b"disabled"), self.relay)
        self.assertFalse(select.select([denied, self.client], [], [], 0.6)[0])

    def test_new_flow_after_gateway_restart_does_not_replay_a_cancelled_open(self):
        origin = self.origin()
        target = origin.getsockname()
        options = ("--fwp-h3", "--udp-ports", str(target[1]))
        shutil.copy(self.pair / "client/client.crt", self.pin)
        port = self.gateway(*options)
        engine = self.engine(port, network="fwp-h3")
        self.exchange(origin, b"active")
        self.gateway_process.terminate()
        self.gateway_process.wait(timeout=4)
        self.client.sendto(frame(target, b"old"), self.relay)
        pending, relay = associate(engine.proxy)
        with pending, udp() as stalled:
            stalled.sendto(frame(target, b"cancelled"), relay)
            # Wait through the six-second route deadline with the old QUIC peer gone.
            watched = [origin, self.client, stalled]
            self.assertFalse(select.select(watched, [], [], 6.6)[0])
            self.gateway(*options, port=port)
            control, new_relay = associate(engine.proxy)
            with control, udp() as fresh:
                fresh.sendto(frame(target, b"fresh"), new_relay)
                payload, source = origin.recvfrom(1024)
                self.assertEqual(payload, b"fresh")
                origin.sendto(b"reply", source)
                self.assertEqual(fresh.recvfrom(1024), (frame(target, b"reply"), new_relay))
                self.assertFalse(select.select(watched + [fresh], [], [], 0.3)[0])

    def test_post_resolution_checks_and_ports(self):
        allowed, denied = self.origin(), self.origin()
        self.start(allowed)
        self.exchange(allowed, b"before", domain=True)
        for target in [denied.getsockname(), ("mixed-gateway.test", allowed.getsockname()[1])]:
            self.client.sendto(frame(target, b"denied"), self.relay)
        self.assertFalse(select.select([allowed, denied, self.client], [], [], 0.6)[0])
        self.exchange(allowed, b"after", domain=True)

    def test_pinned_leaf_is_required_even_with_valid_mutual_tls(self):
        denied = self.origin()
        self.start(denied, paired=issue(self.root / "other"))
        self.client.sendto(frame(denied.getsockname(), b"not paired"), self.relay)
        self.assertFalse(select.select([denied, self.client], [], [], 0.6)[0])

    def end_authorization(self, role=None):
        end = short_certificate(self.pair, role) if role else None
        origin = self.origin()
        engine = self.start(origin)
        peer = self.exchange(origin, b"before")
        listener = self.listen()
        stream = self.ctx.enter_context(verify.socks(engine.proxy, *listener.getsockname()))
        target = self.ctx.enter_context(listener.accept()[0])
        for sender, receiver in [(stream, target), (target, stream)]:
            receiver.settimeout(2)
            sender.sendall(b"active")
            self.assertEqual(verify.receive(receiver, 6), b"active")
        if end:
            self.assertLess(time.time(), end)
            time.sleep(max(0, end - time.time()))
        else:
            self.pin.unlink()
            time.sleep(1.1)
        self.client.sendto(frame(origin.getsockname(), b"late"), self.relay)
        origin.sendto(b"late", peer)
        for sender in (stream, target):
            try:
                sender.sendall(b"late")
            except ConnectionError:
                pass
        ctl, relay = associate(engine.proxy)
        with ctl, udp() as fresh, verify.dial(engine.proxy) as new_tcp:
            fresh.sendto(frame(origin.getsockname(), b"new"), relay)
            new_tcp.sendall(b"\x05\x01\x00")
            self.assertEqual(verify.receive(new_tcp, 2), b"\x05\x00")
            new_tcp.sendall(b"\x05\x01\x00" + frame(listener.getsockname(), b"")[3:])
            self.assertFalse(select.select([listener, origin, self.client, fresh], [], [], 0.7)[0])
        try:
            self.assertEqual(target.recv(1), b"")
        except ConnectionResetError:
            pass
        if select.select([stream], [], [], 0)[0]:
            try:
                self.assertEqual(stream.recv(1), b"")
            except ConnectionResetError:
                pass

    def test_revocation(self):
        self.end_authorization()

    def test_client_expiry(self):
        self.end_authorization("client")

    def test_server_expiry(self):
        self.end_authorization("server")


if __name__ == "__main__":
    unittest.main()
