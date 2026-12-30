#!/usr/bin/env python3
"""Install a new Fastway server on a verified, dedicated Linux host over SSH."""
import argparse
import hashlib
import io
from ipaddress import IPv4Address
import os
from pathlib import Path
import secrets
import shlex
import subprocess
import tarfile
import tempfile


PROJECT = Path(__file__).resolve().parents[1]
PREPARE = """
set -eu
umask 077
test "$(id -u)" = 0
for cmd in openssl systemctl ss install tar sha256sum; do
    command -v "$cmd" >/dev/null
done
test -d /run/systemd/system
for path in /etc/fastway-server /usr/local/bin/fastway-server /etc/systemd/system/fastway-server.service; do
    if test -e "$path" || test -L "$path"; then echo "Already exists: $path" >&2; exit 1; fi
done
if systemctl cat fastway-server.service >/dev/null 2>&1; then echo 'Service already exists' >&2; exit 1; fi
listeners=$(ss -H -ltn 'sport = :443')
if test -n "$listeners"; then echo 'Port 443 is in use' >&2; exit 1; fi
mkdir -m 700 "$1"
trap 'rm -rf -- "$1"' EXIT
cd "$1"
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out server.key
openssl req -new -key server.key -subj /CN=fastway-server
trap - EXIT
"""
ACTIVATE = """
set -euo pipefail
umask 077
cd "$1"
tar -xf - --no-same-owner
sha256sum -c SHA256SUMS
test "$(openssl x509 -in server.crt -pubkey -noout)" = "$(openssl pkey -in server.key -pubout)"
unit=/etc/systemd/system/fastway-server.service
program=/usr/local/bin/fastway-server
staged="$program.$2"
identity=/etc/fastway-server
mkdir -m 700 "$identity"
cleanup() {
    if test -e "$unit" && test "$unit" -ef fastway-server.service; then
        systemctl disable --now fastway-server.service || true
        rm -f "$unit"
        systemctl daemon-reload || true
    fi
    if test -e "$program" && test "$program" -ef "$staged"; then rm -f "$program"; fi
    rm -f "$staged"
    rm -f "$identity/server.key" "$identity/server.crt" "$identity/client-ca.crt"
    rmdir "$identity"
}
trap cleanup EXIT
install -m 0400 server.key server.crt client-ca.crt "$identity/"
install -m 0755 fastway-server "$staged"
ln "$staged" "$program"
chmod 0644 fastway-server.service
ln fastway-server.service "$unit"
systemctl daemon-reload
systemctl enable --now fastway-server.service
sleep 1
systemctl is-active --quiet fastway-server.service
pid=$(systemctl show -p MainPID --value fastway-server.service)
test "$pid" -gt 1
ss -H -ltnp 'sport = :443' | grep -F "pid=$pid," >/dev/null
trap - EXIT
rm -f "$staged"
"""


def private_dir(path):
    path.mkdir(mode=0o700, exist_ok=True)
    meta = path.lstat()
    if path.is_symlink() or not path.is_dir() or meta.st_uid != os.geteuid() or meta.st_mode & 0o077:
        raise SystemExit(f"Expected an owner-only directory: {path}")


def udp_ports(value):
    items = value.split(",")
    count = 0
    for item in items:
        first, separator, last = item.partition("-")
        if not separator:
            last = first
        for number in (first, last):
            if (not number.isascii() or not number.isdigit() or len(number) > 5
                    or number.startswith("0")):
                raise argparse.ArgumentTypeError("invalid UDP port")
        start, end = int(first), int(last)
        if end < start or end > 65535 or (start < 1024 and (start != end or start not in (80, 443))):
            raise argparse.ArgumentTypeError("use 80, 443 or ranges within 1024-65535")
        count += end - start + 1
    if len(items) > 64 or count > 4096:
        raise argparse.ArgumentTypeError("at most 64 entries and 4096 UDP ports")
    return value


def bundle(binary, signed, ports=None):
    output = io.BytesIO()
    checks = []
    with tarfile.open(fileobj=output, mode="w", format=tarfile.USTAR_FORMAT) as archive:
        def add(name, data):
            member = tarfile.TarInfo(name)
            member.size = len(data)
            member.mode = 0o600
            archive.addfile(member, io.BytesIO(data))
            checks.append(f"{hashlib.sha256(data).hexdigest()}  {name}\n")
        add("fastway-server", binary.read_bytes())
        unit = (PROJECT / "deploy/fastway-server.service").read_bytes()
        if ports is not None:
            command = b"ExecStart=/usr/local/bin/fastway-server "
            if unit.count(command) != 1:
                raise ValueError("unexpected Fastway service command")
            unit = unit.replace(command, command + f"--udp-ports {udp_ports(ports)} ".encode())
        add("fastway-server.service", unit)
        add("server.crt", (signed / "server.crt").read_bytes())
        add("client-ca.crt", (signed / "client-ca.crt").read_bytes())
        add("SHA256SUMS", "".join(checks).encode())
    return output.getvalue()


def client_profile(ip, port, *, udp=False):
    forwarding = ", udp: true" if udp else ""
    return f"""mode: rule
x-fastway-preconnect: true
proxies:
  - {{name: Private, type: fastway-mtls, server: {ip}, port: {port}, network: h2{forwarding}}}
proxy-groups:
  - {{name: AUTO, type: select, proxies: [Private]}}
rules:
  - MATCH,AUTO
"""


def deploy(args):
    os.umask(0o077)
    ssh = ["ssh", "-T", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes",
           "-o", "ForwardAgent=no", "-o", "ConnectTimeout=12"]
    if args.ssh_config:
        ssh += ["-F", str(args.ssh_config)]
    ssh += ["--", args.host]
    tag = secrets.token_hex(12)
    stage = "/etc/.fastway-" + tag

    def remote(script, payload=b""):
        prefix = ["sudo", "-n"] if args.sudo else []
        command = shlex.join(prefix + ["bash", "-c", script, "fastway", stage, tag])
        return subprocess.run(ssh + [command], input=payload, stdout=subprocess.PIPE,
                              timeout=120, check=True).stdout

    base = Path.home() / ".fastway"
    private_dir(base)
    private_dir(base / "identities")
    identity = base / "identities" / f"{args.ip}-443"
    if identity.exists() or identity.is_symlink():
        raise SystemExit("Local identity exists. No change made.")
    args.binary.resolve(strict=True)
    with tempfile.TemporaryDirectory(dir=base) as tmp:
        folder = Path(tmp)
        request = folder / "server.csr"
        pair = folder / "pair"
        csr = remote(PREPARE)
        try:
            request.write_bytes(csr)
            subprocess.run([PROJECT / "scripts/issue-identity.sh", str(args.ip), request, pair],
                           check=True)
            data = bundle(args.binary, pair / "server", args.udp_ports)
            profile = pair / "client/fastway.yaml"
            profile.write_text(client_profile(args.ip, 443, udp=args.udp_ports is not None), encoding="utf-8")
            (pair / "client").rename(identity)
            try:
                print(remote(ACTIVATE, data).decode(), end="")
            except (subprocess.SubprocessError, OSError):
                print(f"Check the remote state before retrying. Local identity retained at {identity}")
                raise
        finally:
            remote('rm -rf -- "$1"')
    print(f"Active on TCP 443. Import {identity / 'fastway.yaml'} into Fastway.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", help="SSH alias with a pre-verified host key")
    parser.add_argument("ip", type=IPv4Address, help="Public IPv4 address of the same server")
    parser.add_argument("binary", type=Path, help="Linux fastway-server executable")
    parser.add_argument("--ssh-config", type=Path)
    parser.add_argument("--udp-ports", type=udp_ports, metavar="PORTS",
                        help="enable gateway UDP forwarding to listed destination ports, e.g. 443,3478-3481")
    parser.add_argument("--sudo", action="store_true", help="Use non-interactive sudo on the host")
    deploy(parser.parse_args())
