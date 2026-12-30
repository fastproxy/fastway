"""Exercise Fastway's UDP outbounds against a separate local reference program.

Run at the repository root with fastway-core and Mihomo or sing-box. No
downloads, system routes, user profiles or installed trust anchors are involved.
"""
import argparse
import base64
from contextlib import ExitStack, contextmanager
import errno
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import sys
import tempfile
import time
import uuid

from test_core import Engine
from test_udp import associate, frame

LOCAL = "127.0.0.1"
TLS_ECHOES = 9
TUIC4_ECHOES = 5


def fixtures():
    identity = str(uuid.uuid4())
    for kind in ["vmess", "vless"]:
        for ws in [False, True]:
            listener = {"type": kind, "users": [{"username": "local", "uuid": identity}]}
            client = {"type": kind, "uuid": identity}
            if kind == "vmess":
                client.update({"cipher": "auto", "alterId": 0})
            else:
                # Only this temporary, loopback-only inbound accepts plaintext VLESS.
                listener["allow-insecure"] = True
            if ws:
                listener["ws-path"] = "/udp"
                client.update({"network": "ws", "ws-opts": {"path": "/udp"}})
            for framing, extra in [("default", {}), ("native", {"xudp": False}), ("xudp", {"xudp": True})]:
                name = "-".join([kind, "ws" if ws else "tcp", framing])
                yield name, listener, {**client, **extra}
    for cipher in ["aes-128-gcm", "chacha20-ietf-poly1305", "2022-blake3-aes-128-gcm",
                   "2022-blake3-aes-256-gcm", "2022-blake3-chacha20-poly1305"]:
        size = 16 if "128" in cipher else 32
        config = {"cipher": cipher, "password": base64.b64encode(secrets.token_bytes(size)).decode()}
        yield cipher, {"type": "shadowsocks", **config}, {"type": "ss", **config}


def tls_fixtures():
    tls = {"certificate": "./identity.crt", "private-key": "./identity.key"}
    identity, password = str(uuid.uuid4()), secrets.token_hex(20)
    for version in [4, 5]:
        users = {"token": [password]} if version == 4 else {"users": {identity: password}}
        client = {"token": password} if version == 4 else {"uuid": identity, "password": password}
        for mode in ["native", "quic"]:
            yield (f"tuic{version}-{mode}", {"type": "tuic", **tls, **users, "alpn": ["h3"]},
                   {"type": "tuic", **client, "sni": "certificate.test", "udp-relay-mode": mode})
    yield ("hy2", {"type": "hysteria2", **tls, "users": {"local": password}, "alpn": ["h3"]},
           {"type": "hysteria2", "password": password, "sni": "certificate.test"})
    for kind in ["trojan", "vless", "vmess"]:
        credentials = {"password": password} if kind == "trojan" else {"uuid": identity}
        for ws in [False, True]:
            listener = {"type": kind, **tls, "users": [{"username": "local", **credentials}]}
            client = {"type": kind, **credentials, "sni": "certificate.test", "tls": True}
            if kind == "vmess":
                client.update({"cipher": "auto", "alterId": 0})
            if ws:
                listener["ws-path"] = "/udp"
                client.update({"network": "ws", "ws-opts": {"path": "/udp"}})
            yield f"{kind}-{'ws' if ws else 'tcp'}", listener, client


def bind_fixture(sock):
    # On Darwin the peer's wildcard UDP socket can get the same port as a
    # loopback-only test socket. Keep fixture listeners and senders outside
    # the default ephemeral range. Never change the machine's port range.
    if sys.platform != "darwin":
        sock.bind((LOCAL, 0))
        return
    for _ in range(16):
        try:
            sock.bind((LOCAL, 18000 + secrets.randbelow(12000)))
            return
        except OSError as error:
            if error.errno != errno.EADDRINUSE:
                raise
    raise RuntimeError("could not reserve a loopback fixture port")


@contextmanager
def udp():
    with socket.socket(type=socket.SOCK_DGRAM) as sock:
        sock.settimeout(2)
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 65535)
        bind_fixture(sock)
        yield sock


def check_ready(port, gateway=None):
    # The TCP listener can accept connections before the mixed UDP socket
    # is ready. Use a separate association and never retry a case payload.
    control, relay = associate(port)
    with control, udp() as origin, udp() as sender:
        assert relay[0] in (LOCAL, "0.0.0.0")
        relay = (LOCAL, relay[1])
        origin.settimeout(.2)
        sender.settimeout(.2)
        data = secrets.token_bytes(32)
        packet = frame(origin.getsockname(), data)
        sender.sendto(packet, relay)
        received, source = origin.recvfrom(65535)
        assert source[0] == LOCAL and received == data
        if gateway:
            gateway.check_request(source, origin.getsockname())
        origin.sendto(data, source)
        assert sender.recvfrom(65535) == (packet, relay)


def sing_box_config(ready, nodes):
    listeners = [dict(tag="ready", type="socks", listen=LOCAL, listen_port=ready)]
    for node in nodes:
        kind = node["type"]
        listener = dict(tag=node["name"], listen=LOCAL, listen_port=node["port"])
        if kind == "ss":
            listener.update(type="shadowsocks", network="udp", method=node["cipher"],
                            password=node["password"])
        else:
            assert kind in ("vless", "vmess", "trojan", "hysteria2", "tuic")
            user = {key: node[key] for key in ("uuid", "password") if key in node}
            listener.update(type=kind, users=[dict(user, name="local")])
            if node.get("network") == "ws":
                listener["transport"] = dict(type="ws", path=node["ws-opts"]["path"])
            if node.get("sni"):
                tls = dict(enabled=True, certificate_path="identity.crt", key_path="identity.key")
                if kind in ("tuic", "hysteria2"):
                    tls["alpn"] = ["h3"]
                listener["tls"] = tls
        listeners.append(listener)
    return {
        "log": {"disabled": True},
        "inbounds": listeners,
        "outbounds": [{"type": "direct", "tag": "loopback"}],
        "route": {"rules": [
            {"network": "udp", "ip_cidr": ["127.0.0.1/32"], "action": "route", "outbound": "loopback"},
            {"action": "reject"},
        ]},
    }


def gateway_for(stack, reference, mihomo_direct):
    if reference == "mihomo" and not mihomo_direct:
        # Mihomo's direct UDP loop guard can mistake a matching local port
        # for a forwarding loop, even on Linux.
        # On Darwin we observed replies to the dual-stack wildcard socket
        # arriving on an IPv4 loopback socket with the same port.
        from udp_interop_fixture import ipv4_fixture
        return stack.enter_context(ipv4_fixture())


def start_peer(stack, directory, binary, cases, *, reference="mihomo", gateway=None):
    nodes, listeners = [], []
    with ExitStack() as reservations:
        def reserve():
            for _ in range(12):
                tcp = reservations.enter_context(socket.socket())
                bind_fixture(tcp)
                packets = reservations.enter_context(socket.socket(type=socket.SOCK_DGRAM))
                try:
                    packets.bind(tcp.getsockname())
                    return tcp.getsockname()[1]
                except OSError:
                    continue
            raise RuntimeError("could not reserve a loopback TCP/UDP port")

        ready = reserve()
        for name, listener, client in cases:
            if reference == "sing-box" and name.startswith("tuic4-"):
                print(f"skip {name} (sing-box has no TUIC 4 token listener)", flush=True)
                continue
            fields = {"name": name, "port": reserve(), "udp": True}
            listeners.append({**listener, **fields, "listen": LOCAL})
            nodes.append({**client, **fields, "server": LOCAL})
        if reference == "sing-box":
            (directory / "peer.json").write_text(json.dumps(sing_box_config(ready, nodes)))
            command = [binary, "run", "-c", "peer.json"]
        elif reference == "mihomo":
            outbound = gateway.proxy() if gateway else None
            egress = outbound["name"] if outbound else "DIRECT"
            config = {"mixed-port": ready, "allow-lan": False, "log-level": "silent",
                      "listeners": listeners, "mode": "rule", "dns": {"enable": False},
                      "geo-auto-update": False, "rules": [f"IP-CIDR,127.0.0.1/32,{egress},no-resolve",
                                                          "MATCH,REJECT"]}
            if outbound:
                config["proxies"] = [outbound]
            (directory / "config.yaml").write_text(json.dumps(config))
            command = [binary, "-d", directory]
        else:
            raise ValueError("unknown UDP reference program")
    peer = stack.enter_context(subprocess.Popen(
        command, cwd=directory, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))
    stack.callback(peer.kill)
    deadline = time.monotonic() + 8
    while peer.poll() is None and time.monotonic() < deadline:
        try:
            check_ready(ready, gateway)
            return peer, nodes
        except OSError:
            time.sleep(.02)
    raise RuntimeError(f"could not start local {reference} listeners")


def exchange(engine, node, online, gateway=None):
    name = node["name"]
    assert engine.api("/groups/Group/selection", "PUT", {"name": name})[0] == 204
    control, relay = associate(engine.proxy)
    with control, udp() as origin, udp() as sender:
        target = origin.getsockname()
        if not online:
            origin.settimeout(.12)
            sender.sendto(frame(target, b"offline"), relay)
            try:
                origin.recv(65535)
            except socket.timeout:
                return
            raise AssertionError("unavailable node was bypassed")
        for size in [1, 1200, 17, 512]:
            payload = secrets.token_bytes(size)
            sender.sendto(frame(target, payload), relay)
            try:
                data, indirect = origin.recvfrom(65535)
            except socket.timeout as error:
                raise TimeoutError(f"{size}-byte request lost") from error
            assert data == payload and indirect[0] == LOCAL
            if gateway:
                gateway.check_request(indirect, target)
            reply = secrets.token_bytes(size)
            origin.sendto(reply, indirect)
            try:
                response = sender.recvfrom(65535)
            except socket.timeout as error:
                raise TimeoutError(f"{size}-byte response lost") from error
            assert response == (frame(target, reply), relay)
        flows = json.loads(engine.api("/connections")[1])["connections"]
        assert any(f["chains"] == [name, "Group"] and f["metadata"]["network"] == "udp"
                   and f["upload"] >= 1730 for f in flows), "different node or missing data"


def run(core, binary, *, reference="mihomo", mihomo_direct=False):
    with ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory(dir="/tmp")))
        gateway = gateway_for(stack, reference, mihomo_direct)
        peer, nodes = start_peer(stack, root, binary, fixtures(), reference=reference, gateway=gateway)
        group = {"name": "Group", "type": "select", "proxies": [n["name"] for n in nodes]}
        engine = Engine(root, {"proxies": nodes, "proxy-groups": [group],
                               "rules": ["NETWORK,udp,Group", "MATCH,REJECT"]}, {})
        engine.command[0] = str(core)
        engine.start(stack)
        failed = []
        for online in [True, False]:
            if not online:
                peer.terminate()
                peer.wait(timeout=3)
            for node in nodes:
                try:
                    exchange(engine, node, online, gateway)
                except (AssertionError, OSError) as error:
                    failed.append(node["name"])
                    print("FAIL", node["name"], "online" if online else "offline", repr(error), flush=True)
                else:
                    print("ok", node["name"], "bidirectional" if online else "offline", flush=True)
        if failed:
            raise SystemExit(f"{len(failed)} checks failed")
    print(f"{len(nodes)} UDP configurations passed, including loss of peer")


def run_tls(binary, test_binary=None, *, reference="mihomo", mihomo_direct=False):
    with ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory(dir="/tmp")))
        openssl = os.environ.get("OPENSSL", "openssl")
        subprocess.run([openssl, "req", "-new", "-x509", "-nodes", "-days", "1", "-newkey", "ec",
                        "-pkeyopt", "ec_paramgen_curve:prime256v1", "-keyout", "identity.key",
                        "-out", "identity.crt", "-subj", "/CN=certificate.test",
                        "-addext", "subjectAltName=DNS:certificate.test",
                        "-addext", "basicConstraints=critical,CA:FALSE",
                        "-addext", "extendedKeyUsage=serverAuth"], cwd=root, check=True)
        subprocess.run([openssl, "x509", "-in", "identity.crt", "-outform", "DER",
                        "-out", "identity.der"], cwd=root, check=True)
        gateway = gateway_for(stack, reference, mihomo_direct)
        _, nodes = start_peer(stack, root, binary, tls_fixtures(), reference=reference, gateway=gateway)
        baseline = gateway.completed if gateway else 0
        (root / "nodes.json").write_text(json.dumps(nodes))
        test = "outbound::datagram::tests::udp_interop_with_local_certificates"
        command = (["cargo", "test", "--locked", "--bin", "fastway-core", test, "--"]
                   if test_binary is None else [test_binary.resolve(strict=True), test])
        result = subprocess.run([*command, "--ignored", "--exact", "--nocapture"],
                                cwd="Core" if test_binary is None else root,
                                env=dict(os.environ, FASTWAY_TEST_UDP_DIR=str(root)),
                                stdout=subprocess.PIPE, text=True)
        print(result.stdout, end="")
        result.check_returncode()
        assert "1 passed" in result.stdout
        if gateway:
            expected = sum(TUIC4_ECHOES if "token" in node else TLS_ECHOES for node in nodes)
            assert gateway.completed - baseline == expected, "unexpected IPv4 fixture packet count"
    print(f"{len(nodes)} TLS/QUIC configurations passed in the test build")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("run without -O to keep checks enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("core", type=Path)
    parser.add_argument("peer", type=Path, help="path to the external reference executable")
    parser.add_argument("--reference", choices=("mihomo", "sing-box"), default="mihomo",
                        help="sing-box checks 9 TLS/QUIC cases, Mihomo checks all 11")
    parser.add_argument("--mihomo-direct", action="store_true",
                        help="use the original Mihomo UDP sockets for diagnostics")
    parser.add_argument("--tls", action="store_true", help="also run a Rust test with a temporary TLS root")
    parser.add_argument("--tls-test-bin", type=Path,
                        help="run the TLS cases with a prebuilt Core test binary in a cross-build guest")
    args = parser.parse_args()
    run(args.core.resolve(), args.peer.resolve(), reference=args.reference, mihomo_direct=args.mihomo_direct)
    if args.tls or args.tls_test_bin:
        run_tls(args.peer.resolve(), args.tls_test_bin, reference=args.reference, mihomo_direct=args.mihomo_direct)
