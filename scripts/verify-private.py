#!/usr/bin/env python3
"""Verify HTTPS and the expected public exit through Fastway without changing network settings."""
import argparse
from ipaddress import IPv4Address
import subprocess


def check(label, proxy, expected):
    def fetch(url):
        result = subprocess.run(
            ["curl", "-q", "--silent", "--show-error", "--fail",
             "--proto", "=https", "--connect-timeout", "8", "--max-time", "15",
             *proxy, "--write-out", "\\n%{response_code} %{time_starttransfer}", url],
            check=True, stdout=subprocess.PIPE, timeout=18,
        )
        body, _, metrics = result.stdout.rpartition(b"\n")
        status, elapsed = metrics.split()
        return body, int(status), round(float(elapsed) * 1000)

    trace, status, elapsed = fetch("https://www.cloudflare.com/cdn-cgi/trace")
    if status != 200 or b"ip=" + str(expected).encode() not in trace.splitlines():
        raise SystemExit(f"{label}: unexpected exit address or trace response")
    print(f"{label}: exit address verified via HTTPS ({elapsed} ms to first byte)")
    for site in ("www.gstatic.com", "cp.cloudflare.com"):
        try:
            body, status, elapsed = fetch(f"https://{site}/generate_204")
        except subprocess.SubprocessError:
            continue
        if status == 204 and not body:
            print(f"{label}: {site} returned 204 ({elapsed} ms to first byte)")
            return
    raise SystemExit(f"{label}: Fastway connectivity check failed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("expected", type=IPv4Address, help="Expected public IPv4 exit address")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--port", type=int, help="Fastway local HTTP and SOCKS5 listener")
    mode.add_argument("--tun", action="store_true", help="Use the active system routes")
    args = parser.parse_args()
    if args.tun:
        check("TUN", ["--noproxy", "*"], args.expected)
    else:
        if not 1 <= args.port <= 65535:
            parser.error("Invalid local port")
        for protocol in ("http", "socks5h"):
            check(protocol, ["--noproxy", "", "--proxy", f"{protocol}://127.0.0.1:{args.port}"],
                  args.expected)


if __name__ == "__main__":
    try:
        main()
    except subprocess.SubprocessError:
        raise SystemExit("HTTPS verification failed") from None
