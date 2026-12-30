"""Measure startup, resident memory and first-packet cost using synthetic profiles."""
from argparse import ArgumentParser
from contextlib import ExitStack
import json
from pathlib import Path
from statistics import median
import subprocess
import tempfile
from time import perf_counter_ns

from test_core import Engine, Node, group, node, server, verify
from test_udp import associate, frame, udp


def elapsed_ms(start):
    return (perf_counter_ns() - start) / 1e6


def udp_times(stack, proxy, count):
    peer = stack.enter_context(udp())
    client = stack.enter_context(udp())
    control, relay = associate(proxy, client.getsockname())
    stack.enter_context(control)
    samples = []
    for seq in range(count + 1):
        payload = seq.to_bytes(4, "big") + b"u" * 1196
        message = frame(peer.getsockname(), payload)
        start = perf_counter_ns()
        client.sendto(message, relay)
        body, source = peer.recvfrom(1500)
        peer.sendto(body, source)
        if body != payload or client.recvfrom(1500) != (message, relay):
            raise RuntimeError("Wrong UDP response or route")
        samples.append(elapsed_ms(start))
    return dict(first_udp_ms=samples[0], warm_udp_ms=median(samples[1:]), packets=len(samples))


def run(nodes, label, binary, count):
    rules = ["MATCH,B"]
    if label in ("before-migration", "migration"):
        rules = [f"PROCESS-NAME,Fixture-{i},REJECT" for i in range(11)] + [
            "AND,((NETWORK,udp),(IP-CIDR,127.0.0.0/8)),DIRECT,no-resolve",
            "GEOIP,CN,B,no-resolve", "MATCH,REJECT"]
    profile = {"proxies": nodes, "proxy-groups": [group("G", ["A", "B"])], "rules": rules}
    with ExitStack() as stack:
        folder = stack.enter_context(tempfile.TemporaryDirectory(dir="/tmp"))
        engine = Engine(folder, profile, {})
        engine.command[0] = str(binary.resolve())
        start = perf_counter_ns()
        process = engine.start(stack)
        ready = elapsed_ms(start)
        # A label inside CONNECT. The tagged loopback peer opens no outbound sockets.
        for _ in range(count):
            with verify.socks(engine.proxy, "223.5.5.5", 443) as stream:
                stream.sendall(b"identify\n")
                if verify.receive(stream, 2) != b"B\n":
                    raise RuntimeError("Wrong TCP route")
        rss = int(subprocess.check_output(["ps", "-o", "rss=", "-p", str(process.pid)]))
        result = dict(side=label, ready_ms=ready, rss_kib=rss, tcp=count)
        if label in ("before-migration", "migration"):
            result.update(udp_times(stack, engine.proxy, count))
        return result


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("installed", type=Path, help="core in a release app with geoip.dat")
    parser.add_argument("--rounds", type=int, default=20)
    parser.add_argument("--count", type=int, default=40)
    parser.add_argument("--baseline-migration", action="store_true",
                        help="the baseline already supports process rules, GEOIP and UDP")
    args = parser.parse_args()
    if min(args.rounds, args.count) < 1:
        parser.error("counts must be positive")
    with ExitStack() as peers:
        nodes = [node(name, peers.enter_context(server(Node, name))) for name in ("A", "B")]
        modes = [("before", args.before), ("after", args.installed), ("migration", args.installed)]
        if args.baseline_migration:
            modes.insert(2, ("before-migration", args.before))
        for index in range(args.rounds + 1):
            for mode, path in modes[::1 if index % 2 else -1]:
                print(json.dumps(dict(round=index, **run(nodes, mode, path, args.count))), flush=True)
