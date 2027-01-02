#!/usr/bin/env python3
"""Verify HTTPS and the expected public exit through Fastway without changing network settings."""
import argparse
from ipaddress import ip_address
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
    exits = [line[3:] for line in trace.splitlines() if line.startswith(b"ip=")]
    if status != 200 or len(exits) != 1 or exits[0] not in expected:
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
    parser.add_argument("expected", type=ip_address, help="Expected public exit address")
    parser.add_argument("--alternate-ip", type=ip_address, help="Second allowed public exit address")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--port", type=int, help="Fastway local HTTP and SOCKS5 listener")
    mode.add_argument("--tun", action="store_true", help="Use the active system routes")
    args = parser.parse_args()
    expected = {str(ip).encode() for ip in (args.expected, args.alternate_ip) if ip is not None}
    if args.tun:
        check("TUN", ["--noproxy", "*"], expected)
    else:
        if not 1 <= args.port <= 65535:
            parser.error("Invalid local port")
        for protocol in ("http", "socks5h"):
            check(protocol, ["--noproxy", "", "--proxy", f"{protocol}://127.0.0.1:{args.port}"],
                  expected)


if __name__ == "__main__":
    try:
        main()
    except subprocess.SubprocessError:
        raise SystemExit("HTTPS verification failed") from None
