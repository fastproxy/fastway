"""Compare fresh HTTPS requests through two local Fastway ports, or sample the active TUN."""

import argparse
import concurrent.futures
import datetime
import json
import math
import statistics
import subprocess
import sys


SITES = ("www.apple.com.cn", "www.baidu.com", "chatgpt.com", "openai.com")
OPENAI = ("chatgpt.com", "openai.com", "chatgpt.com/codex/", "openai.com/")


def fetch(site, port):
    page = "/" in site
    url = f"https://{site}" if page else f"https://{site}/robots.txt"
    proxy = (["--noproxy", "", "--proxy", f"socks5h://127.0.0.1:{port}"]
             if port else ["--noproxy", "*"])
    metrics = "\\n%{http_code} %{time_namelookup} %{time_connect} %{time_appconnect} "
    metrics += "%{time_starttransfer} %{time_total} %{size_download} %{http_version}"
    response = subprocess.run(
        ["curl", "-q", "-sS", "--connect-timeout", "8", "--max-time", "15" if page else "12",
         *proxy, "-w", metrics, url], capture_output=True, timeout=18)
    body, _, line = response.stdout.rpartition(b"\n")
    status, dns, tcp, tls, first, elapsed, size, version = line.decode("ascii").split()
    marker = b"<html" if page else b"user-agent:"
    valid = (response.returncode == 0 and status == "200" and len(body) == int(size)
             and marker in body.lower() and float(first) > 0)
    times = dict(zip(("dns_ms", "tcp_ms", "tls_ms", "ttfb_ms", "total_ms"),
                     [round(float(t) * 1000, 2) for t in (dns, tcp, tls, first, elapsed)]))
    return dict(times, site=site, valid=valid, http=int(status), curl=response.returncode,
                bytes=int(size), protocol=version)


def measure(ports, rounds, sites=SITES, parallel=False):
    results = []
    for number in range(rounds):
        groups = [sites] if parallel else [(site,) for site in sites]
        for i, group in enumerate(groups):
            order = ports if (number + i) % 2 == 0 else ports[::-1]
            for name, port in order:
                start = datetime.datetime.now(datetime.timezone.utc).isoformat()
                if parallel:
                    with concurrent.futures.ThreadPoolExecutor(len(group)) as pool:
                        batch = list(pool.map(lambda site: fetch(site, port), group))
                else:
                    batch = [fetch(group[0], port)]
                for row in batch:
                    result = dict(row, start=start, side=name, round=number + 1)
                    if parallel:
                        result["parallel"] = True
                    print(json.dumps(result), flush=True)
                    results.append(result)
    for site in sites:
        for name, _ in ports:
            valid = [r for r in results if r["valid"] and r["site"] == site and r["side"] == name]
            times = sorted(r["ttfb_ms"] for r in valid)
            summary = "no valid responses"
            if times:
                summary = (f"p50 {statistics.median(times):.1f} p90 {times[math.ceil(.9 * len(times)) - 1]:.1f}"
                           f" range {times[0]:.1f}..{times[-1]:.1f} ms,"
                           f" total p50 {statistics.median(r['total_ms'] for r in valid):.1f} ms")
            print(f"{site} {name} {len(times)}/{rounds} valid, TTFB {summary}", file=sys.stderr)
    return all(row["valid"] for row in results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--ports", nargs=2, type=int, metavar=("BEFORE", "AFTER"))
    mode.add_argument("--tun", choices=("before", "after"),
                      help="Use system routes. Enable the matching Fastway TUN first.")
    parser.add_argument("--rounds", type=int, default=10)
    workload = parser.add_mutually_exclusive_group()
    workload.add_argument("--openai", action="store_true",
                          help="Check both robots.txt files and download the public Codex and OpenAI pages.")
    workload.add_argument("--parallel", action="store_true",
                          help="Fetch the ChatGPT and OpenAI robots.txt files concurrently on each side.")
    args = parser.parse_args()
    if args.rounds < 1 or (args.ports and (len(set(args.ports)) < 2 or
                          any(not 1 <= p <= 65535 for p in args.ports))):
        parser.error("Supply a positive round count and distinct local ports in the range 1..65535")
    sides = [(args.tun, None)] if args.tun else list(zip(("before", "after"), args.ports))
    sites = OPENAI[:2] if args.parallel else OPENAI if args.openai else SITES
    sys.exit(0 if measure(sides, args.rounds, sites, args.parallel) else 1)
