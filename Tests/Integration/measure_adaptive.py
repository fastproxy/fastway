"""Measure route changes and disclosed CONNECT targets during an undetected outage."""
import argparse
import contextlib
import json
from pathlib import Path
import socketserver
import tempfile
import time

from test_core import Engine, group, node, server


class Peer(socketserver.StreamRequestHandler):
    def handle(self):
        self.request.settimeout(5)
        method, target, _ = self.rfile.readline(2048).split()
        assert method == b"CONNECT"
        while self.rfile.readline(2048) not in (b"", b"\r\n"):
            pass
        if target == b"resource.test:443":
            self.server.hits.append(target)
            if self.server.down:
                return
        else:
            assert target == b"probe.test:80"
        self.wfile.write(b"HTTP/1.1 200 OK\r\n\r\n")
        if target == b"resource.test:443":
            assert self.rfile.readline(128) == b"identify\n"
            self.wfile.write(self.server.name.encode() + b"\n")
            return
        assert self.rfile.readline(2048).startswith(b"GET /ok ")
        while self.rfile.readline(2048) not in (b"", b"\r\n"):
            pass
        if self.server.name == "backup":
            time.sleep(.15)
        self.wfile.write(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n")


def compare(before, after, rounds):
    with contextlib.ExitStack() as ctx:
        peers = [ctx.enter_context(server(Peer, name)) for name in ("primary", "backup")]
        for peer in peers:
            peer.down = False
        cases = [("before", "url-test", before), ("after", "url-test", after), ("after", "adaptive", after)]
        engines = []
        for side, policy, binary in cases:
            folder = ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp"))
            routes = group("AUTO", [p.name for p in peers], kind=policy)
            engine = Engine(folder, {"proxies": [node(p.name, p) for p in peers], "proxy-groups": [routes]}, {})
            engine.command[0] = str(binary.resolve(strict=True))
            engine.start(ctx)
            engines.append((side, policy, engine))
        deadline = time.monotonic() + 12
        while not all(all(n["tested"] for n in e.status()["groups"][0]["nodes"]) for _, _, e in engines):
            if time.monotonic() > deadline:
                raise TimeoutError("initial probes")
            time.sleep(.02)

        for stage in ("healthy", "down", "recovered"):
            peers[0].down = stage == "down"
            if stage == "recovered":
                for _, _, engine in engines:
                    assert engine.api("/groups/AUTO/probe", "PUT")[0] == 204
            for i in range(rounds):
                offset = i % len(engines)
                for side, policy, engine in engines[offset:] + engines[:offset]:
                    counts = [len(p.hits) for p in peers]
                    started = time.perf_counter()
                    outcome = engine.identify()
                    ms = (time.perf_counter() - started) * 1000
                    if outcome.startswith("HTTP/1.1 502 "):
                        outcome = "failed"
                    hits = [len(p.hits) - count for p, count in zip(peers, counts)]
                    expected = ("primary", [1, 0])
                    if stage == "down":
                        expected = ("backup", [1, 1])
                        if policy == "adaptive":
                            expected = ("failed", [1, 0]) if i < 2 else ("backup", [0, 1])
                    valid = (outcome, hits) == expected
                    print(json.dumps(dict(side=side, policy=policy, stage=stage, round=i + 1, hits=hits,
                                          outcome=outcome, valid=valid, total_ms=round(ms, 3))), flush=True)
                    if not valid:
                        raise RuntimeError("unexpected outcome or destination disclosure")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--rounds", type=int, default=18)
    args = parser.parse_args()
    if args.rounds < 3 or not __debug__:
        parser.error("use at least three rounds and keep assertions enabled")
    compare(args.before, args.after, args.rounds)
