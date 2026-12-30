"""Compare two releases in the disposable guest described by verify_private_udp.

Pass old-core old-server new-core new-server. Port 443 on the guest's synthetic
local address must be available to the test user. No host networking is needed.
"""
import argparse
import contextlib
import json
import os
from pathlib import Path
import socket
from statistics import median
import time
from concurrent.futures import ThreadPoolExecutor

from test_core import verify
from test_private_transports import API
from test_private_udp import PrivateUdpFixture
from test_udp import associate, frame, udp
from verify_private_udp import isolated_address


def check(actual, expected):
    if actual != expected:
        raise ValueError(f"unexpected {type(actual).__name__} value on gateway path")


def emit(**data):
    print(json.dumps(data), flush=True)


def launch(stack, core, server, allow=None, client_udp=False):
    fixture = PrivateUdpFixture()
    stack.callback(fixture.doCleanups)
    fixture.setUp()
    flags = [] if allow is None else ["--udp-ports", str(allow)]
    primary = fixture.gateway(*flags, executable=server)
    fixture.gateway("--hysteria2", *flags, executable=server, port=primary)
    auxiliary = fixture.gateway("--multi", *flags, executable=server)
    return fixture.engine(primary, enabled=client_udp, executable=core, network="h2",
                          options={"x-fastway-multi-port": auxiliary})


def api(engine, path=API, data=None):
    status, body = engine.api(path, "PUT" if data else "GET", data)
    check(status, 200)
    return json.loads(body)


def choose(engine, protocol):
    check(api(engine, data={"mode": "manual", "protocol": protocol})["selected"], protocol)


def route(engine, protocol, network):
    check(api(engine)["negotiated"], protocol)
    items = api(engine, "/connections")["connections"]
    paths = [x["chains"] for x in items if x["metadata"]["network"] == network]
    if not paths or any(path != ["Private", "Personal"] for path in paths):
        raise ValueError(f"unexpected {network} paths {paths}")


def transfer(sender, receiver, pool, payload, buf):
    view = memoryview(buf)
    start = time.perf_counter()
    sent = pool.submit(sender.sendall, payload)
    while view:
        n = receiver.recv_into(view)
        if not n:
            raise EOFError("short transfer")
        view = view[n:]
    sent.result(timeout=10)
    elapsed = time.perf_counter() - start
    check(buf, payload)
    return 8 * len(buf) / elapsed / 1e9


def tcp(engine, origin, protocol, bulk=None, verify_path=True):
    message = os.urandom(32)
    start = time.perf_counter()
    with verify.socks(engine.proxy, *origin.getsockname()) as client, origin.accept()[0] as target:
        target.settimeout(10)
        client.sendall(message)
        target.sendall(verify.receive(target, len(message)))
        check(verify.receive(client, len(message)), message)
        elapsed = (time.perf_counter() - start) * 1000
        if verify_path:
            route(engine, protocol, "tcp")
        if bulk:
            return (transfer(target, client, *bulk), transfer(client, target, *bulk))
        return elapsed


def rolling(args, origin, datagrams):
    for side, core, server, new_server in [
            ("old_core_new_server", args.before_core, args.after_server, True),
            ("new_core_old_server", args.after_core, args.before_server, False)]:
        with contextlib.ExitStack() as stack:
            allowed = datagrams.getsockname()[1] if new_server else None
            engine = launch(stack, core, server, allowed, client_udp=not new_server)
            rows = [row["id"] for row in api(engine)["rows"]]
            check(len(set(rows)), 21)
            with udp() as client:
                for name in rows:
                    choose(engine, name)
                    tcp(engine, origin, name)
                    control, relay = associate(engine.proxy)
                    with control:
                        client.sendto(frame(datagrams.getsockname(), b"disabled"), relay)
                        datagrams.settimeout(0.15)
                        try:
                            datagrams.recv(256)
                        except socket.timeout:
                            pass
                        else:
                            raise ValueError("incompatible peers forwarded UDP")
                    tcp(engine, origin, name)
                    emit(side=side, transport=name, tcp_ok=2, udp_blocked=1)


def datagram_echo(engine, origin, count, protocol):
    ctl, relay = associate(engine.proxy)
    with ctl, udp() as client:
        values = []
        origin.settimeout(5)
        source = None
        for seq in range(count + 1):
            data = seq.to_bytes(4, "big") + b"u" * 1196
            packet = frame(origin.getsockname(), data)
            start = time.perf_counter()
            client.sendto(packet, relay)
            payload, addr = origin.recvfrom(65535)
            check(payload, data)
            if source is not None:
                check(addr, source)
            source = addr
            origin.sendto(payload, addr)
            check(client.recvfrom(65535), (packet, relay))
            values.append((time.perf_counter() - start) * 1000)
            if not seq:
                route(engine, protocol, "udp")
        return values[0], median(values[1:])


def compare(args, origin, datagrams, session):
    with contextlib.ExitStack() as stack:
        pool = stack.enter_context(ThreadPoolExecutor(max_workers=1))
        payload = os.urandom(args.mib << 20)
        bulk = (pool, payload, bytearray(len(payload)))
        port = None if args.tcp_only else datagrams.getsockname()[1]
        pairs = [("before", args.before_core, args.before_server, None),
                 ("after", args.after_core, args.after_server, port)]
        engines = {side: launch(stack, core, server, allowed, allowed is not None)
                   for side, core, server, allowed in pairs[::1 if session % 2 == 0 else -1]}
        for name in args.protocol:
            for engine in engines.values():
                choose(engine, name)

            def measure_udp(index):
                first, warm = datagram_echo(engines["after"], datagrams, args.packets, name)
                emit(round=index, session=session, side="after", transport=name, udp_first_ms=first,
                     udp_echo_ms=warm, udp_echoes=args.packets, payload_bytes=1200, errors=0)

            for number in range(args.rounds + 1):
                for side in list(engines)[::1 if number % 2 else -1]:
                    engine = engines[side]
                    latencies = [tcp(engine, origin, name, verify_path=i == 0)
                                 for i in range(args.setups)]
                    down, up = tcp(engine, origin, name, bulk)
                    emit(round=number, session=session, side=side, transport=name,
                         setup_ms=median(latencies), setups=args.setups, download_gbps=down, upload_gbps=up,
                         bytes_each_way=len(payload), errors=0)
                if args.interleave_udp:
                    measure_udp(number)
            if not (args.interleave_udp or args.tcp_only):
                for number in range(args.rounds + 1):
                    measure_udp(number)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for side in ("before", "after"):
        for service in ("core", "server"):
            parser.add_argument(f"{side}_{service}", type=lambda p: Path(p).resolve(strict=True))
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--rolling", action="store_true")
    mode.add_argument("--tcp-only", action="store_true", help="keep UDP disabled on both peers")
    mode.add_argument("--interleave-udp", action="store_true",
                      help="also send UDP on the new pair after each TCP round")
    parser.add_argument("--sessions", type=int, default=1)
    parser.add_argument("--rounds", type=int, default=12)
    parser.add_argument("--setups", type=int, default=20)
    parser.add_argument("--packets", type=int, default=100)
    parser.add_argument("--mib", type=int, default=4)
    parser.add_argument("--protocol", nargs="+", default=["http1", "h2", "ssr", "hysteria2"])
    args = parser.parse_args()
    if not (1 <= args.sessions <= 32 and 1 <= args.rounds <= 100 and 1 <= args.setups <= 1000 and
            1 <= args.packets <= 5000 and 1 <= args.mib <= 64):
        parser.error("invalid sample or transfer size")
    if args.rolling and args.sessions != 1:
        parser.error("rolling mode uses one session for each upgrade order")
    address = isolated_address()
    with socket.socket() as origin, socket.socket(type=socket.SOCK_DGRAM) as datagrams:
        origin.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        origin.bind((address, 443))
        origin.listen()
        origin.settimeout(5)
        datagrams.bind((address, 0))
        if args.rolling:
            rolling(args, origin, datagrams)
        else:
            for session in range(args.sessions):
                compare(args, origin, datagrams, session)


if __name__ == "__main__":
    main()
