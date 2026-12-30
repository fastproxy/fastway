"""Compare two private Fastway clients using synthetic loopback TLS peers."""

import argparse
from collections import deque
from concurrent.futures import ThreadPoolExecutor
import contextlib
import json
import os
from pathlib import Path
import select
import shutil
import socket
import socketserver
import ssl
import tempfile
import threading
import time
from unittest.mock import patch

from test_core import Engine, group, server, verify
from test_private_proxy import LOCAL, Peer, issue
from test_private_h2 import MultiplexPeer, h2


class DelayedLoopback(socketserver.BaseRequestHandler):
    def handle(self):
        try:
            with socket.create_connection((LOCAL, self.server.peer), timeout=5) as peer:
                self.relay(peer)
        except OSError:
            pass

    def relay(self, peer):
        self.server.hits.append(True)
        readers = {self.request: peer, peer: self.request}
        for sock in readers:
            sock.settimeout(5)
            sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        queue = deque()
        while readers or queue:
            now = time.monotonic()
            while queue and queue[0][0] <= now:
                _, dst, data = queue.popleft()
                if data:
                    dst.sendall(data)
                else:
                    dst.shutdown(socket.SHUT_WR)
            if not readers and not queue:
                return
            wait = max(0, queue[0][0] - now) if queue else 5
            ready = select.select(list(readers) if len(queue) < 64 else [], [], [], wait)[0]
            if not ready and not queue:
                return
            for sock in ready:
                data = sock.recv(16384)
                queue.append((time.monotonic() + self.server.delay, readers[sock], data))
                if not data:
                    del readers[sock]


def launch(ctx, folder, pair, binary, multiplex, delay):
    mock = ctx.enter_context(server(MultiplexPeer if multiplex else Peer))
    mock.responses, mock.greeting, mock.protocols = {}, b"", []
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.minimum_version = ssl.TLSVersion.TLSv1_3
    tls.verify_mode = ssl.CERT_REQUIRED
    tls.load_verify_locations(pair / "server/client-ca.crt")
    tls.load_cert_chain(pair / "server/server.crt", pair / "server/server.key")
    tls.set_alpn_protocols(["h2" if multiplex else "http/1.1"])
    mock.tls = tls
    link = ctx.enter_context(server(DelayedLoopback))
    link.peer, link.delay = mock.port, delay
    shutil.copytree(pair / "client", folder / f".fastway/identities/{LOCAL}-{link.port}")
    node = {"name": "Private", "type": "fastway-mtls", "server": LOCAL, "port": link.port}
    if multiplex:
        node["network"] = "h2"
    profile = {"proxies": [node], "proxy-groups": [group("AUTO", ["Private"])],
               "rules": ["MATCH,AUTO"]}
    engine = Engine(folder, profile, {})
    engine.command[0] = str(binary)
    with patch.dict(os.environ, HOME=str(folder)):
        engine.start(ctx)
    return engine, mock, link


def measure(args):
    with contextlib.ExitStack() as ctx:
        root = Path(ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp")))
        pair = issue(root / "identity")
        sides = [(label, launch(ctx, root / label, pair, binary, label == "h2", args.rtt_ms / 2000))
                 for label, binary in [("h1", args.before), ("h2", args.after)]]
        for number in range(args.rounds):
            target = f"web{number}.example.test:443"
            for label, (engine, mock, link) in sides[::1 if number % 2 == 0 else -1]:
                start = time.monotonic()
                sock, header = verify.connect(engine.proxy, target)
                ready = time.monotonic()
                with sock:
                    payload = number.to_bytes(4, "big")
                    sock.sendall(payload)
                    reply = verify.receive(sock, 4)
                end = time.monotonic()
                received = mock.hits[-1] if label == "h2" else mock.hits[-1][1].split()[1]
                valid = ("200 OK" in header and reply == payload and received == target
                         and len(mock.hits) == number + 1 and len(link.hits) == (1 if label == "h2" else number + 1))
                row = dict(side=label, round=number + 1, rtt_ms=args.rtt_ms, transports=len(link.hits),
                           dial_ms=round((ready - start) * 1000, 2), total_ms=round((end - start) * 1000, 2),
                           valid=valid, bytes=len(reply))
                print(json.dumps(row), flush=True)
                if not valid:
                    raise RuntimeError("unexpected private path or payload")


def burst(ctx, folder, pair, binary, count, delay):
    engine, peer, link = launch(ctx, folder, pair, binary, True, delay)
    targets = [f"tab{i}.example.test:443" for i in range(count + 1)]
    gate = threading.Barrier(count + 1, timeout=10)
    sockets = [None] * len(targets)

    def exchange(index):
        if index:
            gate.wait()
        sock, header = verify.connect(engine.proxy, targets[index])
        sockets[index] = sock
        ready = time.monotonic()
        if not header.startswith("HTTP/1.1 200 "):
            raise RuntimeError("CONNECT refused")
        payload = bytes([index]) * 1024
        sock.sendall(payload)
        if verify.receive(sock, len(payload)) != payload:
            raise RuntimeError("incorrect echo")
        return ready, time.monotonic()

    try:
        exchange(0)
        with ThreadPoolExecutor(max_workers=count) as workers:
            jobs = [workers.submit(exchange, i) for i in range(1, count + 1)]
            start = time.monotonic()
            gate.wait()
            times = [job.result() for job in jobs]
        if (sorted(peer.hits) != sorted(targets) or len(link.hits) not in (1, 2)
                or peer.protocols != ["h2"] * len(link.hits)):
            raise RuntimeError("unexpected targets or gateway connections")
        return dict(transports=len(link.hits), requests=count, bytes=count * 1024,
                    dial_ms=round((max(t[0] for t in times) - start) * 1000, 2),
                    total_ms=round((max(t[1] for t in times) - start) * 1000, 2))
    finally:
        for sock in sockets:
            if sock is not None:
                sock.close()


def measure_bursts(args):
    sides = [("before", args.before), ("after", args.after)]
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        root = Path(tmp)
        pair = issue(root / "identity")
        for number in range(args.rounds):
            for side, binary in sides[::1 if number % 2 == 0 else -1]:
                row = dict(side=side, round=number + 1, rtt_ms=args.rtt_ms, valid=False)
                with contextlib.ExitStack() as ctx:
                    try:
                        row.update(burst(ctx, root / f"{side}-{number}", pair, binary,
                                         args.burst, args.rtt_ms / 2000))
                    except Exception:
                        print(json.dumps(row), flush=True)
                        raise
                    print(json.dumps(dict(row, valid=True)), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--rounds", type=int, default=12)
    parser.add_argument("--rtt-ms", type=int, default=160)
    parser.add_argument("--burst", type=int,
                        help="Compare both clients on H2 with one held tunnel and 1–32 new ones.")
    args = parser.parse_args()
    if not 1 <= args.rounds <= 100 or not 0 <= args.rtt_ms <= 500:
        parser.error("Use 1 to 100 rounds and 0 to 500 ms of added round-trip delay.")
    if h2 is None or not ssl.HAS_TLSv1_3:
        parser.error("Use a Python environment with h2 and TLS 1.3.")
    if args.burst is None:
        measure(args)
    elif 1 <= args.burst <= 32:
        measure_bursts(args)
    else:
        parser.error("Use 1 to 32 concurrent tunnels.")
