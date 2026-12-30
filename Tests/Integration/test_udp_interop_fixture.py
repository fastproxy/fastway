from contextlib import ExitStack
import socket
import unittest
from unittest.mock import patch
import uuid

from udp_interop_fixture import ipv4_fixture
from verify_udp_interop import gateway_for

LOCAL = "127.0.0.1"


def hello(identity):
    return b"\x00" + identity.bytes + b"\x00\x02\x01\xbb\x02\x19sp.packet-addr.v2fly.arpa"


def frame(address, data):
    body = b"\x01" + socket.inet_aton(address[0]) + address[1].to_bytes(2, "big") + data
    return len(body).to_bytes(2, "big") + body


class UdpInteropFixture(unittest.TestCase):
    def test_mihomo_uses_the_fixture_unless_direct_is_requested(self):
        for platform in ("darwin", "linux"):
            for peer, direct, enabled in [
                ("mihomo", False, True),
                ("mihomo", True, False),
                ("sing-box", False, False),
                ("sing-box", True, False),
            ]:
                with self.subTest(platform=platform, peer=peer, direct=direct):
                    with patch("sys.platform", platform), ExitStack() as stack:
                        self.assertEqual(gateway_for(stack, peer, direct) is not None, enabled)

    def test_authentication_and_bidirectional_packets(self):
        with ipv4_fixture() as server, socket.create_connection(server.server_address, 2) as stream:
            config = server.proxy()
            self.assertEqual((config["server"], config["port"]), server.server_address)
            self.assertEqual(config["packet-encoding"], "packetaddr")
            header = hello(uuid.UUID(config["uuid"]))
            stream.sendall(header[:7])
            stream.sendall(header[7:])
            with stream.makefile("rb") as reader:
                self.assertEqual(reader.read(2), b"\x00\x00")
                for size in (1, 1200, 4096):
                    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as target:
                        target.bind((LOCAL, 0))
                        target.settimeout(2)
                        address = target.getsockname()
                        request, reply = b"Q" * size, b"R" * size
                        wire = frame(address, request)
                        stream.sendall(wire[:1])
                        stream.sendall(wire[1:])
                        received, source = target.recvfrom(8192)
                        self.assertEqual(received, request)
                        self.assertEqual(source[0], LOCAL)
                        server.check_request(source, address)
                        target.sendto(reply, source)
                        self.assertEqual(reader.read(len(wire)), frame(address, reply))
            self.assertEqual(server.completed, 3)
        self.assertEqual(server.fileno(), -1)

    def test_shutdown_joins_the_worker_and_reports_a_stalled_frame(self):
        with ExitStack() as clients:
            with self.assertRaisesRegex(AssertionError, "fixture failed") as error:
                with ipv4_fixture() as server:
                    stream = clients.enter_context(socket.create_connection(server.server_address, 3))
                    reader = clients.enter_context(stream.makefile("rb"))
                    stream.sendall(hello(uuid.UUID(server.proxy()["uuid"])) + b"\x00")
                    self.assertEqual(reader.read(2), b"\x00\x00")
            self.assertIsInstance(error.exception.__cause__, socket.timeout)
            self.assertEqual(reader.read(1), b"")
            self.assertEqual(server.fileno(), -1)

    def test_wrong_identity_fails_before_forwarding(self):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as target:
            target.bind((LOCAL, 0))
            target.settimeout(.05)
            with self.assertRaisesRegex(AssertionError, "fixture failed"):
                with ipv4_fixture() as server, socket.create_connection(server.server_address, 2) as stream:
                    stream.sendall(hello(uuid.uuid4()) + frame(target.getsockname(), b"blocked"))
                    try:
                        self.assertEqual(stream.recv(2), b"")
                    except ConnectionResetError:
                        pass
            with self.assertRaises(socket.timeout):
                target.recvfrom(16)

    def test_rejects_invalid_address_port_and_length(self):
        for data in [
            frame((LOCAL, 1023), b"blocked"),
            frame(("0.0.0.0", 12345), b"blocked"),
            b"\x00\x07\x02\x7f\x00\x00\x01\x12\x34",
            b"\x00\x06",
            b"\xff\xff",
            b"\x00\x08\x01",
        ]:
            with self.subTest(size=len(data)), self.assertRaisesRegex(AssertionError, "fixture failed"):
                with ipv4_fixture() as server, socket.create_connection(server.server_address, 2) as stream:
                    stream.sendall(hello(uuid.UUID(server.proxy()["uuid"])))
                    with stream.makefile("rb") as reader:
                        self.assertEqual(reader.read(2), b"\x00\x00")
                        with patch.object(socket.socket, "connect") as connect:
                            stream.sendall(data)
                            stream.shutdown(socket.SHUT_WR)
                            self.assertEqual(reader.read(1), b"")
                            connect.assert_not_called()
