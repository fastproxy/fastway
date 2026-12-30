r"""Check public SSR TCP on loopback against external reference servers.

Run from the repository root with FASTWAY_CORE_EXECUTABLE set and pass the
paths to two checkouts of https://github.com/shadowsocksrr/shadowsocksr and
a Mihomo binary (tested with v1.19.34). The peers run as separate processes.

    python3 -B Tests/Integration/verify_ssr_interop.py \
        --legacy .build/early --modern .build/modern --mihomo .build/mihomo

Use a440a726f6d3a25fe2eeac94786580f462a314a7 for the four retired protocols
and b365980a82d7309f4ed368c6bd958ee080cdd37b for everything else except AEAD.
For --matrix or --fastway-legacy also install pycryptodomex==3.24.2. The reference adapter
supplies missing AEAD records and the modern peer's fastauth decoder for
retired protocols. See ssr_matrix_peer.py for the exact test boundary.
Use Python 3.11 with libsodium and OpenSSL 3 (default and legacy providers).
Ensure ctypes.util.find_library resolves both crypto and sodium. Replace
EVP_CIPHER_CTX_cleanup with EVP_CIPHER_CTX_reset in the older peer's
shadowsocks/crypto/openssl.py. For Python 3.10+ expose collections.abc.MutableMapping
as collections.MutableMapping in the older peer's shadowsocks/lru_cache.py.
In the modern peer's shadowsocks/obfsplugin/auth_chain.py initialize new_key_str
with b'' instead of '' so auth_chain_f accepts Python 3 bytes.
"""
import argparse
from contextlib import ExitStack
import ipaddress
import itertools
import json
from pathlib import Path
import secrets
import socket
import subprocess
import sys
import tempfile
from threading import Lock
import time

from test_core import Engine, verify
from test_ssr import CIPHERS, OBFS, PROTOCOLS

LOCAL = "127.0.0.1"
LEGACY = ("verify_simple", "auth_simple", "auth_sha1", "auth_sha1_v2")
AEAD = ("aes-128-gcm", "aes-192-gcm", "aes-256-gcm", "chacha20-ietf-poly1305",
        "xchacha20-ietf-poly1305")


def matrix():
    return itertools.product(CIPHERS, PROTOCOLS, OBFS)


def cases():
    for cipher in CIPHERS:
        yield cipher, "origin", "plain"
    for protocol in (*LEGACY, "auth_sha1_v4", "auth_aes128_md5", "auth_aes128_sha1"):
        yield "aes-128-cfb", protocol, "plain"
    for suffix in "abcdef":
        yield "none", "auth_chain_" + suffix, "plain"
    for obfs in ("http_simple", "http_post", "http_mix", "tls1.2_ticket_auth", "tls1.2_ticket_fastauth"):
        yield "aes-128-cfb", "origin", obfs
    yield "aes-256-ctr", "auth_aes128_sha1", "http_post"
    yield "none", "auth_chain_a", "tls1.2_ticket_auth"
    for method in ("none", "table", "rc4"):
        for name in ("http_simple", "http_post", "http_mix"):
            yield method, "origin", name


def fastway_simple_cases():
    return itertools.product(CIPHERS, ("verify_simple", "auth_simple"), OBFS, ("fastway-legacy",))


def option_cases():
    for cipher in ("none", "aes-128-cfb"):
        yield cipher, "auth_chain_f", "plain", "interval"
    for protocol in PROTOCOLS:
        if not protocol.startswith(("auth_aes128_", "auth_chain_")):
            continue
        yield "aes-128-cfb", protocol, "plain", "user"
    for mode in OBFS[1:]:
        yield "aes-128-cfb", "origin", mode, "hosts"
        if mode.startswith("http"):
            yield "aes-128-cfb", "auth_aes128_sha1", mode, "headers"


def start_peer(stack, root, args, cipher, protocol, obfs, example=None, *, client_limit=64):
    for _ in range(12):
        with socket.socket() as tcp, socket.socket(type=socket.SOCK_DGRAM) as udp:
            tcp.bind((LOCAL, 0))
            try:
                udp.bind(tcp.getsockname())
            except OSError:
                continue
            port = tcp.getsockname()[1]
            break
    else:
        raise RuntimeError("could not reserve a loopback TCP/UDP port")
    password = secrets.token_hex(16)
    node = {"name": "peer", "type": "ssr", "server": LOCAL, "port": port,
            "cipher": cipher, "password": password, "protocol": protocol, "obfs": obfs}
    if cipher in AEAD and (protocol, obfs) == ("origin", "plain"):
        # SSR origin/plain uses the standard Shadowsocks wire format.
        listener = {"type": "shadowsocks", "name": "peer", "listen": LOCAL, "port": port,
                    "cipher": cipher, "password": password}
        config = {"allow-lan": False, "mode": "rule", "log-level": "silent",
                  "dns": {"enable": False}, "geo-auto-update": False, "listeners": [listener],
                  "rules": ["IP-CIDR,127.0.0.1/32,DIRECT,no-resolve", "MATCH,REJECT"]}
        (root / "config.yaml").write_text(json.dumps(config))
        command = [args.mihomo.resolve(), "-d", root]
    else:
        peer = args.legacy if protocol in LEGACY else args.modern
        # The strict http_simple listener accepts GET and POST and rejects plain TCP.
        transport = "http_simple" if obfs.startswith("http_") else obfs
        config = {"server": LOCAL, "server_port": port, "method": cipher, "password": password,
                  "protocol": protocol, "obfs": transport}
        if protocol != "origin" and client_limit != 64:
            config["protocol_param"] = str(client_limit)
        if protocol != "origin" and obfs != "plain":
            user = "42:" + secrets.token_hex(12)
            config.update(protocol_param=f"{client_limit}#{user}", obfs_param="fixture.test")
            node.update({"protocol-param": user, "obfs-param": "fixture.test"})
        if example == "interval":
            config["protocol_param"] = f"{client_limit}#7200"
            node["protocol-param"] = "#7200"
        elif example == "hosts":
            config["obfs_param"] = "first.test,second.test"
            node["obfs-param"] = "first.test, second.test"
        elif example == "headers":
            config["obfs_param"] = "first.test,second.test"
            node["obfs-param"] = "first.test,second.test#X-Example: One\\nX-Other: Two"
        elif example == "user":
            user = "424242:" + secrets.token_hex(12)
            config["protocol_param"] = f"{client_limit}#{user}"
            node["protocol-param"] = user
        elif example == "fastway-legacy":
            config["protocol_param"] = example
            node["protocol-param"] = example
        elif example is not None:
            raise ValueError("unknown option fixture")
        (root / "peer.json").write_text(json.dumps(config))
        blocked = ipaddress.ip_network("0.0.0.0/0").address_exclude(ipaddress.ip_network(LOCAL))
        command = [sys.executable, "-B"]
        if (example == "fastway-legacy" or cipher in AEAD
                or (protocol in LEGACY and obfs == "tls1.2_ticket_fastauth")):
            command.extend([Path(__file__).resolve().with_name("ssr_matrix_peer.py"), args.modern.resolve()])
        command.extend([(peer / "shadowsocks/server.py").resolve(),
                        "--forbidden-ip", "::/0," + ",".join(map(str, blocked)), "-c", "peer.json"])
        (root / "dns.conf").write_text(f"{LOCAL} {port}\n")
    proc = stack.enter_context(subprocess.Popen(
        command, cwd=root, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))
    stack.callback(proc.kill)
    deadline = time.monotonic() + 5
    while proc.poll() is None and time.monotonic() < deadline:
        try:
            with socket.create_connection((LOCAL, port), .2):
                return node
        except OSError:
            time.sleep(.02)
    raise RuntimeError(f"reference server did not start (exit {proc.poll()})")


# The peer chooses a port before its separate process can bind it. During
# that handoff a second case could take the port and answer the readiness
# probe. Only protect listener setup. All traffic can still run in parallel.
_listener_setup = Lock()


def start_case(stack, args, case):
    root = Path(stack.enter_context(tempfile.TemporaryDirectory(dir="/tmp")))
    listener = stack.enter_context(socket.socket())
    listener.bind((LOCAL, 0))
    listener.listen()
    listener.settimeout(3)
    node = start_peer(stack, root, args, *case)
    group = {"name": "Group", "type": "select", "proxies": ["peer"]}
    engine = Engine(root, {"proxies": [node], "proxy-groups": [group], "rules": ["MATCH,Group"]}, {})
    try:
        engine.start(stack)
    except json.JSONDecodeError as error:
        raise RuntimeError("core rejected the profile or failed to start") from error
    return engine, listener


def exchange(args, case):
    with ExitStack() as stack:
        with _listener_setup:
            engine, listener = start_case(stack, args, case)
        client = stack.enter_context(verify.socks(engine.proxy, *listener.getsockname()))
        client.settimeout(3)
        client.sendall(b"hello")
        try:
            origin = stack.enter_context(listener.accept()[0])
        except socket.timeout as error:
            raise TimeoutError("peer did not connect to origin") from error
        origin.settimeout(3)
        assert verify.receive(origin, 5) == b"hello", "initial request changed"
        for size in (1, 32771, 17):
            reply, request = secrets.token_bytes(size), secrets.token_bytes(size)
            origin.sendall(reply)
            assert verify.receive(client, size) == reply, "response changed"
            client.sendall(request)
            assert verify.receive(origin, size) == request, "request changed"
        flows = json.loads(engine.api("/connections")[1])["connections"]
        assert any(f["chains"] == ["peer", "Group"] for f in flows), "SSR route was bypassed"


if __name__ == "__main__":
    if not __debug__:
        sys.exit("run without Python optimization so payload assertions are enabled")
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--legacy", type=Path, required=True)
    parser.add_argument("--modern", type=Path, required=True)
    parser.add_argument("--mihomo", type=Path, required=True)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--parameters", action="store_true", help="check extra user, interval, host and header settings")
    mode.add_argument("--matrix", action="store_true", help="all 2352 combinations, including the test adapters")
    mode.add_argument("--fastway-legacy", action="store_true", help="336 additional simple layouts with the test adapter")
    args = parser.parse_args()
    failures = 0
    if args.fastway_legacy:
        selected = fastway_simple_cases
    elif args.matrix:
        selected = matrix
    else:
        selected = option_cases if args.parameters else cases
    for total, case in enumerate(selected(), 1):
        try:
            exchange(args, case)
        except (AssertionError, OSError, ValueError, RuntimeError) as error:
            print("FAIL", *case, repr(error), flush=True)
            failures += 1
        else:
            print("ok", *case, flush=True)
    print(f"{total - failures}/{total} SSR cases passed")
    if failures:
        sys.exit(1)
