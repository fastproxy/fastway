"""Time simultaneous SSR downloads through independent loopback peers.

Each session starts fresh peers and cores. Round 0 warms both paths. The
cores swap peers every round so each release uses both peers equally.
"""
import argparse
from concurrent.futures import FIRST_EXCEPTION, ThreadPoolExecutor, wait
from contextlib import ExitStack
import json
import os
from pathlib import Path
import socket
import tempfile
from threading import Barrier
import time

from measure_ssr import LOCAL, check, connect, emit, start_peer, verify
from test_ssr import CIPHERS, OBFS, PROTOCOLS

SIDES = ("before", "after")
DEFAULTS = ("none/auth_aes128_md5/plain", "aes-256-ctr/auth_aes128_sha1/plain")


def stream(stack, engine, listener):
    client = stack.enter_context(verify.socks(engine.proxy, *listener.getsockname()))
    client.settimeout(10)
    marker = os.urandom(32)
    client.sendall(marker)
    origin = stack.enter_context(listener.accept()[0])
    origin.settimeout(10)
    check(verify.receive(origin, len(marker)), marker)
    origin.sendall(marker)
    check(verify.receive(client, len(marker)), marker)
    flows = json.loads(engine.api("/connections")[1])["connections"]
    if not flows or any(flow["chains"] != ["peer", "Group"] for flow in flows):
        raise ValueError("unexpected public SSR route")
    return client, origin


def send(gate, origin, data):
    gate.wait(timeout=5)
    start = time.perf_counter_ns()
    origin.sendall(data)
    return start


def receive(gate, client, buf):
    remaining = memoryview(buf)
    gate.wait(timeout=5)
    while remaining:
        n = client.recv_into(remaining)
        if not n:
            raise EOFError(f"short download, missing {len(remaining)} bytes")
        remaining = remaining[n:]
    return time.perf_counter_ns()


def paired_round(pool, listener, engines, sides, payloads, buffers, **trial):
    with ExitStack() as stack:
        streams = [stream(stack, engines[i, side], listener) for i, side in enumerate(sides)]
        gate = Barrier(4)
        reads = [pool.submit(receive, gate, client, buffers[i])
                 for i, (client, _) in enumerate(streams)]
        writes = [pool.submit(send, gate, origin, payloads[i])
                  for i, (_, origin) in enumerate(streams)]
        done, pending = wait(reads + writes, timeout=15, return_when=FIRST_EXCEPTION)
        for task in done:
            task.result()
        if pending:
            raise TimeoutError("paired SSR download exceeded 15 seconds")
        starts = [task.result() for task in writes]
        for buf, data in zip(buffers, payloads):
            check(buf, data)
        for i, side in enumerate(sides):
            elapsed = reads[i].result() - starts[i]
            emit(**trial, peer=i, side=side, received_bytes=len(buffers[i]),
                 download_gbps=8 * len(buffers[i]) / elapsed,
                 start_skew_ns=abs(starts[0] - starts[1]), errors=0)


def compare(args, case, session):
    trial = {"session": session, "transport": case}
    order = SIDES if session % 2 == 0 else SIDES[::-1]
    with ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory(dir="/tmp")))
        listener = stack.enter_context(socket.socket())
        listener.bind((LOCAL, 0))
        listener.listen()
        listener.settimeout(5)
        engines = {}
        try:
            for i in range(2):
                folder = root / str(i)
                folder.mkdir()
                node = start_peer(stack, folder, args, *case.split("/"), client_limit=args.peer_clients)
                for side in (order if i == 0 else order[::-1]):
                    engines[i, side] = connect(stack, folder / side, getattr(args, side), node)
            payloads = [os.urandom(args.mib << 20) for _ in range(2)]
            buffers = [bytearray(len(data)) for data in payloads]
            pool = stack.enter_context(ThreadPoolExecutor(max_workers=4))
        except Exception as error:
            emit(**trial, stage="startup", error=type(error).__name__, errors=1)
            raise
        for number in range(args.rounds + 1):
            trial["round"] = number
            sides = order if number % 2 == 0 else order[::-1]
            try:
                paired_round(pool, listener, engines, sides, payloads, buffers, **trial)
            except Exception as error:
                for i, side in enumerate(sides):
                    emit(**trial, peer=i, side=side, stage="pair", error=type(error).__name__,
                         received_bytes=None, download_gbps=None, start_skew_ns=None, errors=1)
                raise


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for side in SIDES:
        parser.add_argument(side, type=Path)
    for name in ("legacy", "modern", "mihomo"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--case", action="append", help="cipher/protocol/obfs, repeat for more cases")
    parser.add_argument("--mib", type=int, default=16)
    parser.add_argument("--sessions", type=int, default=24)
    parser.add_argument("--rounds", type=int, default=8)
    parser.add_argument("--peer-clients", type=int, default=64)
    args = parser.parse_args()
    if not __debug__:
        parser.error("enable Python assertions")
    if not (1 <= args.mib <= 64 and 1 <= args.sessions <= 100 and 1 <= args.peer_clients <= 4096):
        parser.error("use 1-64 MiB, 1-100 sessions and 1-4096 peer clients")
    if not 2 <= args.rounds <= 100 or args.rounds % 2:
        parser.error("use an even number of rounds between 2 and 100")
    cases = args.case or DEFAULTS
    for case in cases:
        parts = case.split("/")
        if len(parts) != 3 or parts[0] not in CIPHERS or parts[1] not in PROTOCOLS or parts[2] not in OBFS:
            parser.error(f"invalid SSR case {case!r}, expected cipher/protocol/obfs")
    for session in range(args.sessions):
        for case in (cases if session % 2 == 0 else cases[::-1]):
            compare(args, case, session)
