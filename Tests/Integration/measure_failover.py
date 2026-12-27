"""Time complete Fastway CONNECT requests against a stalled and a healthy local upstream."""
import argparse
import contextlib
import json
import pathlib
import socketserver
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from test_core import Engine, group, node, server


class Upstream(socketserver.StreamRequestHandler):
    def handle(self):
        self.request.settimeout(9)
        request = self.rfile.readline(2048).split()
        if len(request) != 3 or request[0] != b"CONNECT":
            return
        while self.rfile.readline(2048) not in (b"\r\n", b""):
            pass
        if request[1] == b"resource.test:443":
            self.server.hits.append(time.monotonic())
            if self.server.stall:
                self.server.finish.wait(7)
                return
        self.wfile.write(b"HTTP/1.1 200 OK\r\n\r\n")
        line = self.rfile.readline(2048)
        if line.startswith(b"GET "):
            if self.server.name == "backup":
                time.sleep(0.1)
            self.wfile.write(b"HTTP/1.1 204 No Content\r\n\r\n")
        elif line == b"identify\n":
            self.wfile.write(self.server.name.encode() + b"\n")


def compare(binaries, rounds):
    with contextlib.ExitStack() as ctx:
        primary, backup = [ctx.enter_context(server(Upstream, name)) for name in ("primary", "backup")]
        primary.stall = backup.stall = False
        profile = {"proxies": [node(s.name, s) for s in (primary, backup)],
                   "proxy-groups": [group("AUTO", ["primary", "backup"], kind="url-test")]}
        engines = []
        for name, binary in zip(("before", "after"), binaries):
            folder = ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp"))
            engine = Engine(folder, profile, {})
            engine.command[0] = str(binary.resolve(strict=True))
            engine.start(ctx)
            engines.append((name, engine))
        deadline = time.monotonic() + 10
        while not all(all(n["tested"] for n in e.status()["groups"][0]["nodes"]) for _, e in engines):
            if time.monotonic() >= deadline:
                raise RuntimeError("Automatic probes did not finish")
            time.sleep(.02)

        for i in range(rounds):
            for stall in (False, True):
                primary.stall = stall
                for side, engine in (engines if i % 2 == 0 else engines[::-1]):
                    if engine.status()["groups"][0]["current"] != "primary":
                        raise RuntimeError("The primary is no longer selected")
                    counts = len(primary.hits), len(backup.hits)
                    start = time.perf_counter()
                    winner = engine.identify()
                    elapsed = (time.perf_counter() - start) * 1000
                    hits = [len(primary.hits) - counts[0], len(backup.hits) - counts[1]]
                    valid = winner == ("backup" if stall else "primary") and hits == [1, int(stall)]
                    print(json.dumps(dict(round=i + 1, side=side, stall=stall, hits=hits, winner=winner,
                                          valid=valid, total_ms=round(elapsed, 2))), flush=True)
                    if not valid:
                        raise RuntimeError("Unexpected path or duplicate request")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=pathlib.Path)
    parser.add_argument("after", type=pathlib.Path)
    parser.add_argument("--rounds", type=int, default=6)
    options = parser.parse_args()
    if options.rounds < 1:
        parser.error("At least one round required")
    compare([options.before, options.after], options.rounds)
