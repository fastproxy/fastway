"""Exercise a test APK on a fresh, unlocked English AOSP ARM64 phone emulator.

Set ANDROID_HOME. Run from the repository root, for example
python3 -B Tests/Android/subscription.py --serial emulator-5554 \
    --apk Android/app/build/outputs/apk/debug/app-debug.apk

Use a disposable, isolated AVD. The test approves the system VPN and notification
dialogs, routes device traffic through test peers, and uninstalls its app on exit.
"""

import argparse
from contextlib import ExitStack
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import socket
from socketserver import BaseRequestHandler, StreamRequestHandler, ThreadingTCPServer, UDPServer
import struct
import threading
import time

from emulator import DOMAIN, LOCAL, PACKAGE, Emulator, serve

HOST = "10.0.2.2"  # Android Emulator alias for the host's loopback interface.
IP = "192.0.2.1"
LOOKALIKE = "img.wechat.com.example"
DOMESTIC = "国内 IP 和部分微信域名通过本机网络直连"


class Fixture(BaseHTTPRequestHandler):
    timeout = 5

    def log_message(self, *args):
        pass

    def do_GET(self):
        if not self.server.subscription or self.path != "/x":
            self.send_error(404)
            return
        nodes = self.server.nodes
        if not nodes:
            self.server.bad_refresh.set()
        body = json.dumps({"proxies": nodes}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/yaml")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Subscription-Userinfo", "upload=3000000000; download=14500000000; total=100000000000")
        self.end_headers()
        self.wfile.write(body)

    def do_CONNECT(self):
        if self.server.subscription or self.path not in (f"{DOMAIN}:443", f"{IP}:443", f"{LOOKALIKE}:443"):
            self.send_error(502)
            return
        self.server.calls.append((self.server.node, self.path))
        self.send_response_only(200)
        self.end_headers()
        payload = self.rfile.readline(32)
        if payload == b"cancel\n":
            self.wfile.write(b"started\n")
            if not self.rfile.read(1):
                self.server.released.set()
        elif payload == b"fixture\n":
            self.wfile.write(f"{self.server.node} {self.path}\n".encode())


class Associate(StreamRequestHandler):
    timeout = 20

    def handle(self):
        if self.rfile.read(3) != b"\x05\x01\x00":
            return
        self.wfile.write(b"\x05\x00")
        hello = self.rfile.read(4)
        if hello[:3] != b"\x05\x03\x00" or hello[3:] not in (b"\x01", b"\x04"):
            return
        self.rfile.read(6 if hello[3] == 1 else 18)
        self.wfile.write(b"\x05\x00\x00\x01" + socket.inet_aton(HOST) + struct.pack("!H", self.server.udp))
        self.rfile.read(1)  # Lifetime of the SOCKS5 UDP association.


class Datagram(BaseRequestHandler):
    def handle(self):
        data, sock = self.request
        header = b"\0\0\0\x01" + socket.inet_aton(IP) + struct.pack("!H", 5010)
        if data == header + b"fixture\n":
            sock.sendto(header + b"UDP received\n", self.client_address)


def wait_for_notification(device, text):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        line = device.shell(f"""
            key=$(cmd notification list | grep -F '|{PACKAGE}|1|' | head -1)
            if [ -n "$key" ]; then cmd notification get "$key" | grep 'android.text=' || true; fi
        """)
        if text in line:
            return
        time.sleep(0.25)
    raise AssertionError(f"VPN notification did not show {text}")


def check_tile_coverage(device, stack):
    component = f"{PACKAGE}/.VpnTileService"
    device.tap("设置")
    device.tap("选择应用")
    device.tap("仅选中")
    device.tap("搜索应用名称或包名")
    device.shell("input text com.android.settings")
    device.tap(r".+，com\.android\.settings")
    device.tap("保存")
    selection = "仅接管 1 个应用"
    device.find(selection)
    device.shell(f"cmd statusbar add-tile {component}")
    stack.callback(device.shell, f"cmd statusbar remove-tile {component}")

    def toggle(active):
        device.shell("cmd statusbar expand-settings")
        try:
            time.sleep(1.5)
            device.shell(f"cmd statusbar click-tile {component}")
            deadline = time.monotonic() + 12
            while time.monotonic() < deadline:
                if ("tun0:" in device.shell("ip addr show")) == active:
                    return
                time.sleep(.2)
            raise AssertionError("Quick Settings did not toggle the VPN")
        finally:
            device.shell("cmd statusbar collapse")

    toggle(True)
    wait_for_notification(device, "↓ 下载")
    device.tap("概览")
    device.find("断开")
    size = device.shell("wm size").split()[-1]
    width, height = map(int, size.split("x"))
    x = width // 2
    device.shell(f"input swipe {x} {height * 4 // 5} {x} {height // 5} 400")
    coverage = device.find("系统 VPN .*")
    if selection not in coverage.get("text", ""):
        raise AssertionError("Overview still shows the previous VPN app selection")
    device.tap("设置")
    toggle(False)
    device.find(selection)
    print("Quick Settings started and stopped VPN with the updated app selection", flush=True)


def exercise(device, stack, check_tile=False):
    calls = []
    released = threading.Event()
    nodes = []
    for name in ("Alpha", "Bravo"):
        peer = serve(stack, ThreadingHTTPServer, Fixture, subscription=False,
                     node=name, calls=calls, released=released)
        nodes.append(dict(name=name, type="http", server=LOCAL, port=device.reverse(stack, peer)))
    source = serve(stack, ThreadingHTTPServer, Fixture, subscription=True, nodes=nodes, bad_refresh=threading.Event())
    port = device.reverse(stack, source)
    device.install(stack)
    device.tap("添加订阅")
    device.tap("订阅地址", password=True)
    device.shell(f"input text http://{LOCAL}:{port}/x")
    device.tap("保存")
    device.find("订阅已保存")
    device.tap("设置")
    device.find(r"剩余 82\.50 GB")
    print("Subscription and quota loaded", flush=True)

    device.tap("概览")
    device.find(DOMESTIC)
    device.connect_first_time()
    device.tap("节点")
    device.tap("Alpha")
    device.tap("固定此节点")
    device.find(r".*已固定\s+Alpha.*")

    expected = []

    def tcp(node, target):
        expected.append((node, f"{target}:443"))
        device.send(target, f"{node} {target}:443")
        if calls != expected:
            raise AssertionError(f"Unexpected CONNECT recipients {calls}, expected {expected}")
        print(f"{target} via {node}", flush=True)

    tcp("Alpha", DOMAIN)
    tcp("Alpha", LOOKALIKE)
    expected.append(("Alpha", f"{IP}:443"))
    reply = device.shell(f"(echo cancel; sleep .5) | timeout 5 nc -q 1 -w 3 {IP} 443")
    if reply != "started" or calls != expected:
        raise AssertionError("The selected node did not start the download")
    if not released.wait(3):
        raise AssertionError("The proxy connection stayed open after the app closed its socket")
    print("Cancelled download released the proxy connection", flush=True)
    tcp("Alpha", IP)
    device.tap("Bravo")
    device.tap("选择并记住")
    device.find(r".*已记住\s+Bravo.*")
    tcp("Bravo", DOMAIN)
    device.disconnect()
    device.find(DOMESTIC)
    device.tap("连接")
    device.find("断开")
    wait_for_notification(device, "↓ 下载")
    try:
        device.shell("input keyevent KEYCODE_SLEEP")
        wait_for_notification(device, "配置与订阅")
        tcp("Bravo", IP)
    finally:
        device.shell("input keyevent KEYCODE_WAKEUP; wm dismiss-keyguard")
    wait_for_notification(device, "↓ 下载")
    tcp("Bravo", IP)
    print("VPN kept the selected route with the screen off and resumed live rates", flush=True)

    source.nodes = []
    device.tap("设置")
    device.tap("立即刷新")
    device.find("无法更新订阅。.*")
    if not source.bad_refresh.is_set():
        raise AssertionError("Refresh did not request the invalid subscription")
    tcp("Bravo", DOMAIN)

    relay = serve(stack, UDPServer, Datagram)
    control = serve(stack, ThreadingTCPServer, Associate, udp=relay.server_address[1], daemon_threads=True)
    source.nodes = nodes + [dict(name="Charlie", type="socks5", server=HOST, port=control.server_address[1], udp=True)]
    device.tap("立即刷新")
    device.find(".+ 已刷新")
    device.tap("节点")
    device.tap("Charlie")
    device.tap("固定此节点")
    device.find(r".*已固定\s+Charlie.*")
    device.send(IP, "UDP received", udp=True)
    device.disconnect()
    print("SOCKS5 UDP returned and TUN removed", flush=True)
    if check_tile:
        check_tile_coverage(device, stack)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial", required=True)
    parser.add_argument("--apk", type=Path, required=True)
    parser.add_argument("--check-tile", action="store_true", help="Check app coverage after starting from Quick Settings")
    args = parser.parse_args()
    with ExitStack() as cleanup:
        exercise(Emulator(args.serial, args.apk), cleanup, args.check_tile)
