"""Compare warm loopback SOCKS5 forwarding. The before build only needs TCP.

Run from the repository root. Each client uses the same synthetic SOCKS5 node,
which serves a virtual destination itself and never dials or resolves anything.
Round zero warms each path and is excluded from the summary. Setup includes
a nine-byte echo. Bulk timers start on an established tunnel and run through
the final acknowledgment. UDP times one 1200-byte echo at a time. Summary
statistics use each round's median. The CPU field covers both Python peers.
"""
import argparse
import contextlib
import errno
import hashlib
import json
from pathlib import Path
import select
import socket
import socketserver
import statistics
import struct
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from test_core import Engine, server


LOCAL = "127.0.0.1"
MIB = 1 << 20
BLOCK = (bytes(range(256)) * (MIB // 256))[4:]
ASSOCIATE = bytes(6)
TIMEOUT = 8


def require(condition, message):
    if not condition:
        raise ValueError(message)


def address(port):
    return socket.inet_aton(LOCAL) + struct.pack("!H", port)


@contextlib.contextmanager
def mixed_port():
    # The mock destination and the reference listener each use both protocols.
    for _ in range(12):
        with socket.socket() as tcp, socket.socket(type=socket.SOCK_DGRAM) as udp:
            tcp.bind((LOCAL, 0))
            try:
                udp.bind(tcp.getsockname())
            except OSError as error:
                if error.errno == errno.EADDRINUSE:
                    continue
                raise
            yield tcp.getsockname()[1]
            return
    raise RuntimeError("could not reserve a loopback TCP/UDP port")


def read(stream, size):
    data = stream.read(size)
    require(len(data) == size, f"short read, expected {size}, got {len(data)}")
    return data


def transfer(sock, stream, sending, mib):
    for index in range(mib):
        marker = struct.pack("!I", index)
        if sending:
            sock.sendall(marker)
            sock.sendall(BLOCK)
        else:
            require(read(stream, 4) == marker and read(stream, len(BLOCK)) == BLOCK,
                    f"incorrect data in block {index}")


class Node(socketserver.StreamRequestHandler):
    """Record validated requests before acknowledging them to the client."""
    timeout = TIMEOUT

    def handle(self):
        try:
            version, count = read(self.rfile, 2)
            require(version == 5 and 0 in read(self.rfile, count), "invalid greeting")
            self.request.sendall(b"\x05\0")
            version, command, reserved, kind = read(self.rfile, 4)
            require((version, reserved, kind) == (5, 0, 1), "expected IPv4 request")
            target = read(self.rfile, 6)
            if command == 3:
                self.echo_udp()
                return
            require(command == 1 and target == self.server.target, "wrong CONNECT destination")
            self.request.sendall(b"\x05\0\0\x01" + address(self.server.port))
            request = read(self.rfile, 9)
            if request == b"warmup...":
                self.request.sendall(request)
                request = read(self.rfile, 9)
            op, sequence = struct.unpack("!cQ", request)
            require(op in (b"P", b"D", b"U"), "invalid operation")
            size = 0 if op == b"P" else self.server.mib
            transfer(self.request, self.rfile, op == b"D", size)
            self.server.hits.append((op, sequence, size * MIB or len(request)))
            self.request.sendall(request)
        except (ValueError, OSError) as error:
            self.server.errors.append(str(error))

    def echo_udp(self):
        with socket.socket(type=socket.SOCK_DGRAM) as relay:
            relay.bind((LOCAL, 0))
            self.request.sendall(b"\x05\0\0\x01" + address(relay.getsockname()[1]))
            header = b"\0\0\0\x01" + self.server.target
            while not self.server.finish.is_set():
                ready, _, _ = select.select([self.request, relay], [], [], 0.25)
                if self.request in ready:
                    return
                if relay not in ready:
                    continue
                packet, peer = relay.recvfrom(65535)
                require(packet.startswith(header), "wrong UDP destination")
                data = packet[len(header):]
                require(len(data) == 1200 and data[8:] == BLOCK[:1192], "wrong UDP payload")
                sequence, = struct.unpack("!Q", data[:8])
                self.server.hits.append((b"E", sequence, len(data)))
                relay.sendto(packet, peer)


def handshake(sock, stream, command, target):
    sock.sendall(b"\x05\x01\0")
    require(read(stream, 2) == b"\x05\0", "SOCKS greeting rejected")
    sock.sendall(bytes([5, command, 0, 1]) + target)
    reply = read(stream, 4)
    require(reply == b"\x05\0\0\x01", f"SOCKS command {command} failed with {reply.hex()}")
    return read(stream, 6)


def tcp(port, mock, op, sequence):
    request = struct.pack("!cQ", op, sequence)
    start = time.perf_counter()
    with socket.create_connection((LOCAL, port), TIMEOUT) as sock, sock.makefile("rb") as stream:
        handshake(sock, stream, 1, mock.target)
        if op != b"P":
            sock.sendall(b"warmup...")
            require(read(stream, 9) == b"warmup...", "bulk setup failed")
            start = time.perf_counter()
        sock.sendall(request)
        size = 0 if op == b"P" else mock.mib
        transfer(sock, stream, op == b"U", size)
        require(read(stream, len(request)) == request, "wrong TCP acknowledgment")
        return time.perf_counter() - start


def udp_client(ctx, port):
    sock = ctx.enter_context(socket.create_connection((LOCAL, port), TIMEOUT))
    stream = ctx.enter_context(sock.makefile("rb"))
    bound = handshake(sock, stream, 3, ASSOCIATE)
    require(socket.inet_ntoa(bound[:4]) in (LOCAL, "0.0.0.0"), "nonlocal UDP relay")
    relay = ctx.enter_context(socket.socket(type=socket.SOCK_DGRAM))
    relay.settimeout(TIMEOUT)
    relay.connect((LOCAL, int.from_bytes(bound[4:], "big")))
    return relay


def echo(relay, target, sequence):
    packet = b"\0\0\0\x01" + target + struct.pack("!Q", sequence) + BLOCK[:1192]
    start = time.perf_counter()
    relay.send(packet)
    require(relay.recv(65535) == packet, "wrong UDP response")
    return time.perf_counter() - start


def start(ctx, binary, name, mock):
    folder = Path(ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp")))
    profile = {
        "proxies": [{"name": "mock", "type": "socks5", "server": LOCAL,
                     "port": mock.port, "udp": True}],
        "proxy-groups": [{"name": "fixed", "type": "select", "proxies": ["mock"]}],
        "rules": ["MATCH,fixed"],
    }
    if name != "mihomo":
        engine = Engine(folder, profile, {})
        engine.command[0] = str(binary)
        engine.start(ctx)
        return engine.proxy

    with mixed_port() as port:
        profile.update({"mixed-port": port, "allow-lan": False, "log-level": "silent",
                        "mode": "rule", "dns": {"enable": False}, "geo-auto-update": False})
        (folder / "config.yaml").write_text(json.dumps(profile))
    process = ctx.enter_context(subprocess.Popen(
        [binary, "-d", folder], stdout=subprocess.DEVNULL, cwd=folder))
    ctx.callback(process.kill)
    deadline = time.monotonic() + TIMEOUT
    while process.poll() is None and time.monotonic() < deadline:
        try:
            with socket.create_connection((LOCAL, port), 0.2):
                return port
        except OSError:
            time.sleep(0.02)
    raise RuntimeError("Mihomo listener did not start")


def emit(**fields):
    print(json.dumps(fields), flush=True)


def compare(args):
    samples = {}
    with contextlib.ExitStack() as ctx:
        mock = ctx.enter_context(server(Node))
        mock.errors = []
        mock.mib = args.mib
        mock.target = address(ctx.enter_context(mixed_port()))
        ports = {}
        relays = {}
        for name in ("before", "after", "mihomo"):
            binary = getattr(args, name).resolve(strict=True)
            version = subprocess.check_output(
                [binary, "-v" if name == "mihomo" else "--version"], text=True, timeout=TIMEOUT)
            emit(side=name, version=version.splitlines()[0],
                 sha256=hashlib.sha256(binary.read_bytes()).hexdigest())
            ports[name] = start(ctx, binary, name, mock)
            if (args.baseline_udp or name != "before") and not args.tcp_only:
                try:
                    relays[name] = udp_client(ctx, ports[name])
                except (OSError, ValueError) as error:
                    emit(side=name, metric="udp_associate", successes=0, errors=1, reason=str(error))
                    raise SystemExit(1) from error

        sequence = 0
        for round_id in range(args.rounds + 1):
            for op, metric, count in [(b"P", "setup_echo_ms", args.setups),
                                      (b"D", "download_gbps", 1), (b"U", "upload_gbps", 1),
                                      (b"E", "udp_echo_ms", args.packets)]:
                sides = list(relays if op == b"E" else ports)
                if not sides:
                    continue
                offset = round_id % len(sides)
                for name in sides[offset:] + sides[:offset]:
                    values = []
                    size = {b"P": 9, b"E": 1200}.get(op, args.mib * MIB)
                    cpu = time.process_time()
                    wall = time.perf_counter()
                    try:
                        for _ in range(count):
                            sequence += 1
                            if op == b"E":
                                elapsed = echo(relays[name], mock.target, sequence)
                            else:
                                elapsed = tcp(ports[name], mock, op, sequence)
                            require(mock.hits == [(op, sequence, size)], "unexpected mock traffic")
                            require(not mock.errors, "mock rejected request")
                            mock.hits.clear()
                            values.append(size * 8 / elapsed / 1e9 if op in (b"D", b"U")
                                          else elapsed * 1000)
                    except (OSError, ValueError) as error:
                        emit(round=round_id, side=name, metric=metric, successes=len(values),
                             errors=1, reason=str(error), mock_errors=mock.errors)
                        raise SystemExit(1) from error
                    ratio = (time.process_time() - cpu) / (time.perf_counter() - wall)
                    value = statistics.median(values)
                    emit(round=round_id, side=name, metric=metric, median=value,
                         successes=count, errors=0, mock_payload_bytes=count * size,
                         driver_cpu_cores=ratio)
                    if round_id:
                        samples.setdefault((name, metric, count), []).append(value)

    for (name, metric, count), values in samples.items():
        emit(summary=True, side=name, metric=metric, rounds=len(values), median=statistics.median(values),
             minimum=min(values), maximum=max(values), successes=len(values) * count, errors=0)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for side in ("before", "after", "mihomo"):
        parser.add_argument(side, type=Path)
    parser.add_argument("--tcp-only", action="store_true")
    parser.add_argument("--baseline-udp", action="store_true",
                        help="include a baseline that already supports SOCKS UDP ASSOCIATE")
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--mib", type=int, default=128)
    parser.add_argument("--setups", type=int, default=30)
    parser.add_argument("--packets", type=int, default=100)
    options = parser.parse_args()
    if min(options.rounds, options.mib, options.setups, options.packets) < 1:
        parser.error("all counts must be positive")
    compare(options)
