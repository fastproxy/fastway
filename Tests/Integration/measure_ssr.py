"""Compare public SSR releases using the isolated peers from verify_ssr_interop."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import json
import os
from pathlib import Path
import socket
import statistics
import tempfile
import time

from measure_gateway import check, emit, transfer
from test_core import Engine, verify
from verify_ssr_interop import LOCAL, start_peer


def connect(stack, folder, executable, node):
    folder.mkdir()
    group = {"name": "Group", "type": "select", "proxies": ["peer"]}
    engine = Engine(folder, {"proxies": [node], "proxy-groups": [group], "rules": ["MATCH,Group"]}, {})
    engine.command[0] = executable.resolve(strict=True)
    engine.start(stack)
    return engine


def request(engine, listener, bulk=None):
    marker = os.urandom(32)
    start = time.perf_counter()
    with verify.socks(engine.proxy, *listener.getsockname()) as client:
        client.sendall(marker)
        with listener.accept()[0] as origin:
            origin.settimeout(10)
            origin.sendall(verify.receive(origin, len(marker)))
            check(verify.receive(client, len(marker)), marker)
            elapsed = (time.perf_counter() - start) * 1000
            if bulk is None:
                return elapsed
            flows = json.loads(engine.api("/connections")[1])["connections"]
            if not flows or any(flow["chains"] != ["peer", "Group"] for flow in flows):
                raise ValueError("unexpected public SSR route")
            return transfer(origin, client, *bulk), transfer(client, origin, *bulk)


def compare(args, case):
    with ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory(dir="/tmp")))
        listener = stack.enter_context(socket.socket())
        listener.bind((LOCAL, 0))
        listener.listen()
        listener.settimeout(5)
        node = start_peer(stack, root, args, *case, client_limit=args.peer_clients)
        engines = [(side, connect(stack, root / side, getattr(args, side), node))
                   for side in ("before", "after")]
        payload = os.urandom(args.mib << 20)
        bulk = (stack.enter_context(ThreadPoolExecutor(max_workers=1)), payload, bytearray(len(payload)))
        for number in range(args.rounds + 1):
            for side, engine in engines[::1 if number % 2 else -1]:
                times = []
                try:
                    for _ in range(args.setups):
                        times.append(request(engine, listener))
                    down, up = request(engine, listener, bulk)
                except (OSError, ValueError, AssertionError, EOFError) as exc:
                    emit(side=side, transport="/".join(case), round=number, setups=len(times),
                         error=type(exc).__name__, errors=1)
                    raise
                emit(side=side, transport="/".join(case), round=number, setup_ms=statistics.median(times),
                     setups=len(times), download_gbps=down, upload_gbps=up, bytes_each_way=len(payload),
                     errors=0)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for side in ("before", "after"):
        parser.add_argument(side, type=Path)
    for name in ("legacy", "modern", "mihomo"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=12)
    parser.add_argument("--setups", type=int, default=20)
    parser.add_argument("--mib", type=int, default=4)
    parser.add_argument("--peer-clients", type=int, default=64,
                        help="maximum active client identities on the isolated Python peer")
    parser.add_argument("--case", action="append", help="cipher/protocol/obfs, repeat for more peers")
    args = parser.parse_args()
    if not __debug__ or not (1 <= args.rounds <= 100 and 1 <= args.mib <= 64
                             and 1 <= args.setups <= 1000 and 1 <= args.peer_clients <= 4096):
        parser.error("enable assertions and use bounded sample sizes")
    for case in args.case or ["none/origin/plain", "aes-128-cfb/origin/plain", "aes-256-gcm/origin/plain"]:
        compare(args, case.split("/"))
