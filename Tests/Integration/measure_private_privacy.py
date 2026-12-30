"""Measure release cores on loopback. Run from the repo root with both Go peers cached."""
import argparse
import contextlib
import hashlib
import json
import math
import os
from pathlib import Path
import select
import shutil
import socket
import statistics
import struct
import time

from test_core import binary
from test_private_proxy import LOCAL, SERVER
from test_private_wireguard import API, MANUAL, PORT
from test_udp import frame
from verify_privacy_masque import NativeMasque
from verify_privacy_wireguard import ProtectedWireGuard


def percentile(values, q):
    return sorted(values)[math.ceil(len(values) * q) - 1] if values else None


def exchange(client, relay, target, prefix, size, interval_ms, seconds, deadline_ms):
    body = os.urandom(size - 4)
    warmup = b"warm" + body
    start = time.monotonic_ns()
    client.sendto(frame(target, warmup), relay)
    reply, source = client.recvfrom(4096)
    cold = (time.monotonic_ns() - start) / 1e6
    if (reply, source) != (frame(target, prefix + warmup), relay):
        raise RuntimeError("wrong warmup response or route")

    n = seconds * 1000 // interval_ms
    requests = [frame(target, struct.pack("!I", i) + body) for i in range(n)]
    header = frame(target, prefix)
    started = []
    rtt = {}
    epoch = time.monotonic_ns()
    while len(rtt) < n:
        if len(started) < n:
            wake = epoch + len(started) * interval_ms * 1_000_000
        else:
            wake = started[-1] + 1_000_000_000
        if select.select([client], [], [], max(0, wake - time.monotonic_ns()) / 1e9)[0]:
            reply, source = client.recvfrom(4096)
            now = time.monotonic_ns()
            if source != relay or not reply.startswith(header) or len(reply) != len(header) + size:
                raise RuntimeError("unexpected datagram or route")
            seq, = struct.unpack_from("!I", reply, len(header))
            if seq >= len(started) or seq in rtt or reply[len(header) + 4:] != body:
                raise RuntimeError("corrupt or duplicate datagram")
            rtt[seq] = (now - started[seq]) / 1e6
        elif len(started) < n:
            packet = requests[len(started)]
            started.append(time.monotonic_ns())
            client.sendto(packet, relay)
        else:
            break

    jitter = [abs(rtt[i] - rtt[i-1]) for i in range(1, n) if i in rtt and i-1 in rtt]
    if not jitter:
        raise RuntimeError("no adjacent successful samples")
    return dict(sent=n, received=len(rtt), lost=n-len(rtt), bytes=len(rtt)*size,
                late=sum(t > deadline_ms for t in rtt.values()), cold_ms=cold,
                rtt50_ms=statistics.median(rtt.values()), rtt95_ms=percentile(rtt.values(), .95),
                jitter95_ms=percentile(jitter, .95), elapsed_ms=(started[-1]-started[0])/1e6)


def trial(mode, baseline, workload):
    case = NativeMasque() if mode == "fwp-h3" else ProtectedWireGuard()
    case.setUp()
    try:
        if mode == "fwp-h3":
            port = case.start_peer()
            case.engine(port, network=mode)
            target = ("voice.example.org", 443)
            prefix = b"voice.example.org:443|"
        else:
            with socket.socket(type=socket.SOCK_DGRAM) as reservation:
                port = case.reserve_port(reservation)
                backend = case.start_peer(port)
            if mode == "fwp-wg":
                shutil.copy(case.pair / "client/client.crt", case.pair / "server/privacy-client.crt")
                case.start_gateway(port, backend)
                case.engine(port, network=mode)
            else:
                peer = case.root / ".fastway/identities" / f"{LOCAL}-{port}/wireguard.json"
                metadata = json.loads(peer.read_bytes())
                del metadata["dns"]
                peer.write_text(json.dumps(metadata))
                engine = case.engine(port, network="h2", executable=baseline, options={PORT: backend})
                case.assertEqual(engine.api(API, "PUT", MANUAL)[0], 200)
            target = ("192.0.1.80", 443)
            prefix = b"udp:"
        result = exchange(case.client, case.relay, target, prefix, *workload)
        if mode != "fwp-h3":
            queries, packets, messages = case.counts()
            case.assertEqual((queries, messages), (0, 0))
            case.assertTrue(1 + result["received"] <= packets <= 1 + result["sent"])
        return result
    finally:
        case.ctx.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--seconds", type=int, default=5)
    args = parser.parse_args()
    if min(args.rounds, args.seconds) < 1:
        parser.error("rounds and seconds must be positive")
    digests = [hashlib.sha256(Path(name).read_bytes()).hexdigest() for name in (args.baseline, binary, SERVER)]
    print(json.dumps(dict(baseline=digests[0], core=digests[1], server=digests[2])), flush=True)
    with contextlib.ExitStack() as cleanup:
        for cls in (ProtectedWireGuard, NativeMasque):
            cleanup.callback(cls.doClassCleanups)
            cls.setUpClass()
        for i in range(args.rounds):
            modes = ["baseline", "fwp-wg", "fwp-h3"]
            start = i % 3
            order = modes[start:] + modes[:start]
            for kind, size, interval, deadline in [("voice", 120, 20, 100), ("video", 1100, 5, 150)]:
                for mode in order:
                    result = trial(mode, args.baseline, (size, interval, args.seconds, deadline))
                    print(json.dumps(dict(round=i+1, mode=mode, workload=kind, **result)), flush=True)
                order.reverse()


if __name__ == "__main__":
    main()
