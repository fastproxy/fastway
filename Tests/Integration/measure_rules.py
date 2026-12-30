"""Compare cold CONNECT requests to a tagged loopback peer under different rules."""
import argparse
from contextlib import ExitStack
import json
from pathlib import Path
from statistics import median
import tempfile
import time

from test_core import Engine, Node, group, node
from test_core import server as mock_server
from test_compatibility import executable


def scenarios():
    yield "match", {}, ["MATCH,B"]
    sites = [f"site-{i:05d}.example.test" for i in range(20000)]
    yield "ordered", {}, [f"DOMAIN-SUFFIX,{site},REJECT" for site in sites] + ["MATCH,B"]
    provider = {"type": "inline", "behavior": "domain", "payload": sites + ["resource.test"]}
    yield "indexed", {"rule-providers": {"sites": provider}}, ["RULE-SET,sites,B", "MATCH,A"]
    processes = [f"PROCESS-NAME,unused-{i},REJECT" for i in range(10)]
    yield "process", {}, [*processes, f"PROCESS-NAME,{executable().name},B", "GEOIP,private,REJECT", "MATCH,A"]


def compare(args):
    with ExitStack() as stack:
        nodes = [node(name, stack.enter_context(mock_server(Node, name))) for name in ["A", "B"]]
        for mode, extra, rules in scenarios():
            with ExitStack() as profiles:
                pairs = [("after", args.after)]
                if args.baseline_rules or mode in ("match", "ordered"):
                    pairs.insert(0, ("before", args.before))
                engines = {}
                for label, executable_path in pairs:
                    root = profiles.enter_context(tempfile.TemporaryDirectory(dir="/tmp"))
                    profile = {"proxies": nodes, "proxy-groups": [group("G", ["A", "B"])],
                               "rules": rules, **extra}
                    engine = Engine(root, profile, {})
                    engine.command[0] = str(executable_path.resolve())
                    engine.start(profiles)
                    engines[label] = engine
                for number in range(args.rounds + 1):
                    for label in list(engines)[::1 if number % 2 else -1]:
                        times = []
                        result = {"mode": mode, "round": number, "side": label}
                        try:
                            for _ in range(args.setups):
                                start = time.perf_counter()
                                winner = engines[label].identify()
                                elapsed = (time.perf_counter() - start) * 1000
                                if winner != "B":
                                    raise RuntimeError("wrong route or response")
                                times.append(elapsed)
                        except Exception:
                            print(json.dumps(dict(result, successes=len(times), errors=1)), flush=True)
                            raise
                        print(json.dumps(dict(result, successes=len(times), errors=0, winner="B",
                                              median_ms=median(times), max_ms=max(times))), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--rounds", type=int, default=12)
    parser.add_argument("--setups", type=int, default=40)
    parser.add_argument("--baseline-rules", action="store_true",
                        help="include indexed rule sets and process rules on the baseline")
    args = parser.parse_args()
    if min(args.rounds, args.setups) < 1:
        parser.error("counts must be positive")
    compare(args)
