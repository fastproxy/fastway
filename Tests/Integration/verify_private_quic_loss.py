"""Test private application UDP under deterministic QUIC packet loss.

Run only in the disposable Linux guest configured for verify_private_udp.py.
The loss fixture handles just one synthetic connection. It doesn't change any
system routes, traffic shaping, forwarding settings or trust anchors.
"""
import select
import socket
import time
import unittest

import measure_gateway as gw
from test_udp import frame, udp


class LocalLink:
    """Relay one local QUIC session, counting outer datagrams in each direction."""

    def __init__(self, stack, server_port):
        self.front = stack.enter_context(udp())
        self.back = stack.enter_context(udp())
        self.back.connect(("127.0.0.1", server_port))
        self.port = self.front.getsockname()[1]
        self.client = None
        self.reset(0)

    def reset(self, interval):
        self.interval = interval
        self.packets = [0, 0]
        self.dropped = [0, 0]

    def receive(self, application):
        if self.wait([application], 2):
            return application.recvfrom(65535)
        raise TimeoutError("missing application datagram")

    def wait(self, applications, duration):
        deadline = time.monotonic() + duration
        while (remaining := deadline - time.monotonic()) > 0:
            ready, _, _ = select.select([*applications, self.front, self.back], [], [], remaining)
            if any(source in applications for source in ready):
                return True
            for source in ready:
                packet, addr = source.recvfrom(65535)
                if source is self.front:
                    if self.client is None:
                        gw.check(addr[0], "127.0.0.1")
                        self.client = addr
                    gw.check(addr, self.client)
                    side = 0
                else:
                    gw.check(addr, self.back.getpeername())
                    side = 1
                self.packets[side] += 1
                if self.interval and self.packets[side] % self.interval == 0:
                    self.dropped[side] += 1
                    continue
                sent = self.back.send(packet) if side == 0 else self.front.sendto(packet, self.client)
                gw.check(sent, len(packet))
        return False


class PrivateQuicLoss(gw.PrivateUdpFixture):
    def exercise(self, protocol):
        address = gw.isolated_address()
        origin = self.ctx.enter_context(socket.socket(type=socket.SOCK_DGRAM))
        origin.bind((address, 0))
        target = origin.getsockname()
        listener = "--hysteria2" if protocol == "hysteria2" else "--multi"
        port = self.gateway(listener, "--udp-ports", str(target[1]))
        link = LocalLink(self.ctx, port)
        # Reserve an unused primary TCP port while exercising auxiliary transports.
        if protocol == "hysteria2":
            engine = self.engine(link.port, network="h2")
        else:
            unused = self.ctx.enter_context(socket.socket(type=socket.SOCK_DGRAM))
            primary = self.ctx.enter_context(socket.socket())
            primary.bind(("127.0.0.1", self.reserve_port(unused)))
            engine = self.engine(primary.getsockname()[1], network="h2", options={
                "x-fastway-multi-port": link.port,
            })
        gw.choose(engine, protocol)

        def exchange(number):
            data = number.to_bytes(4, "big") + b"x" * 2044
            packet = frame(target, data)
            self.assertEqual(self.client.sendto(packet, self.relay), len(packet))
            received, source = link.receive(origin)
            self.assertEqual(received, data)
            self.assertEqual(origin.sendto(received, source), len(data))
            self.assertEqual(link.receive(self.client), (packet, self.relay))
            return source

        peer = exchange(0)
        gw.route(engine, protocol, "udp")
        sent = 1
        for interval in (0, 100, 20):
            link.reset(interval)
            for _ in range(128):
                self.assertEqual(exchange(sent), peer)
                sent += 1
            self.assertGreaterEqual(min(link.packets), 128)
            expected = [n // interval if interval else 0 for n in link.packets]
            self.assertEqual(link.dropped, expected)
            gw.route(engine, protocol, "udp")
            entry, = gw.api(engine, "/connections")["connections"]
            self.assertEqual((entry["upload"], entry["download"]), (sent * 2048,) * 2)
            gw.emit(protocol=protocol, interval=interval, echoes=128, size=2048,
                    packets=link.packets, dropped=link.dropped)
        link.reset(0)
        self.assertFalse(link.wait([origin, self.client], 0.1))

    def test_hysteria_2(self):
        self.exercise("hysteria2")

    def test_hysteria_1(self):
        self.exercise("hysteria")

    def test_http_3(self):
        self.exercise("h3")

    def test_tuic_4(self):
        self.exercise("tuic4")

    def test_tuic_5(self):
        self.exercise("tuic")


if __name__ == "__main__":
    unittest.main(verbosity=2)
