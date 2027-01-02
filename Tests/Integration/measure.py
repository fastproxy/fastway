"""Compare full and incremental polling on a local, synthetic profile."""
import contextlib
import json
import pathlib
import statistics
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from test_core import Engine, Node, group, node, server, verify


def measure(engine, path):
    times = []
    for i in range(25):
        start = time.perf_counter()
        code, data = verify.local_http(engine.control, path, token=engine.token)
        elapsed = time.perf_counter() - start
        assert code == 200
        if i >= 4:
            times.append(elapsed * 1000)
    return data, statistics.median(times)


def large_profile(peer, count=20000):
    names = [f"line-{i:03d}" for i in range(200)]
    rules = [f"DOMAIN-SUFFIX,site-{i:05d}.example.test,DIRECT" for i in range(count)]
    return {
        "proxies": [node(name, peer) for name in names],
        "proxy-groups": [group(f"test-{i}", names) for i in range(6)],
        "rules": [*rules, "MATCH,test-0"],
    }


def status(destination):
    with contextlib.ExitStack() as ctx:
        tmp = ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp"))
        fake = ctx.enter_context(server(Node, "local"))
        profile = large_profile(fake)
        rules = profile["rules"]
        engine = Engine(tmp, profile, {})
        engine.start(ctx)
        full, ms = measure(engine, "/status")
        previous = json.loads(full)
        assert previous["rules"] == rules
        path = f'/updates?catalog={previous["catalogRevision"]}&rules={previous["rulesRevision"]}'
        delta, delta_ms = measure(engine, path)
        assert len(delta) < 400 and "rules" not in json.loads(delta) and "groups" not in json.loads(delta)
        print(f"200 nodes, 6 groups, {len(rules)} rules. Full {len(full)} B, {ms:.3f} ms p50. "
              f"Incremental {len(delta)} B, {delta_ms:.3f} ms p50.")
        if destination:
            (destination / "full.json").write_bytes(full)
            (destination / "delta.json").write_bytes(delta)


def probes(count):
    with contextlib.ExitStack() as ctx:
        tmp = ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp"))
        upstream = ctx.enter_context(server(Node, "local"))
        names = [f"line-{i:03d}" for i in range(200)]
        groups = [group(f"G{i}", names, "ok", "url-test") for i in range(count)]
        engine = Engine(tmp, {"proxies": [node(n, upstream) for n in names], "proxy-groups": groups}, {})
        engine.start(ctx)
        start = time.monotonic()
        while time.monotonic() - start < 12:
            if len(upstream.hits) >= len(names):
                if all(n["tested"] for g in engine.status()["groups"] for n in g["nodes"]):
                    break
            time.sleep(0.01)
        elapsed = time.monotonic() - start
        time.sleep(.2)
        assert len(upstream.hits) == len(names)
        assert all(n["delay"] for g in engine.status()["groups"] for n in g["nodes"])
        print(f"{count} groups, {len(names)} nodes. {len(upstream.hits)} probes, {elapsed:.3f} s since ready.")


if __name__ == "__main__":
    status(pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else None)
    for count in (1, 3, 6):
        probes(count)
