#!/usr/bin/env python3
"""Exercise the local listeners, provider and policy APIs without internet access."""
import argparse
import contextlib
import http.client
import http.server
import json
import os
import pathlib
import secrets
import socket
import socketserver
import statistics
import struct
import subprocess
import tempfile
import threading
import time
import urllib.parse


@contextlib.contextmanager
def listening(server_type, handler):
    with server_type(("127.0.0.1", 0), handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


def receive(sock, size):
    result = bytearray()
    while len(result) < size:
        chunk = sock.recv(size - len(result))
        assert chunk, "unexpected end of stream"
        result.extend(chunk)
    return bytes(result)


def dial(port):
    return socket.create_connection(("127.0.0.1", port), timeout=8)


def socks(port, host, destination_port):
    sock = dial(port)
    try:
        sock.sendall(b"\x05\x01\x00")
        assert receive(sock, 2) == b"\x05\x00"
        address = host.encode()
        sock.sendall(b"\x05\x01\x00\x03" + bytes([len(address)]) + address + struct.pack("!H", destination_port))
        assert receive(sock, 10)[:2] == b"\x05\x00"
        return sock
    except BaseException:
        sock.close()
        raise


def connect(port, authority):
    sock = dial(port)
    try:
        sock.sendall(f"CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n".encode())
        return sock, read_header(sock)
    except BaseException:
        sock.close()
        raise


def read_header(sock):
    result = bytearray()
    while not result.endswith(b"\r\n\r\n"):
        assert len(result) < 8192
        result.extend(receive(sock, 1))
    return result.decode("ascii")


class Upstream(socketserver.StreamRequestHandler):
    def handle(self):
        fields = self.rfile.readline(2048).split()
        if len(fields) != 3 or fields[0] != b"CONNECT":
            return
        while self.rfile.readline(4096) not in (b"\r\n", b""):
            pass
        if fields[1] != b"api.openai.test:443":
            return
        self.wfile.write(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        payload = self.rfile.read(len(b"policy-test"))
        self.wfile.write(b"proxied:" + payload)


class Origin(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/subscription":
            self.server.subscription_requests += 1
            body = json.dumps({"proxies": [{
                "name": "OpenAI 虚拟节点", "type": "http",
                "server": "127.0.0.1", "port": self.server.upstream_port,
            }, {
                "name": "不纳入分流", "type": "http",
                "server": "127.0.0.1", "port": self.server.upstream_port,
            }]}).encode()
            self.send_response(200)
            self.send_header("Subscription-Userinfo",
                             f"upload=30; download={self.server.subscription_requests}; total=1024; expire=0")
        else:
            body = b"fastway HTTP origin"
            self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


class Transfer(socketserver.BaseRequestHandler):
    block = b"x" * (256 * 1024)

    def handle(self):
        size = struct.unpack("!Q", receive(self.request, 8))[0]
        assert size % len(self.block) == 0
        try:
            for _ in range(size // len(self.block)):
                self.request.sendall(self.block)
        except (BrokenPipeError, ConnectionResetError):
            pass


class Echo(socketserver.BaseRequestHandler):
    def handle(self):
        try:
            while data := self.request.recv(64 * 1024):
                self.request.sendall(data)
            self.request.shutdown(socket.SHUT_WR)
        except (BrokenPipeError, ConnectionResetError, OSError):
            pass


def verify_duplex(proxy_port, origin_port, socket_path, process):
    fd_path = pathlib.Path(f"/proc/{process.pid}/fd")
    initial_fds = len(list(fd_path.iterdir())) if fd_path.exists() else None
    payload = os.urandom(2 * 1024 * 1024)
    for _ in range(5):
        with socks(proxy_port, "127.0.0.1", origin_port) as sock:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 32 * 1024)
            errors = []
            def send():
                try:
                    sock.sendall(payload)
                    sock.shutdown(socket.SHUT_WR)
                except BaseException as error:
                    errors.append(error)
            writer = threading.Thread(target=send, daemon=True)
            writer.start()
            time.sleep(0.05)  # Exercise backpressure before draining echoed data.
            assert receive(sock, len(payload)) == payload
            assert sock.recv(1) == b"", "half-close was not propagated"
            writer.join(timeout=8)
            assert not writer.is_alive() and not errors
    with socks(proxy_port, "127.0.0.1", origin_port) as sock:
        sock.sendall(b"cancel-direct")
        assert receive(sock, 13) == b"cancel-direct"
        _, body = unix_http(socket_path, "/connections")
        connection = next(row for row in json.loads(body)["connections"]
                          if row["metadata"]["destinationPort"] == str(origin_port))
        assert unix_http(socket_path, "/connections/" + connection["id"], "DELETE")[0] == 204
        assert sock.recv(1) == b""
    if initial_fds is not None:
        deadline = time.monotonic() + 3
        while len(list(fd_path.iterdir())) > initial_fds and time.monotonic() < deadline:
            time.sleep(0.05)
        assert len(list(fd_path.iterdir())) <= initial_fds, "relay leaked file descriptors"
    print("PASS duplex payload integrity, backpressure, half-close, direct-flow cancellation and descriptor cleanup")


def local_http(port, path, method="GET", token=None, body=None):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=12)
    try:
        headers = {}
        if token:
            headers["Authorization"] = "Bearer " + token
        if body is not None:
            headers["Content-Type"] = "application/json"
            body = json.dumps(body)
        conn.request(method, path, body, headers)
        reply = conn.getresponse()
        return reply.status, reply.read()
    finally:
        conn.close()


class UnixHTTPConnection(http.client.HTTPConnection):
    def __init__(self, path):
        super().__init__("localhost", timeout=12)
        self.path = str(path)

    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.settimeout(self.timeout)
        self.sock.connect(self.path)


def unix_http(socket_path, path, method="GET", body=None):
    with contextlib.closing(UnixHTTPConnection(socket_path)) as conn:
        headers = {}
        if body is not None:
            headers["Content-Type"] = "application/json"
            body = json.dumps(body)
        conn.request(method, path, body, headers)
        response = conn.getresponse()
        return response.status, response.read()


def verify_monitor(socket_path, proxy_port, profile, group):
    assert unix_http(socket_path, "/configs")[0] == 200
    status, body = unix_http(socket_path, "/rules")
    assert status == 200
    rules = json.loads(body)["rules"]
    assert rules[0]["proxy"] == group and rules[0]["type"] == "AND"
    status, body = unix_http(socket_path, "/providers/proxies/local")
    assert status == 200 and json.loads(body)["subscriptionInfo"]["Total"] == 1024
    encoded_group = urllib.parse.quote(group, safe="")
    status, body = unix_http(socket_path, "/proxies/" + encoded_group)
    assert status == 200 and "OpenAI 虚拟节点" in json.loads(body)["all"]
    assert unix_http(socket_path, "/proxies/GLOBAL", "PUT", {"name": group})[0] == 204

    sock, first = connect(proxy_port, "api.openai.test:443")
    with sock:
        assert "200 OK" in first
        deadline = time.monotonic() + 3
        active = None
        while time.monotonic() < deadline:
            status, body = unix_http(socket_path, "/connections")
            assert status == 200
            active = next((row for row in json.loads(body)["connections"]
                           if row["metadata"]["host"] == "api.openai.test"), None)
            if active:
                break
            time.sleep(0.025)
        assert active and active["rule"] == "AND" and group in active["chains"]
        assert unix_http(socket_path, "/connections/" + active["id"], "DELETE")[0] == 204
        assert sock.recv(1) == b""

    changed = {**profile, "rules": ["DOMAIN,api.openai.test,REJECT", *profile["rules"]]}
    status, _ = unix_http(socket_path, "/configs", "PUT", {"payload": json.dumps(changed)})
    assert status == 204
    sock, response = connect(proxy_port, "api.openai.test:443")
    sock.close()
    assert "403 Forbidden" in response
    assert unix_http(socket_path, "/configs", "PUT", {"payload": json.dumps(profile)})[0] == 204


def transfer(get_socket, size):
    start = time.perf_counter()
    with get_socket() as sock:
        sock.sendall(struct.pack("!Q", size))
        remaining = size
        while remaining:
            count = len(sock.recv(min(remaining, 256 * 1024)))
            assert count, "short transfer"
            remaining -= count
    return size * 8 / (time.perf_counter() - start) / 1e9


def benchmark(proxy_port, origin_port, reference_port=None):
    size = 128 * 1024 * 1024
    targets = [
        ("direct TCP", lambda: dial(origin_port)),
        ("Fastway SOCKS5", lambda: socks(proxy_port, "127.0.0.1", origin_port)),
    ]
    if reference_port is not None:
        targets.append(("reference SOCKS5", lambda: socks(reference_port, "127.0.0.1", origin_port)))
    samples = {name: [] for name, _ in targets}
    for _ in range(5):
        for name, connect_socket in targets:
            samples[name].append(transfer(connect_socket, size))
    for name, values in samples.items():
        print(f"{name}: {statistics.median(values):.2f} Gbit/s median, 5 × 128 MiB loopback")


def run(engine, measure, reference_port, buffer_size, verify_refresh):
    with (
        tempfile.TemporaryDirectory() as folder,
        listening(socketserver.ThreadingTCPServer, Upstream) as upstream,
        listening(http.server.ThreadingHTTPServer, Origin) as origin,
        listening(socketserver.ThreadingTCPServer, Transfer) as transfer_server,
        listening(socketserver.ThreadingTCPServer, Echo) as echo_server,
    ):
        origin.upstream_port = upstream.server_address[1]
        origin.subscription_requests = 0
        origin_port = origin.server_address[1]
        transfer_port = transfer_server.server_address[1]
        profile_path = pathlib.Path(folder) / "profile.json"
        group = "域名策略 · OpenAI / Codex"
        profile = {
            "proxy-providers": {"local": {
                "type": "http", "url": f"http://127.0.0.1:{origin_port}/subscription",
                "interval": 60 if verify_refresh else 3600,
            }},
            "proxy-groups": [{
                "name": group, "type": "url-test", "use": ["local"],
                "exclude-filter": "^(?:不纳入|(?i:denied))",
                "empty-fallback": "REJECT",
            }],
            "rules": [
                f"AND,((DOMAIN-SUFFIX,openai.test),(NETWORK,tcp)),{group}",
                "DOMAIN-SUFFIX,blocked.test,REJECT",
                "IP-CIDR,127.0.0.0/8,DIRECT,no-resolve",
                "MATCH,REJECT",
            ],
        }
        profile_path.write_text(json.dumps(profile), encoding="utf-8")
        token = secrets.token_hex(32)
        subprocess.run([engine, "--config", str(profile_path), "--check"], check=True)
        command = [engine, "--config", str(profile_path), "--proxy-port", "0", "--control-port", "0",
                   "--control-socket", str(pathlib.Path(folder) / "control.sock"), "--supervised"]
        if buffer_size is not None:
            command.extend(["--relay-buffer-kib", str(buffer_size)])
        process = subprocess.Popen(
            command,
            env={**os.environ, "FASTWAY_CONTROL_TOKEN": token},
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
        )
        try:
            ports = json.loads(process.stdout.readline())
            proxy_port, control_port = ports["proxyPort"], ports["controlPort"]
            assert local_http(control_port, "/status")[0] == 401
            assert local_http(control_port, "/status", token=token)[0] == 200

            unix_sock = socket.socket(socket.AF_UNIX)
            with unix_sock:
                unix_sock.connect(str(pathlib.Path(folder) / "control.sock"))
                unix_sock.sendall(b"GET /version HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                assert "200 OK" in read_header(unix_sock)

            def snapshot():
                status, body = local_http(control_port, "/status", token=token)
                assert status == 200
                return json.loads(body)

            initial = snapshot()
            assert initial["rules"] == profile["rules"]
            assert initial["groups"][0]["name"] == group
            assert [node["name"] for node in initial["groups"][0]["nodes"]] == ["OpenAI 虚拟节点"]
            assert initial["providers"][0]["usage"]["Total"] == 1024
            path = "/groups/" + urllib.parse.quote(group, safe="") + "/selection"
            assert local_http(control_port, path, "PUT", token, {"name": "OpenAI 虚拟节点"})[0] == 204
            assert snapshot()["groups"][0]["fixed"] == "OpenAI 虚拟节点"
            with contextlib.closing(connect(proxy_port, "api.openai.test:443")[0]) as sock:
                sock.sendall(b"policy-test")
                assert receive(sock, len(b"proxied:policy-test")) == b"proxied:policy-test"
            assert local_http(control_port, path, "DELETE", token)[0] == 204
            assert snapshot()["groups"][0]["fixed"] is None
            assert local_http(control_port, "/subscriptions/local", "PUT", token)[0] == 204
            verify_monitor(pathlib.Path(folder) / "control.sock", proxy_port, profile, group)

            sock, response = connect(proxy_port, "blocked.test:443")
            sock.close()
            assert "403 Forbidden" in response
            assert local_http(proxy_port, f"http://127.0.0.1:{origin_port}/sample") == (200, b"fastway HTTP origin")
            with socks(proxy_port, "127.0.0.1", transfer_port) as sock:
                sock.sendall(struct.pack("!Q", 256 * 1024))
                assert receive(sock, 256 * 1024) == Transfer.block
            assert snapshot()["downloadTotal"] >= 256 * 1024
            verify_duplex(proxy_port, echo_server.server_address[1], pathlib.Path(folder) / "control.sock", process)
            assert local_http(control_port, "/mode", "PATCH", token, {"mode": "direct"})[0] == 204
            assert snapshot()["mode"] == "direct"
            if measure:
                benchmark(proxy_port, transfer_port, reference_port)

            if verify_refresh:
                def download():
                    return snapshot()["providers"][0]["usage"]["Download"]

                prior = download()
                deadline = time.monotonic() + 67
                while download() == prior and time.monotonic() < deadline:
                    time.sleep(0.2)
                assert download() > prior, "scheduled refresh did not publish updated subscription usage"
                print("PASS automatic subscription refresh after 60 seconds")

            process.stdin.close()
            assert process.wait(timeout=8) == 0
            assert not (pathlib.Path(folder) / "control.sock").exists()
            try:
                socket_pair = dial(proxy_port)
            except ConnectionRefusedError:
                pass
            else:
                socket_pair.close()
                raise AssertionError("proxy listener remained open after parent disconnected")
            print("PASS HTTP, CONNECT, SOCKS5, policy/filter selection, subscription, network monitor RPC, reload, connections and shutdown")
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=8)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("engine")
    parser.add_argument("--benchmark", action="store_true")
    parser.add_argument("--reference-proxy", type=int)
    parser.add_argument("--relay-buffer-kib", type=int)
    parser.add_argument("--verify-refresh", action="store_true")
    options = parser.parse_args()
    run(options.engine, options.benchmark, options.reference_proxy, options.relay_buffer_kib, options.verify_refresh)
