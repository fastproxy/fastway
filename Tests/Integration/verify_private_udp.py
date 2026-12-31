"""Positive tests for release gateway binaries in a disposable Linux guest.

The guest must have only lo. Route a synthetic public IPv4 /32 locally to lo
without assigning it to an interface. Put that address in the guest's hosts
file under both private-gateway.test and private-gateway.test. with a final dot.
Map closed-gateway.test to 127.0.0.1, and mixed-gateway.test to both addresses.
Include each alias with and without the final dot and enable multi on in the
guest's /etc/host.conf for glibc. The test user needs to be able to bind
TCP and UDP 443 on the guest's synthetic address.
The gateway's normal post-DNS checks run without any test hooks. Never run as
part of the ordinary host test suite.
"""
import datetime
import json
import os
from pathlib import Path
import signal
import socket
import ssl
import subprocess
import time
import unittest

from test_core import group, verify
from test_private_proxy import LOCAL, OPENSSL, context
from test_private_transports import API
from test_private_udp import PrivateUdpFixture, SERVICE
from test_private_unified import children, loopback_sockets, sockets
from test_udp import associate, frame, udp


def isolated_address():
    if not Path("/sys/class/net").is_dir() or [p.name for p in Path("/sys/class/net").iterdir()] != ["lo"]:
        raise RuntimeError("requires an isolated loopback-only Linux guest")
    addresses = [line.split()[0] for line in Path("/etc/hosts").read_text().splitlines()
                 if "private-gateway.test." in line.split()[1:]]
    if len(addresses) != 1:
        raise RuntimeError("requires one local synthetic IPv4")
    ip = str(socket.inet_ntoa(socket.inet_aton(addresses[0])))
    route = subprocess.check_output(["ip", "route", "get", ip], text=True).split()
    if route[:2] != ["local", ip] or route[route.index("dev") + 1] != "lo":
        raise RuntimeError("synthetic target is not local")
    return ip


def short_certificate(pair, role):
    peer = "server" if role == "client" else "client"

    def openssl(*args):
        subprocess.run([OPENSSL, *args], cwd=pair, timeout=5, check=True, capture_output=True)

    openssl("req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-noenc",
            "-keyout", "ca.key", "-subj", "/CN=Temporary", "-out", peer + "/" + role + "-ca.crt",
            "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "keyUsage=critical,keyCertSign")
    openssl("req", "-new", "-key", f"{role}/{role}.key", "-subj", "/CN=Temporary-leaf", "-out", "req")
    (pair / "serial").write_text("04\n")
    (pair / "index").touch()
    san = f"subjectAltName=IP:{LOCAL}\n" if role == "server" else ""
    (pair / "test.cnf").write_text(f"""[ ca ]
default_ca=issuer
[ issuer ]
database=index
serial=serial
new_certs_dir=.
private_key=ca.key
certificate={peer}/{role}-ca.crt
default_md=sha256
policy=local
x509_extensions=leaf
[local]
commonName=supplied
[leaf]
basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature
extendedKeyUsage={role}Auth
{san}""")
    end = int(time.time()) + 6
    expiry = datetime.datetime.fromtimestamp(end, datetime.timezone.utc).strftime("%Y%m%d%H%M%SZ")
    openssl("ca", "-config", "test.cnf", "-batch", "-notext", "-enddate", expiry,
            "-in", "req", "-out", f"{role}/{role}.crt")
    return end


class GatewayFlows(PrivateUdpFixture):
    def setUp(self):
        super().setUp()
        self.address = isolated_address()

    def origin(self):
        sock = self.ctx.enter_context(socket.socket(type=socket.SOCK_DGRAM))
        sock.bind((self.address, 0))
        sock.settimeout(7)
        return sock

    def start(self, *flags, port=None):
        origin = self.origin()
        gateway = self.gateway(*flags, "--udp-ports", str(origin.getsockname()[1]), port=port)
        return gateway, origin

    def exchange(self, origin, label, *, domain=False):
        host = "private-gateway.test" if domain else self.address
        target = (host, origin.getsockname()[1])
        source = None
        expected = 0
        for data in [label.encode(), b"", bytes(range(256)) * 240, b"last"]:
            expected += len(data)
            self.client.sendto(frame(target, data), self.relay)
            received, peer = origin.recvfrom(65535)
            self.assertEqual(received, data)
            if source is not None:
                self.assertEqual(peer, source)
            source = peer
            for reply in (b"separate", data[::-1]):
                origin.sendto(reply, peer)
                self.assertEqual(self.client.recvfrom(65535), (frame(target, reply), self.relay))
        entry, = self.connections()
        self.assertEqual(entry["chains"], ["Private", "Personal"])
        self.assertEqual(entry["metadata"]["network"], "udp")
        self.assertEqual(entry["upload"], expected)
        self.assertEqual(entry["download"], expected + 4 * len(b"separate"))
        return source

    def connections(self):
        code, data = self.engine_instance.api("/connections")
        self.assertEqual(code, 200)
        return json.loads(data)["connections"]

    def choose(self, protocol):
        engine = self.engine_instance
        code, result = engine.api(API, "PUT", {"mode": "manual", "protocol": protocol})
        self.assertEqual(code, 200)
        self.assertEqual(json.loads(result)["selected"], protocol)
        for _ in range(100):
            if not self.connections():
                return
            time.sleep(0.01)
        self.fail("UDP association survived a transport change")

    def test_all_stream_transports_use_the_selected_gateway(self):
        port, primary = self.start()
        _, hy2 = self.start("--hysteria2", port=port)
        other, auxiliary = self.start("--multi")
        self.engine_instance = self.engine(port, network="h2", options={"x-fastway-multi-port": other})
        rows = json.loads(self.engine_instance.api(API)[1])["rows"]
        names = [row["id"] for row in rows]
        self.assertEqual(len(set(names)), 21)
        for protocol in names:
            with self.subTest(protocol=protocol):
                self.choose(protocol)
                origin = {"h2": primary, "http1": primary, "hysteria2": hy2}.get(protocol, auxiliary)
                self.exchange(origin, protocol, domain=protocol != "socks4")
                snapshot = json.loads(self.engine_instance.api(API)[1])
                self.assertEqual(snapshot["negotiated"], protocol)
                row, = [r for r in snapshot["rows"] if r["id"] == protocol]
                self.assertEqual((row["attempts"], row["successes"]), (1, 1))
                print("UDP round trip", protocol, flush=True)

    def test_tcp_and_udp_to_the_same_endpoint_remain_separate(self):
        port = self.gateway("--udp-ports", "443")
        self.gateway("--hysteria2", "--udp-ports", "443", port=port)
        other = self.gateway("--multi", "--udp-ports", "443")
        self.check_shared_destination(port, other)

    def unified(self, *flags):
        with socket.socket(type=socket.SOCK_DGRAM) as a, socket.socket(type=socket.SOCK_DGRAM) as b:
            primary, multi = self.reserve_port(a), self.reserve_port(b)
        self.gateway("--unified", "--workers", "2", "--multi-port", str(multi), *flags, port=primary)
        return primary, multi

    def test_unified_tcp_and_udp_on_all_transports(self):
        self.check_shared_destination(*self.unified("--udp-ports", "443"))

    def test_named_private_paths_keep_concurrent_streams_and_datagrams_separate(self):
        networks = ("h2", "tcp", "h3", "tuic", "tuic4", "hysteria", "anytls", "vless", "trojan", "ss",
                    "naive", "trusttunnel", "socks5", "socks4a", "socks4", "vmess", "ssr", "snell", "mieru", "ssh")
        origins = {name: self.origin() for name in networks}
        ports = {name: str(sock.getsockname()[1]) for name, sock in origins.items()}
        primary, multi = self.unified("--udp-ports", ",".join(ports.values()))
        nodes = []
        for name in networks:
            node = {"name": name, "type": "fastway-mtls", "network": name,
                    "server": LOCAL, "port": primary, "udp": True}
            if name not in ("h2", "tcp"):
                node["x-fastway-transport-port"] = multi
            nodes.append(node)
        rules = [f"DST-PORT,{port},{name}" for name, port in ports.items()]
        engine = self.engine_instance = self.engine(primary, options={
            "proxies": nodes, "proxy-groups": [group("Personal", list(networks))],
            "rules": [*rules, "MATCH,Personal"],
        })
        self.assertEqual(engine.api(API)[0], 404)
        listener = self.ctx.enter_context(socket.socket())
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        listener.bind((self.address, 443))
        listener.listen()
        listener.settimeout(5)
        streams = {}
        for name in networks:
            with self.subTest(protocol=name, phase="connect"):
                self.assertEqual(engine.api("/groups/Personal/selection", "PUT", {"name": name})[0], 204)
                stream = self.ctx.enter_context(verify.socks(engine.proxy, self.address, 443))
                peer = self.ctx.enter_context(listener.accept()[0])
                peer.settimeout(5)
                streams[name] = stream, peer
        self.assertEqual(len(streams), len(networks))
        for name, (stream, peer) in streams.items():
            with self.subTest(protocol=name, phase="transfer"):
                payload = name.encode() + os.urandom(1024)
                origin = origins[name]
                target = origin.getsockname()
                stream.sendall(payload)
                self.client.sendto(frame(target, payload), self.relay)
                data, source = origin.recvfrom(4096)
                self.assertEqual(data, payload)
                self.assertEqual(verify.receive(peer, len(payload)), payload)
                origin.sendto(data[::-1], source)
                peer.sendall(payload[::-1])
                self.assertEqual(self.client.recvfrom(4096), (frame(target, payload[::-1]), self.relay))
                self.assertEqual(verify.receive(stream, len(payload)), payload[::-1])
        self.assertCountEqual(
            [(c["metadata"]["network"], c["chains"][0]) for c in self.connections()],
            [(kind, name) for kind in ("tcp", "udp") for name in networks],
        )

    def check_shared_destination(self, port, other):
        target = (self.address, 443)
        listener = self.ctx.enter_context(socket.socket())
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        listener.bind(target)
        listener.listen()
        listener.settimeout(5)
        origin = self.ctx.enter_context(socket.socket(type=socket.SOCK_DGRAM))
        origin.bind(target)
        origin.settimeout(5)
        engine = self.engine_instance = self.engine(
            port, network="h2", options={"x-fastway-multi-port": other})
        names = [row["id"] for row in json.loads(engine.api(API)[1])["rows"]]
        self.assertEqual(len(set(names)), 21)
        for name in names:
            with self.subTest(protocol=name):
                self.choose(name)
                with verify.socks(engine.proxy, *target) as stream, listener.accept()[0] as peer:
                    stream.settimeout(5)
                    peer.settimeout(5)
                    # 65,507 bytes includes the ten-byte SOCKS5 IPv4 header.
                    for size in (1200, 65507 - len(frame(target, b"")), 0, 32):
                        chunk, packet = os.urandom(32769), os.urandom(size)
                        stream.sendall(chunk)
                        self.client.sendto(frame(target, packet), self.relay)
                        data, source = origin.recvfrom(65535)
                        self.assertEqual(data, packet)
                        self.assertEqual(verify.receive(peer, len(chunk)), chunk)
                        origin.sendto(data[::-1], source)
                        peer.sendall(chunk[::-1])
                        self.assertEqual(verify.receive(stream, len(chunk)), chunk[::-1])
                        self.assertEqual(self.client.recvfrom(65535), (frame(target, packet[::-1]), self.relay))
                    flows = self.connections()
                    self.assertCountEqual([f["metadata"]["network"] for f in flows], ["tcp", "udp"])
                    self.assertTrue(all(f["chains"] == ["Private", "Personal"] for f in flows))
                    snapshot = json.loads(engine.api(API)[1])
                    self.assertEqual(snapshot["negotiated"], name)
                    row, = [r for r in snapshot["rows"] if r["id"] == name]
                    self.assertEqual((row["successes"], row["reused"]), (2, 0))
                    if row["multiplexed"]:
                        self.check_reuse(engine, name, listener, origin, target)
                    print("Shared destination", name, flush=True)

    def test_quic_stream_survives_replacement_of_its_sibling_worker(self):
        primary, multi = self.unified()
        engine = self.engine_instance = self.engine(
            primary, network="h2", options={"x-fastway-multi-port": multi})
        listener = self.ctx.enter_context(socket.socket())
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        listener.bind((self.address, 443))
        listener.listen()
        listener.settimeout(5)
        for name, port in (("hysteria2", primary), ("tuic", multi)):
            self.choose(name)
            with self.subTest(name=name), verify.socks(engine.proxy, *listener.getsockname()) as stream, \
                    listener.accept()[0] as peer:
                stream.settimeout(5)
                peer.settimeout(5)
                stream.sendall(b"before")
                self.assertEqual(verify.receive(peer, 6), b"before")
                self.assertEqual(json.loads(engine.api(API)[1])["negotiated"], name)
                self.replace_other_worker(port, peer.getpeername()[1])
                stream.sendall(b"after")
                self.assertEqual(verify.receive(peer, 5), b"after")
                peer.sendall(b"reply")
                self.assertEqual(verify.receive(stream, 5), b"reply")

    def replace_other_worker(self, port, source):
        parent = self.gateway_process.pid
        original = children(parent)
        udp = {fd for fd, local, _ in loopback_sockets("udp", "07") if local == port}
        self.assertEqual(len(udp), 2)
        workers = {pid: sockets(pid) for pid in original}
        group = {pid for pid, fds in workers.items() if udp & fds}
        self.assertEqual(len(group), 2)
        active, = (f"socket:[{row[9]}]" for line in Path("/proc/net/tcp").read_text().splitlines()[1:]
                   if (row := line.split())[3] == "01" and int(row[1].split(":")[1], 16) == source
                   and int(row[2].split(":")[1], 16) == 443)
        owner, = (pid for pid in group if active in workers[pid])
        victim, = group - {owner}
        os.kill(victim, signal.SIGKILL)
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            current = children(parent)
            if original - current == {victim} and len(current) == len(original):
                replacement, = current - original
                if sockets(replacement) & udp == workers[victim] & udp:
                    return
            time.sleep(0.02)
        self.fail("replacement worker did not inherit its original UDP socket")

    def check_reuse(self, engine, name, listener, origin, target):
        # A new flow may reuse its own carrier, never the other network's.
        with verify.socks(engine.proxy, *target) as client, listener.accept()[0] as peer:
            peer.settimeout(5)
            marker = os.urandom(32)
            client.sendall(marker)
            self.assertEqual(verify.receive(peer, len(marker)), marker)
            control, relay = associate(engine.proxy)
            with control, udp() as extra:
                extra.sendto(frame(target, marker), relay)
                packet, source = origin.recvfrom(65535)
                self.assertEqual(packet, marker)
                origin.sendto(packet, source)
                self.assertEqual(extra.recvfrom(65535), (frame(target, marker), relay))
                row, = [r for r in json.loads(engine.api(API)[1])["rows"] if r["id"] == name]
                self.assertEqual((row["successes"], row["reused"]), (4, 2))
                print("Separate session reuse", name, flush=True)

    def test_concurrent_destinations_stay_separate_and_revoke_together(self):
        origins = [self.origin() for _ in range(8)]
        ports = ",".join(str(sock.getsockname()[1]) for sock in origins)
        port = self.gateway("--udp-ports", ports)
        self.gateway("--hysteria2", "--udp-ports", ports, port=port)
        self.engine_instance = self.engine(port, network="h2")
        for protocol in ("h2", "hysteria2"):
            self.choose(protocol)
            peers = []
            for i, origin in enumerate(origins):
                self.client.sendto(frame(origin.getsockname(), bytes([i])), self.relay)
            for i, origin in enumerate(origins):
                data, peer = origin.recvfrom(256)
                self.assertEqual(data, bytes([i]))
                peers.append(peer)
            self.assertEqual(len(set(peers)), len(peers))
            self.assertEqual(len(self.connections()), len(origins))
            for i in reversed(range(len(origins))):
                origins[(i + 1) % len(origins)].sendto(b"foreign", peers[i])
                origins[i].sendto(bytes([i]), peers[i])
                expected = frame(origins[i].getsockname(), bytes([i]))
                self.assertEqual(self.client.recvfrom(256), (expected, self.relay))
            self.client.settimeout(0.15)
            with self.assertRaises(socket.timeout):
                self.client.recv(256)
            self.client.settimeout(3)
        self.choose("http1")

    def test_dns_answer_containing_loopback_blocks_the_entire_flow(self):
        port, public = self.start()
        other = self.ctx.enter_context(socket.socket(type=socket.SOCK_DGRAM))
        number = public.getsockname()[1]
        other.bind((LOCAL, number))
        self.engine_instance = self.engine(port, network="h2")
        for name, expected in [("closed-gateway.test", {LOCAL}),
                               ("mixed-gateway.test", {LOCAL, self.address})]:
            with self.subTest(name=name):
                result = socket.getaddrinfo(name + ".", number, socket.AF_INET, socket.SOCK_DGRAM)
                self.assertEqual({row[-1][0] for row in result}, expected)
                self.client.sendto(frame((name, number), b"refuse"), self.relay)
                for origin in (public, other):
                    origin.settimeout(0.2)
                    with self.assertRaises(socket.timeout):
                        origin.recv(256)
                self.assertEqual(self.connections(), [])
        row, = [row for row in json.loads(self.engine_instance.api(API)[1])["rows"] if row["id"] == "h2"]
        self.assertEqual((row["attempts"], row["successes"]), (2, 0))

    def test_standalone_private_hysteria2_without_tcp(self):
        port, listener = self.start("--hysteria2")
        self.engine_instance = self.engine(port, network="hysteria2")
        self.exchange(listener, "hy2")

    def test_bbr_listener_override_and_revocation(self):
        port, primary = self.start()
        hp, hy2 = self.start("--hysteria2-bbr")
        qp, quic = self.start("--quic-bbr")
        self.engine_instance = self.engine(port, network="h2", options={
            "x-fastway-quic-port": qp, "x-fastway-hy2-port": hp,
        })
        old = self.exchange(primary, "default")
        for protocol in ["hysteria2", "tuic", "h3", "tuic4", "hysteria"]:
            self.choose(protocol)
            self.exchange(hy2 if protocol == "hysteria2" else quic, protocol)
        primary.sendto(b"stale", old)
        self.client.settimeout(0.15)
        with self.assertRaises(socket.timeout):
            self.client.recv(256)

    def check_expiry(self, role, *, unified=False):
        destination = (self.address, 443)
        listener = self.ctx.enter_context(socket.socket())
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        listener.bind(destination)
        listener.listen()
        listener.settimeout(5)
        end = short_certificate(self.pair, role)
        if unified:
            origin, hy2 = self.origin(), self.origin()
            ports = ",".join(str(s.getsockname()[1]) for s in (origin, hy2))
            port, _ = self.unified("--udp-ports", ports)
        else:
            port, origin = self.start()
            _, hy2 = self.start("--hysteria2", port=port)
        self.engine_instance = self.engine(port, network="h2")
        primary_peer = self.exchange(origin, role)
        h2_client, h2_relay, h2 = self.client, self.relay, self.engine_instance
        self.root = self.root / "independent"
        self.root.mkdir()
        self.engine_instance = self.engine(port, network="hysteria2")
        quic_peer = self.exchange(hy2, role)
        active = []
        for core in (h2, self.engine_instance):
            client = self.ctx.enter_context(verify.socks(core.proxy, *destination))
            server = self.ctx.enter_context(listener.accept()[0])
            server.settimeout(2)
            client.settimeout(2)
            client.sendall(b"before")
            self.assertEqual(verify.receive(server, 6), b"before")
            server.sendall(b"valid")
            self.assertEqual(verify.receive(client, 5), b"valid")
            active.append((core, client, server))
        self.assertLess(time.time(), end)
        time.sleep(max(0, end + 1.2 - time.time()))
        for core, client, server in active:
            for stream in (client, server):
                try:
                    self.assertEqual(stream.recv(1), b"")
                except ConnectionResetError:
                    pass
            with verify.dial(core.proxy) as attempt:
                attempt.sendall(b"\x05\x01\x00")
                self.assertEqual(verify.receive(attempt, 2), b"\x05\x00")
                attempt.sendall(b"\x05\x01\x00" + frame(destination, b"")[3:])
                result = verify.receive(attempt, 10)
                self.assertEqual(result[0], 5)
                self.assertNotEqual(result[1], 0)
        listener.settimeout(0.25)
        with self.assertRaises(socket.timeout):
            listener.accept()
        for sock, client, relay, core, peer in [
                (origin, h2_client, h2_relay, h2, primary_peer),
                (hy2, self.client, self.relay, self.engine_instance, quic_peer)]:
            with self.subTest(transport=core.proxy):
                sock.sendto(b"late", peer)
                client.settimeout(0.25)
                with self.assertRaises(socket.timeout):
                    client.recv(256)
                self.assertEqual(json.loads(core.api("/connections")[1])["connections"], [])
                client.sendto(frame(sock.getsockname(), b"no-new-flow"), relay)
                sock.settimeout(0.4)
                with self.assertRaises(socket.timeout):
                    sock.recv(256)
        with socket.create_connection((LOCAL, port), 2) as raw:
            try:
                with context(self.pair, self.pair).wrap_socket(raw, server_hostname=LOCAL) as stream:
                    stream.sendall(b"CONNECT " + SERVICE + b" HTTP/1.1\r\nHost: " + SERVICE + b"\r\n\r\n")
                    self.assertEqual(stream.recv(1), b"")
            except (ssl.SSLError, ConnectionError):
                pass

    def test_expired_device_stops_existing_and_new_udp(self):
        self.check_expiry("client")

    def test_expired_gateway_stops_existing_and_new_udp(self):
        self.check_expiry("server")

    def test_unified_expired_device_stops_active_and_new_flows(self):
        self.check_expiry("client", unified=True)

    def test_unified_expired_gateway_stops_active_and_new_flows(self):
        self.check_expiry("server", unified=True)

    def test_disallowed_port_and_unavailable_transport_never_go_direct(self):
        port, primary = self.start()
        other = self.origin()
        with socket.socket() as disabled:
            disabled.bind(("127.0.0.1", 0))
            self.engine_instance = self.engine(port, network="h2", options={
                "x-fastway-multi-port": disabled.getsockname()[1],
            })
            for protocol, origin in [("http1", other), ("vless", primary)]:
                self.choose(protocol)
                self.client.sendto(frame(origin.getsockname(), b"deny"), self.relay)
                origin.settimeout(0.35)
                with self.assertRaises(socket.timeout):
                    origin.recv(256)
                self.assertEqual(self.connections(), [])


if __name__ == "__main__":
    unittest.main(verbosity=2)
