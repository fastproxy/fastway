import errno
import json
from pathlib import Path
import secrets
import select
import shutil
import socket
import socketserver
import ssl
import struct
import subprocess
import time

from test_core import Engine, group, server, verify
from test_private_proxy import GatewayTestCase, LOCAL, SERVER, context, issue
from test_private_wireguard import ephemeral_key
from test_udp import associate, frame, udp


SERVICE = b"192.0.2.1:65535"
MAGIC = b"FWUDP\x01"


def packet(data):
    return struct.pack("!H", len(data)) + data


def receive(stream):
    size = int.from_bytes(verify.receive(stream, 2), "big")
    return verify.receive(stream, size) if size else b""


class DatagramPeer(socketserver.BaseRequestHandler):
    def handle(self):
        self.request.settimeout(5)
        try:
            with self.server.tls.wrap_socket(self.request, server_side=True) as stream:
                head = verify.read_header(stream)
                self.server.hits.append((stream.version(), head))
                stream.sendall(b"HTTP/1.1 200 OK\r\n\r\n" + self.server.greeting)
                if self.server.greeting != MAGIC:
                    self.server.leaked = stream.recv(32)
                    return
                if verify.receive(stream, len(MAGIC)) != MAGIC:
                    return
                self.server.targets.append(receive(stream))
                stream.sendall(self.server.ack)
                if self.server.ack != b"\0":
                    self.server.leaked = stream.recv(32)
                    return
                for _ in range(self.server.count):
                    data = receive(stream)
                    self.server.packets.append(data)
                    reply = packet(data)
                    stream.sendall(reply[:1])
                    stream.sendall(reply[1:])
                if getattr(self.server, "wait_for_close", False):
                    self.server.after_switch = stream.recv(1)
        except (ConnectionError, ssl.SSLError):
            pass
        finally:
            self.server.started.set()


class PrivateUdpFixture(GatewayTestCase):
    def engine(self, port, enabled=True, options=None, executable=None, **kwargs):
        endpoint = self.root / ".fastway/identities" / f"{LOCAL}-{port}"
        shutil.copytree(self.pair / "client", endpoint, dirs_exist_ok=True)
        node = {"name": "Private", "type": "fastway-mtls", "server": LOCAL, "port": port,
                **kwargs}
        if enabled:
            node["udp"] = True
        profile = {"proxies": [node], "proxy-groups": [group("Personal", ["Private"])],
                   "rules": ["MATCH,Personal"], "x-fastway-preconnect": False, **(options or {})}
        engine = Engine(self.root, profile, {})
        if executable is not None:
            engine.command[0] = executable
        engine.start(self.ctx)
        ctl, self.relay = associate(engine.proxy)
        self.ctx.enter_context(ctl)
        self.client = self.ctx.enter_context(udp())
        return engine

    @staticmethod
    def reserve_port(reservation, host=LOCAL):
        for attempt in range(8):
            with socket.socket(reservation.family) as probe:
                probe.bind((host, 0))
                port = probe.getsockname()[1]
                try:
                    reservation.bind((host, port))
                    return port
                except OSError as error:
                    if error.errno != errno.EADDRINUSE or attempt == 7:
                        raise

    def gateway(self, *extra, executable=SERVER, port=None, ipv6=False):
        family, host = (socket.AF_INET6, "::1") if ipv6 else (socket.AF_INET, LOCAL)
        quic_only = any(x in extra for x in ("--hysteria2", "--quic-bbr", "--hysteria2-bbr", "--fwp-h3"))
        with socket.socket(family, socket.SOCK_DGRAM) as reservation:
            if port is None:
                port = self.reserve_port(reservation, host)
            elif quic_only:
                reservation.bind((host, port))
            if quic_only:
                # Allocate the test client while the server's UDP port is still reserved.
                client = self.ctx.enter_context(socket.socket(family, socket.SOCK_DGRAM))
                client.connect((host, port))
                client.settimeout(0.05)
        listen = f"[{host}]:{port}" if ipv6 else f"{host}:{port}"
        command = [executable, "--listen", listen,
                   "--credentials-dir", self.pair / "server", *extra]
        process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.gateway_process = process
        self.ctx.callback(process.communicate, timeout=4)
        self.ctx.callback(process.terminate)
        if quic_only:
            with client:
                self.wait_for_quic(process, client)
            return port
        for _ in range(100):
            if process.poll() is not None:
                self.fail(f"gateway exited {process.returncode}: {process.communicate()}")
            try:
                with socket.create_connection((host, port), timeout=5):
                    return port
            except ConnectionRefusedError:
                time.sleep(0.02)
        self.fail("gateway not ready")

    def wait_for_quic(self, process, client):
        # RFC 9000 sections 15 and 17.2.1. Never bind the gateway's port after
        # launch. The subsequent authenticated exchange still checks the route.
        dst, src = (b"\x08" + secrets.token_bytes(8) for _ in range(2))
        request = (b"\xc0\x1a\x2a\x3a\x4a" + dst + src).ljust(1200, b"\0")
        deadline = time.monotonic() + 2
        while time.monotonic() < deadline:
            if process.poll() is not None:
                self.fail(f"gateway exited {process.returncode}: {process.communicate()}")
            try:
                client.send(request)
                reply = client.recv(2048)
            except (ConnectionRefusedError, socket.timeout):
                time.sleep(0.02)
                continue
            self.assertTrue(reply and reply[0] & 0x80)
            self.assertEqual(reply[1:23], bytes(4) + src + dst)
            self.assertEqual(len(reply[23:]) % 4, 0)
            self.assertIn((1,), struct.iter_unpack("!I", reply[23:]))
            return
        self.fail("QUIC gateway not ready")

    def connect(self, port):
        stream = context(self.pair, self.pair).wrap_socket(verify.dial(port), server_hostname=LOCAL)
        stream.sendall(b"CONNECT " + SERVICE + b" HTTP/1.1\r\nHost: " + SERVICE + b"\r\n\r\n")
        return stream


class PrivateUdp(PrivateUdpFixture):
    def peer(self, count=1, greeting=MAGIC, ack=b"\0"):
        mock = self.ctx.enter_context(server(DatagramPeer))
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.minimum_version = ssl.TLSVersion.TLSv1_3
        tls.verify_mode = ssl.CERT_REQUIRED
        tls.load_verify_locations(self.pair / "server/client-ca.crt")
        tls.load_cert_chain(self.pair / "server/server.crt", self.pair / "server/server.key")
        tls.set_alpn_protocols(["http/1.1"])
        mock.tls, mock.greeting, mock.ack = tls, greeting, ack
        mock.count, mock.targets, mock.packets, mock.leaked = count, [], [], None
        return mock

    def test_private_domain_and_datagram_boundaries(self):
        payloads = [b"first", b"", b"11" * 30720, b"last"]
        mock = self.peer(count=len(payloads))
        self.engine(mock.port)
        for payload in payloads:
            request = frame(("media.test", 3478), payload)
            self.client.sendto(request, self.relay)
            self.assertEqual(self.client.recvfrom(65535), (request, self.relay))
        self.assertEqual(mock.packets, payloads)
        self.assertEqual(mock.targets, [b"media.test:3478"])
        self.assertEqual(len(mock.hits), 1)
        version, head = mock.hits[0]
        self.assertEqual(version, "TLSv1.3")
        self.assertIn("CONNECT " + SERVICE.decode() + " ", str(head))

    def test_wrong_service_does_not_learn_target(self):
        mock = self.peer(greeting=b"FWUDP\x02")
        self.engine(mock.port)
        self.client.sendto(frame(("media.test", 443), b"private"), self.relay)
        self.assertTrue(mock.started.wait(3))
        self.assertEqual(mock.leaked, b"")
        self.assertEqual(mock.targets, [])
        self.assertEqual(len(mock.hits), 1)

    def test_switch_to_wireguard_retires_only_private_flows(self):
        mock = self.peer()
        mock.wait_for_close = True
        endpoint = self.ctx.enter_context(udp())
        if endpoint.getsockname()[1] == mock.port:
            endpoint = self.ctx.enter_context(udp())
        directory = self.root / ".fastway/identities" / f"{LOCAL}-{mock.port}"
        directory.mkdir(parents=True)
        for name, value in [
            ("wireguard.key", ephemeral_key(public=False)),
            ("wireguard.json", json.dumps({"address": "10.207.72.2", "public-key": ephemeral_key(public=True)})),
        ]:
            path = directory / name
            path.write_text(value + "\n")
            path.chmod(0o600)
        options = {
            "x-fastway-wireguard-port": endpoint.getsockname()[1],
            "rules": ["IP-CIDR,127.0.0.0/8,DIRECT,no-resolve", "MATCH,Personal"],
        }
        engine = self.engine(mock.port, network="h2", options=options)

        def choose(protocol):
            data = {"mode": "manual", "protocol": protocol}
            status, response = engine.api("/private/transports", "PUT", data)
            self.assertEqual(status, 200)
            self.assertEqual(json.loads(response)["selected"], protocol)
            self.assertTrue(engine.status()["groups"][0]["nodes"][0].get("udp"))

        def direct_exchange(payload):
            request = frame(local.getsockname(), payload)
            self.client.sendto(request, self.relay)
            received, peer = local.recvfrom(4096)
            self.assertEqual(received, payload)
            local.sendto(received, peer)
            self.assertEqual(self.client.recvfrom(4096), (request, self.relay))
            return peer

        local = self.ctx.enter_context(udp())
        original = direct_exchange(b"before")
        choose("http1")
        target = ("media.example.com", 443)
        request = frame(target, b"first")
        self.client.sendto(request, self.relay)
        self.assertEqual(self.client.recvfrom(4096), (request, self.relay))
        self.assertFalse(select.select([endpoint], [], [], 0.05)[0])
        choose("wireguard")
        self.assertTrue(mock.started.wait(2))
        self.assertEqual(mock.after_switch, b"")
        self.assertEqual(direct_exchange(b"during"), original)
        self.client.sendto(frame(("media.test", 443), b"reserved"), self.relay)
        self.assertFalse(select.select([endpoint], [], [], 0.05)[0])
        self.client.sendto(frame(target, b"never replay"), self.relay)
        handshake, peer = endpoint.recvfrom(2048)
        self.assertEqual((peer[0], len(handshake), handshake[:4]), (LOCAL, 148, b"\x01\0\0\0"))
        choose("http1")
        self.assertEqual(direct_exchange(b"after"), original)
        self.assertEqual(mock.packets, [b"first"])
        mock.wait_for_close = False
        request = frame(target, b"second")
        self.client.sendto(request, self.relay)
        self.assertEqual(self.client.recvfrom(4096), (request, self.relay))
        self.assertEqual(mock.targets, [b"media.example.com:443"] * 2)
        self.assertEqual(mock.packets, [b"first", b"second"])

    def test_gateway_denial_does_not_send_payload(self):
        mock = self.peer(ack=b"\x01")
        self.engine(mock.port)
        self.client.sendto(frame(("media.test", 443), b"private"), self.relay)
        self.assertTrue(mock.started.wait(3))
        self.assertEqual(mock.targets, [b"media.test:443"])
        self.assertEqual(mock.leaked, b"")
        self.assertEqual(len(mock.hits), 1)

    def test_client_requires_opt_in_and_tcp_cannot_open_service(self):
        mock = self.peer()
        engine = self.engine(mock.port, enabled=False)
        self.client.sendto(frame(("media.test", 443), b"private"), self.relay)
        conn, head = verify.connect(engine.proxy, SERVICE.decode())
        with conn:
            self.assertNotIn("200", head)
        self.assertFalse(mock.started.wait(0.3))
        self.assertEqual(mock.hits, [])

    def test_device_authentication_is_required_even_for_service_greeting(self):
        port = self.gateway("--udp-ports", "443")
        for pair in (None, issue(self.root / "other")):
            tls = context(self.pair, pair)
            with self.subTest(device=bool(pair)):
                try:
                    client = self.ctx.enter_context(tls.wrap_socket(verify.dial(port), server_hostname=LOCAL))
                    client.sendall(b"CONNECT " + SERVICE + b" HTTP/1.1\r\nHost: " + SERVICE + b"\r\n\r\n")
                    self.assertEqual(client.recv(128), b"")
                except (ssl.SSLError, ConnectionError):
                    pass

    def test_gateway_rejects_incomplete_or_invalid_negotiation(self):
        port = self.gateway("--udp-ports", "443")
        for payload in (b"FWUDP\x02", MAGIC + b"\x00\x00", MAGIC + b"\x01\x04", MAGIC + packet(b"\xff")):
            with self.subTest(size=len(payload)), self.connect(port) as stream:
                self.assertIn("200", verify.read_header(stream))
                self.assertEqual(verify.receive(stream, len(MAGIC)), MAGIC)
                stream.sendall(payload)
                self.assertEqual(stream.recv(1), b"")

    def test_ipv6_datagram_uses_brackets_over_an_ipv4_gateway(self):
        mock = self.peer()
        self.engine(mock.port)
        packet = frame(("2606:4700:4700::1111", 443), b"payload")
        self.client.sendto(packet, self.relay)
        self.assertEqual(self.client.recvfrom(4096), (packet, self.relay))
        self.assertEqual(mock.targets, [b"[2606:4700:4700::1111]:443"])
        self.assertEqual(mock.packets, [b"payload"])

    def test_private_client_blocks_local_and_reserved_before_dial(self):
        mock = self.peer()
        self.engine(mock.port)
        for dest in [(LOCAL, 443), ("10.0.0.1", 3478), ("printer.local", 443),
                     ("fd00::2", 443), ("example.test", 53)]:
            self.client.sendto(frame(dest, b"local"), self.relay)
        self.assertFalse(mock.started.wait(0.3))
        self.assertEqual(mock.hits, [])

    def test_udp_opt_in_matches_unit_and_profile(self):
        for flags in ([], ["--udp-ports", "443,3478-3481"]):
            unit = subprocess.check_output([SERVER, "unit", *flags], timeout=5)
            profile = subprocess.check_output([SERVER, "profile", LOCAL, *flags], text=True, timeout=5)
            if not flags:
                self.assertEqual(unit, Path("deploy/fastway-server.service").read_bytes())
                self.assertNotIn("udp:", profile)
            else:
                self.assertIn(b" --udp-ports 443,3478-3481 --listen ", unit)
                self.assertIn("udp: true", profile)

    def test_bad_port_lists_never_start_or_change_the_unit(self):
        base = [SERVER, "--listen", f"{LOCAL}:12345", "--credentials-dir", self.pair / "server"]
        for ports in ["", "*", "1-65535", "53", "01024", "443\n", "443 --help",
                      "443,", "65536", "443-80", "1024-5120", ",".join(["443"] * 65)]:
            with self.subTest(ports=ports):
                preview = subprocess.run([SERVER, "unit", "--udp-ports", ports, "--json"],
                                         timeout=3, capture_output=True)
                self.assertEqual(preview.returncode, 2)
                self.assertFalse(json.loads(preview.stdout)["ok"])
                result = subprocess.run([*base, "--udp-ports", ports], timeout=3, capture_output=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(b"--udp-ports", result.stderr)
        result = subprocess.run([*base, "--udp-ports", "443", "--udp-ports", "443"],
                                timeout=3, capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b"--udp-ports", result.stderr)

    def test_gateway_rejects_disabled_service(self):
        port = self.gateway()
        with self.connect(port) as stream:
            self.assertNotIn("200", str(verify.read_header(stream)))

    def test_gateway_rejects_local_and_disallowed_endpoints(self):
        port = self.gateway("--udp-ports", "443,3478-3481")
        for target in [b"127.0.0.1:443", b"10.1.0.1:3479", b"169.254.1.2:3478",
                       b"example.test:53", b"localhost:443", b"media.local:3478",
                       b"example.test:3482", b"192.0.2.1:443", b"[::1]:443"]:
            with self.subTest(target=target), self.connect(port) as stream:
                self.assertIn("200", str(verify.read_header(stream)))
                self.assertEqual(verify.receive(stream, len(MAGIC)), MAGIC)
                stream.sendall(MAGIC + packet(target))
                self.assertEqual(verify.receive(stream, 1), b"\1")
