"""Compare local control and resident memory of two release cores. No external peers."""
from argparse import ArgumentParser
from contextlib import ExitStack
import json
from pathlib import Path
from statistics import median
import subprocess
import tempfile
import time

from measure import large_profile
from test_core import Engine, Node, group, node, server, verify
from test_udp import associate, frame, udp


def check(condition, message):
    if not condition:
        raise ValueError(message)


def rss(process):
    return int(subprocess.check_output(["ps", "-o", "rss=", "-p", str(process.pid)]))


def poll(call, validate, count):
    times, sizes = [], []
    for i in range(count + 2):
        start = time.perf_counter_ns()
        code, payload = call()
        elapsed = (time.perf_counter_ns() - start) / 1e6
        check(code == 200, f"HTTP {code}")
        validate(json.loads(payload))
        if i >= 2:
            times.append(elapsed)
            sizes.append(len(payload))
    return median(times), median(sizes)


def profile_sample(engine, stack, profile, fmt, args):
    if fmt == "yaml":
        engine.config.write_text("".join(
            f"{key}:\n" + "".join(f"  - {json.dumps(row)}\n" for row in rows)
            for key, rows in profile.items()
        ))
    start = time.perf_counter_ns()
    process = engine.start(stack)
    ready = (time.perf_counter_ns() - start) / 1e6
    first = engine.status()
    initial = (time.perf_counter_ns() - start) / 1e6
    names = [entry["name"] for entry in profile["proxies"]]
    rules = profile["rules"]
    check(first["rules"] == rules and len(first["groups"]) == 6 and
          all([entry["name"] for entry in g["nodes"]] == names for g in first["groups"]), "bad catalog")
    check(engine.identify() == "ok", "wrong CONNECT receiver")
    result = dict(format=fmt, rules=len(rules), nodes=len(names), groups=6, ready_ms=ready,
                  first_status_ms=initial, rss_kib=rss(process), polls=args.polls)
    versions = f'/updates?catalog={first["catalogRevision"]}&rules={first["rulesRevision"]}'

    def snapshot(data):
        check(data["rules"] == rules and data["groups"] == first["groups"], "bad status")

    def delta(data):
        check(not {"rules", "groups", "providers"}.intersection(data) and
              data["rulesRevision"] == first["rulesRevision"] and
              data["catalogRevision"] == first["catalogRevision"], "bad delta")

    expected = [dict(index=i, type="DOMAIN-SUFFIX", payload=f"site-{i:05d}.example.test", proxy="DIRECT")
                for i in range(args.rules)]
    expected.append(dict(index=args.rules, type="MATCH", payload="", proxy="test-0"))

    def descriptions(data):
        check(data == {"rules": expected}, "wrong rule descriptions")

    def http(path):
        return lambda: verify.local_http(engine.control, path, token=engine.token)

    result["status_ms"], result["status_B"] = poll(http("/status"), snapshot, args.polls)
    result["delta_ms"], result["delta_B"] = poll(http(versions), delta, args.polls)
    result["rules_ms"], result["rules_B"] = poll(lambda: engine.api("/rules"), descriptions, args.polls)
    result["after_rules_kib"] = rss(process)
    for _ in range(args.stress):
        code, body = engine.api("/rules")
        check(code == 200 and len(body) == result["rules_B"], "short response")
        descriptions(json.loads(body))
    if args.stress:
        result.update(stress_kib=rss(process), extra_reads=args.stress)
    return result


def tcp_sample(engine, stack, args):
    process = engine.start(stack)
    hosts = {f"flow-{i:04d}.example.test" for i in range(args.tcp)}
    idle = rss(process)
    clients = []
    for name in sorted(hosts):
        sock, header = verify.connect(engine.proxy, name + ":443")
        clients.append(stack.enter_context(sock))
        check("200 OK" in header, "connection rejected")

    def validate(body):
        rows = body["connections"]
        check(len(rows) == args.tcp and len({r["id"] for r in rows}) == args.tcp and
              {r["metadata"]["host"] for r in rows} == hosts, "missing or duplicate flow")
        check(all(r["metadata"]["network"] == "tcp" and r["metadata"]["destinationPort"] == "443"
                  and "A" in r["chains"] for r in rows), "wrong flow details")

    elapsed, size = poll(lambda: engine.api("/connections"), validate, args.polls)
    loaded = rss(process)
    for client in clients:
        client.sendall(b"identify\n")
        check(verify.receive(client, 3) == b"ok\n", "wrong TCP receiver")
    return dict(flows=args.tcp, connections_ms=elapsed, connections_B=size, idle_kib=idle,
                loaded_kib=loaded, polls=args.polls)


def udp_sample(engine, stack, args):
    process = engine.start(stack)
    origin = stack.enter_context(udp())
    addr = origin.getsockname()
    result = dict(idle_kib=rss(process))
    clients = []
    with ExitStack() as connections:
        for _ in range(args.udp):
            control, relay = associate(engine.proxy)
            connections.enter_context(control)
            clients.append((connections.enter_context(udp()), relay))
        result["associated_kib"] = rss(process)

        def exchange(i):
            client, relay = clients[i % len(clients)]
            data = i.to_bytes(4, "big") + b"x" * 1196
            client.sendto(frame(addr, data), relay)
            incoming, peer = origin.recvfrom(65535)
            check(incoming == data and peer[0] == "127.0.0.1", "wrong UDP destination")
            origin.sendto(b"ok" + data, peer)
            check(client.recvfrom(65535) == (frame(addr, b"ok" + data), relay), "wrong UDP reply")

        for i in range(args.udp):
            exchange(i)
        result["active_kib"] = rss(process)
        code, body = engine.api("/connections")
        rows = json.loads(body)["connections"]
        check(code == 200 and len(rows) == args.udp and len({r["id"] for r in rows}) == args.udp,
              "UDP connection count")
        check(all(r["chains"] == ["DIRECT"] and r["rule"] == "DOMAIN" and
                  r["metadata"]["destinationIP"] == addr[0] and r["metadata"]["destinationPort"] == str(addr[1])
                  and r["metadata"]["network"] == "udp" for r in rows), "wrong UDP route")
        times = []
        for i in range(args.udp, 4 * args.udp):
            start = time.perf_counter_ns()
            exchange(i)
            times.append((time.perf_counter_ns() - start) / 1e3)
        result.update(packets=4 * args.udp, flows=args.udp, bytes=4 * args.udp * 2402,
                      warm_us=median(times), p95_us=sorted(times)[int(.95 * len(times))], steady_kib=rss(process))
    deadline = time.monotonic() + 3
    while time.monotonic() < deadline:
        code, body = engine.api("/connections")
        if code == 200 and not json.loads(body)["connections"]:
            break
        time.sleep(.01)
    else:
        raise RuntimeError("UDP associations remained after close")
    result["closed_kib"] = rss(process)
    return result


def sample(binary, fmt, peer, args):
    with ExitStack() as stack:
        folder = stack.enter_context(tempfile.TemporaryDirectory(dir="/tmp"))
        if fmt in ("tcp", "udp"):
            rules = ["MATCH,G"] if fmt == "tcp" else ["DOMAIN,127.0.0.1,DIRECT", "MATCH,REJECT"]
            profile = {"proxies": [node("A", peer)], "proxy-groups": [group("G", ["A"])], "rules": rules}
        else:
            profile = large_profile(peer, args.rules)
        engine = Engine(folder, profile, {})
        engine.command[0] = str(binary)
        if fmt == "tcp":
            return tcp_sample(engine, stack, args)
        if fmt == "udp":
            return udp_sample(engine, stack, args)
        return profile_sample(engine, stack, profile, fmt, args)


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--rounds", type=int, default=9)
    parser.add_argument("--polls", type=int, default=9)
    parser.add_argument("--rules", type=int, default=20000)
    parser.add_argument("--tcp", type=int, default=128)
    parser.add_argument("--udp", type=int, default=192)
    parser.add_argument("--stress", type=int, default=0, help="extra verified /rules reads after timing")
    workloads = ["json", "yaml", "tcp", "udp"]
    parser.add_argument("--workload", nargs="+", choices=workloads, default=workloads)
    args = parser.parse_args()
    if min(args.polls, args.rounds, args.rules, args.tcp, args.udp) < 1 or args.stress < 0:
        parser.error("positive sample counts and nonnegative stress required")
    builds = [("before", args.before.resolve(strict=True)), ("after", args.after.resolve(strict=True))]
    with server(Node, "ok") as peer:
        for n in range(args.rounds + 1):
            for fmt in args.workload:
                for label, binary in builds[::1 if n % 2 else -1]:
                    row = dict(side=label, round=n, workload=fmt)
                    try:
                        data = sample(binary, fmt, peer, args)
                    except Exception:
                        print(json.dumps(dict(row, errors=1)), flush=True)
                        raise
                    print(json.dumps(dict(row, errors=0, **data)), flush=True)


if __name__ == "__main__":
    main()
