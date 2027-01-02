"""Verify profile import and provider-specific routing on an isolated AOSP AVD.

Use the same disposable ARM64 emulator and APK arguments as subscription.py.
The test approves Android VPN and notification dialogs. Both providers, their
nodes and health checks are served on loopback. Leave Downloads empty.
"""

import argparse
from contextlib import ExitStack
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import re
from tempfile import TemporaryDirectory
import threading
from zipfile import ZipFile

from emulator import DOCUMENTS, DOMAIN, DOWNLOADS, LOCAL, PACKAGE, Emulator, check_downloads, clean_on_exit, downloads, serve
from subscription import Fixture, IP


class Provider(Fixture):
    def do_GET(self):
        self.server.fetched.set()
        super().do_GET()


class Node(Fixture):
    def do_CONNECT(self):
        if self.path != f"{LOCAL}:8008":
            super().do_CONNECT()
            return
        self.send_response_only(200)
        self.end_headers()
        if self.rfile.readline(128) == b"GET /health HTTP/1.1\r\n":
            self.server.probed.set()
            self.wfile.write(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")


def exercise(device, stack, check_assets=False):
    check_downloads(device)
    device.install(stack)
    if check_assets:
        device.find("添加订阅")
        device.shell(f"run-as {PACKAGE} test ! -e no_backup/core-v1/assets")
    root = Path(stack.enter_context(TemporaryDirectory()))
    calls, sources, peers, providers = [], [], [], {}
    for name in ("First", "Second"):
        peer = serve(stack, ThreadingHTTPServer, Node, subscription=False, node=name, calls=calls,
                     probed=threading.Event())
        peers.append(peer)
        node = dict(name="Shared", type="http", server=LOCAL, port=device.reverse(stack, peer))
        source = serve(stack, ThreadingHTTPServer, Provider, subscription=True, nodes=[node],
                       fetched=threading.Event())
        sources.append(source)
        providers[name] = dict(type="http", url=f"http://{LOCAL}:{device.reverse(stack, source)}/x")
    group = dict(name="AUTO", type="url-test", use=list(providers), url=f"http://{LOCAL}:8008/health")
    rules = [f"DOMAIN,{DOMAIN},AUTO", f"IP-CIDR,{IP}/32,AUTO,no-resolve", "GEOSITE,cn,REJECT",
             "GEOIP,CN,REJECT,no-resolve", "MATCH,REJECT"]
    profile = {"proxy-providers": providers, "proxy-groups": [group], "rules": rules}

    def upload(name, data):
        file = root / name
        file.write_text(json.dumps(data))
        endpoint = f"{DOWNLOADS}/{name}"
        device.shell(f"test ! -e {endpoint}")
        device.adb("push", file, endpoint)
        clean_on_exit(device, stack, file)

    def choose(name):
        device.tap("导入配置")
        downloads(device)
        device.tap(re.escape(name), package=DOCUMENTS)

    upload("test.json", profile)
    choose("test.json")
    device.tap("取消")
    device.find("添加订阅")
    if check_assets:
        with ZipFile(device.apk) as apk:
            for name in ("geoip.dat", "geosite.dat"):
                expected = apk.read(f"assets/rules/{name}.sha256").hex()
                digest = device.shell(f"run-as {PACKAGE} sha256sum no_backup/core-v1/assets/{name}")
                if digest.split()[0] != expected:
                    raise AssertionError(f"Preview installed the wrong {name}")
        print("First preview installed both verified rule files", flush=True)
    choose("test.json")
    device.tap("导入")
    device.find("配置已导入")
    if any(source.fetched.is_set() for source in sources):
        raise AssertionError("A provider was contacted during offline preview or import")
    print("Preview cancellation and offline profile import passed", flush=True)

    upload("desktop.json", {**profile, "rules": ["PROCESS-NAME,Fixture,REJECT", *rules]})
    device.tap("设置")
    choose("desktop.json")
    device.find("此配置包含桌面进程规则。.*")
    device.tap("概览")
    device.connect_first_time()
    device.tap("节点")
    device.find(".*延迟中位数.*")
    if not all(peer.probed.wait(5) for peer in peers):
        raise AssertionError("Both nodes must receive health probes")
    device.tap(r"Shared \[Second\]")
    device.tap("选择并记住")
    device.find(r".*已记住\s+Shared \[Second\].*")
    device.send(DOMAIN, f"Second {DOMAIN}:443")
    device.disconnect()
    device.tap("连接")
    device.find("断开")
    device.send(IP, f"Second {IP}:443")
    device.disconnect()
    if calls != [("Second", f"{target}:443") for target in (DOMAIN, IP)]:
        raise AssertionError(f"Incorrect recipients after rejected import or reconnect: {calls}")
    print("Geo rules loaded, desktop process rule rejected, only Second received both requests", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial", required=True)
    parser.add_argument("--apk", type=Path, required=True)
    parser.add_argument("--check-assets", action="store_true", help="Verify deferred installation with a debug APK")
    args = parser.parse_args()
    with ExitStack() as cleanup:
        exercise(Emulator(args.serial, args.apk), cleanup, args.check_assets)
