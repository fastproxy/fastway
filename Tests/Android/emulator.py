import hashlib
import os
from pathlib import Path
import re
import subprocess
import threading
import time
import xml.etree.ElementTree as ET

PACKAGE = "org.fastway.android"
DOCUMENTS = "com.android.documentsui"
DOWNLOADS = "/sdcard/Download"
LOCAL = "127.0.0.1"
DOMAIN = "android.example"


def serve(stack, kind, handler, **fields):
    server = stack.enter_context(kind((LOCAL, 0), handler))
    for name, value in fields.items():
        setattr(server, name, value)
    threading.Thread(target=server.serve_forever, args=(0.1,), daemon=True).start()
    stack.callback(server.shutdown)
    return server


def run(*cmd, timeout=20):
    return subprocess.run(cmd, capture_output=True, text=True, check=True, timeout=timeout).stdout.strip()


class Emulator:
    def __init__(self, serial, apk):
        sdk = Path(os.environ["ANDROID_HOME"])
        self.command = (sdk / "platform-tools/adb", "-s", serial)
        self.apk = apk.resolve(strict=True)
        if not re.fullmatch(r"emulator-[0-9]+", serial):
            raise SystemExit("An explicit emulator serial is required")
        if run(sdk / "build-tools/36.0.0/aapt2", "dump", "packagename", self.apk) != PACKAGE:
            raise SystemExit("Expected a Fastway APK")
        if self.shell("getprop ro.boot.qemu") != "1" and self.shell("getprop ro.kernel.qemu") != "1":
            raise SystemExit("Refusing to run outside the Android Emulator")
        if (self.shell("getprop ro.product.cpu.abi") != "arm64-v8a"
                or self.shell("getprop ro.build.version.sdk") not in {"33", "34", "35", "36", "37"}):
            raise SystemExit("Use an ARM64 emulator running Android 13–17")
        if (self.shell("pm list packages -3 -u") or self.shell(f"pm list packages -u {PACKAGE}")
                or re.search(r"\btun\d+[:@]", self.shell("ip addr show"))):
            raise SystemExit("Use a fresh AVD without apps or an existing VPN")

    def adb(self, *args, timeout=20):
        return run(*self.command, *args, timeout=timeout)

    def shell(self, cmd):
        return self.adb("shell", cmd)

    def install(self, stack):
        result = self.adb("install", "-R", self.apk, timeout=120)
        if "Success" not in result.splitlines():
            raise RuntimeError("APK installation failed")
        stack.callback(self.uninstall)
        self.shell(f"am start -W -n {PACKAGE}/.MainActivity")

    def uninstall(self):
        # An old task's delayed teardown can kill a newly installed process on API 34.
        self.shell(f"am force-stop {PACKAGE}")
        self.adb("uninstall", PACKAGE)

    def reverse(self, stack, server):
        port = server.server_address[1]
        endpoint = f"tcp:{port}"
        self.adb("reverse", "--no-rebind", endpoint, endpoint)
        stack.callback(self.adb, "reverse", "--remove", endpoint)
        return port

    def find(self, label, *, package=PACKAGE, resource=None, password=False, enabled=True):
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            xml = self.shell("""
                file=$(mktemp /data/local/tmp/fastway.XXXXXX) || exit 1
                trap 'rm -f "$file"' EXIT
                uiautomator dump "$file" >/dev/null && cat "$file"
            """)
            if not xml:
                continue
            nodes = list(ET.fromstring(xml).iter("node"))
            if package not in (PACKAGE, DOCUMENTS) and not any("Fastway" in n.get("text", "") for n in nodes):
                continue
            for node in nodes:
                if node.get("package") != package or node.get("enabled") != str(enabled).lower():
                    continue
                if password:
                    if node.get("password") == "true" and node.get("class") == "android.widget.EditText":
                        return node
                elif resource:
                    if node.get("resource-id") == resource:
                        return node
                elif re.fullmatch(label, node.get("text") or node.get("content-desc", ""), re.DOTALL):
                    return node
        raise AssertionError(f"Timed out waiting for {label}")

    def tap(self, label, **options):
        for _ in range(10):
            node = self.find(label, **options)
            x, y, right, bottom = map(int, re.findall(r"-?\d+", node.get("bounds")))
            if right > x and bottom > y:
                self.shell(f"input tap {(x + right) // 2} {(y + bottom) // 2}")
                return
            # Android 13 can report empty bounds for a visible Save button.
            if node.get("package") not in (PACKAGE, DOCUMENTS) or node.get("focusable") != "true":
                break
            if node.get("focused") == "true":
                self.shell("input keyevent KEYCODE_ENTER")
                return
            self.shell("input keyevent KEYCODE_TAB")
        raise AssertionError(f"No usable bounds or keyboard focus for {label}")

    def connect_first_time(self):
        self.tap("连接")
        self.tap("VPN consent", package="com.android.vpndialogs", resource="android:id/button1")
        self.tap("notifications", package="com.android.permissioncontroller",
                 resource="com.android.permissioncontroller:id/permission_allow_button")
        self.find("断开")

    def disconnect(self):
        self.tap("概览")
        self.tap("断开")
        self.find("连接")
        if re.search(r"\btun\d+[:@]", self.shell("ip addr show")):
            raise AssertionError("VPN interface remained after disconnect")

    def send(self, target, expected, udp=False):
        args = f"-u -q 1 -W 1 {target} 5010" if udp else f"-w 3 {target} 443"
        reply = self.shell("ip addr show tun0 >/dev/null || exit 1; "
                           f"(echo fixture; sleep .5) | timeout 5 nc {args} || true")
        if reply != expected:
            raise AssertionError(f"Missing or incorrect response for {expected}")


def downloads(device):
    folder = device.find(r"(?i:Downloads|Recents?)", package=DOCUMENTS)
    if folder.get("text", "").lower().startswith("recent"):
        device.tap("Show roots|Open navigation drawer", package=DOCUMENTS)
        device.tap("Downloads", package=DOCUMENTS)


def clean_on_exit(device, stack, file):
    path = f"{DOWNLOADS}/{file.name}"
    digest = hashlib.sha256(file.read_bytes()).hexdigest()
    stack.callback(device.shell, f'if [ "$(sha256sum {path})" = "{digest}  {path}" ]; then rm {path}; fi')


def check_downloads(device):
    locale = device.shell("getprop persist.sys.locale") or device.shell("getprop ro.product.locale")
    if not locale.startswith("en") or not device.shell(f"pm path {DOCUMENTS}"):
        raise SystemExit("Use an English AOSP emulator running API 33–37")
    if device.shell(f"test -r {DOWNLOADS} && find {DOWNLOADS} -mindepth 1 -maxdepth 1 -exec echo occupied \\;"):
        raise SystemExit("Use a fresh AVD with empty Downloads")
