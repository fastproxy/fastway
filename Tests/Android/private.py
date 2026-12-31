"""Pair a test APK on a fresh, isolated English AOSP ARM64 emulator, API 33–37.

Use an unlocked disposable phone with empty Downloads. The test approves VPN
and notification dialogs, routes traffic to a loopback fixture and uninstalls
the app. Discard the AVD afterwards. Set ANDROID_HOME and use Python with
TLS 1.3 and h2==4.3.0. Run from the repository root after building the APK.

(cd Server && cargo build --release --locked)
python3 -B Tests/Android/private.py --serial emulator-5554 \
    --apk Android/app/build/outputs/apk/debug/app-debug.apk
"""

import argparse
from contextlib import ExitStack
from pathlib import Path
import re
from socketserver import BaseRequestHandler, ThreadingTCPServer
import ssl
from tempfile import TemporaryDirectory

import h2.config
import h2.connection
import h2.events
import h2.exceptions

from emulator import DOCUMENTS, DOMAIN, DOWNLOADS, LOCAL, Emulator, check_downloads, clean_on_exit, downloads, run, serve

SERVER = Path("Server/target/release/fastway-server")
TARGET = f"{DOMAIN}:443".encode()
PAYLOAD = b"fixture\n"


class Gateway(BaseRequestHandler):
    """Only answer the synthetic CONNECT. Never resolve or dial a destination."""

    def handle(self):
        self.request.settimeout(60)
        try:
            with self.server.tls.wrap_socket(self.request, server_side=True) as stream:
                protocol = stream.selected_alpn_protocol()
                if protocol == "h2":
                    self.http2(stream)
                elif protocol == "http/1.1":
                    self.http1(stream)
        except (OSError, h2.exceptions.StreamClosedError):
            pass  # Android can cancel background connections at any time.

    @staticmethod
    def http1(stream):
        with stream.makefile("rb") as reader:
            if reader.readline(2048) != b"CONNECT " + TARGET + b" HTTP/1.1\r\n":
                stream.sendall(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n")
                return
            for _ in range(32):
                if reader.readline(2048) == b"\r\n":
                    stream.sendall(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    if reader.readline(32) == PAYLOAD:
                        stream.sendall(b"paired HTTP/1.1\n")
                        stream.unwrap()
                    return

    @staticmethod
    def http2(stream):
        config = h2.config.H2Configuration(client_side=False, validate_inbound_headers=False)
        conn = h2.connection.H2Connection(config=config)
        conn.initiate_connection()
        stream.sendall(conn.data_to_send())
        pending = {}
        while data := stream.recv(32768):
            for event in conn.receive_data(data):
                if isinstance(event, h2.events.RequestReceived):
                    fields = dict(event.headers)
                    if fields.get(b":method") == b"CONNECT" and fields.get(b":authority") == TARGET:
                        pending[event.stream_id] = b""
                        conn.send_headers(event.stream_id, [(":status", "200")])
                    else:
                        conn.send_headers(event.stream_id, [(":status", "403")], end_stream=True)
                elif isinstance(event, h2.events.DataReceived):
                    conn.acknowledge_received_data(event.flow_controlled_length, event.stream_id)
                    if event.stream_id in pending:
                        body = pending.pop(event.stream_id) + event.data
                        if body == PAYLOAD:
                            conn.send_data(event.stream_id, b"paired HTTP/2\n", end_stream=True)
                        elif PAYLOAD.startswith(body):
                            pending[event.stream_id] = body
                elif isinstance(event, (h2.events.StreamEnded, h2.events.StreamReset)):
                    pending.pop(event.stream_id, None)
                elif isinstance(event, h2.events.ConnectionTerminated):
                    return
            stream.sendall(conn.data_to_send())


def pair(device, stack):
    root = Path(stack.enter_context(TemporaryDirectory()))
    device.tap("配对私人网关")
    device.tap("导出证书请求")
    downloads(device)
    device.find(r"client\.csr", package=DOCUMENTS)
    device.tap("(?i:save)", package=DOCUMENTS)
    device.find("导出证书请求")
    csr = root / "client.csr"
    device.adb("pull", f"{DOWNLOADS}/client.csr", csr)
    clean_on_exit(device, stack, csr)
    pair = root / "pair"
    run(SERVER, "identity", "issue", "--ip", LOCAL, "--client-csr", csr, "--out", pair)

    certs = pair / "server"
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.minimum_version = ssl.TLSVersion.TLSv1_3
    tls.verify_mode = ssl.CERT_REQUIRED
    tls.load_cert_chain(certs / "server.crt", certs / "server.key")
    tls.load_verify_locations(certs / "client-ca.crt")
    tls.set_alpn_protocols(["h2", "http/1.1"])
    gateway = serve(stack, ThreadingTCPServer, Gateway, tls=tls, daemon_threads=True)
    port = device.reverse(stack, gateway)
    device.tap("服务器 IPv4 地址")
    device.shell(f"input text {LOCAL}")
    device.tap("443")
    device.shell(f"input keyevent MOVE_END DEL DEL DEL && input text {port}")
    if device.shell("dumpsys input_method | grep 'mInputShown=true' || true"):
        device.shell("input keyevent BACK")

    for name in ("client.crt", "server-ca.crt"):
        public = pair / "client" / name
        path = f"{DOWNLOADS}/{name}"
        device.shell(f"test ! -e {path}")
        device.adb("push", public, path)
        clean_on_exit(device, stack, public)
        label = re.escape(name)
        device.tap(f"选择 {label}")
        downloads(device)
        device.tap(label, package=DOCUMENTS)
        device.find(f"更换 {label}")
    device.tap("验证并保存")
    device.find(re.escape(f"{LOCAL}:{port}"))
    print("Paired the Android CSR with a temporary loopback gateway", flush=True)


def exercise(device, stack):
    if not SERVER.is_file() or not ssl.HAS_TLSv1_3:
        raise SystemExit("Build fastway-server in release mode and use Python with TLS 1.3")
    check_downloads(device)
    device.install(stack)
    pair(device, stack)
    device.connect_first_time()
    device.send(DOMAIN, "paired HTTP/2")
    print("Mutual TLS 1.3 returned the HTTP/2 payload", flush=True)

    device.tap("私人")
    device.tap("切换协议")
    device.tap("手动指定")
    device.tap(r"HTTP/1\.1 CONNECT")
    device.tap("应用设置")
    device.find(r"新连接\s+·\s+手动指定")
    device.send(DOMAIN, "paired HTTP/1.1")
    device.disconnect()
    print("Manual HTTP/1.1 returned the payload and TUN was removed", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial", required=True)
    parser.add_argument("--apk", type=Path, required=True)
    args = parser.parse_args()
    with ExitStack() as cleanup:
        exercise(Emulator(args.serial, args.apk), cleanup)
