"""Exercise Android app selection on a fresh, disposable English AOSP emulator."""

import argparse
from contextlib import ExitStack
import os
from pathlib import Path
import secrets
import subprocess
import tempfile

from emulator import Emulator, run


SETTINGS = r".+，com\.android\.settings"
FIXTURE = "org.fastway.syntheticpicker"


def install_fixture(device):
    """Build a launcher-only package so a saved app can really disappear."""
    sdk = Path(os.environ["ANDROID_HOME"])
    tools = sdk / "build-tools/36.0.0"
    with tempfile.TemporaryDirectory() as directory:
        apk = Path(directory) / "fixture.apk"
        store = Path(directory) / "fixture.p12"
        env = dict(os.environ, PICKER_TEST_PASSWORD=secrets.token_hex(16))
        run(tools / "aapt2", "link", "-I", sdk / "platforms/android-36/android.jar",
            "--manifest", Path(__file__).with_name("picker-manifest.xml"), "-o", apk)
        if run(tools / "aapt2", "dump", "packagename", apk) != FIXTURE:
            raise AssertionError("Unexpected picker fixture")
        subprocess.run(["keytool", "-genkeypair", "-keystore", store, "-keyalg", "EC",
                        "-dname", "CN=Picker Fixture", "-storepass:env", "PICKER_TEST_PASSWORD"],
                       check=True, env=env, timeout=30)
        subprocess.run([tools / "apksigner", "sign", "--ks", store, "--ks-pass", "env:PICKER_TEST_PASSWORD", apk],
                       check=True, env=env, timeout=30)
        if "Success" not in device.adb("install", "-R", apk).splitlines():
            raise AssertionError("Could not install picker fixture")


def missing_app(device):
    row = r".+，org\.fastway\.syntheticpicker"
    install_fixture(device)
    try:
        device.tap("选择应用")
        device.tap("排除选中")
        device.tap("搜索应用名称或包名")
        device.shell("input text syntheticpicker")
        device.tap(row)
        device.tap("保存")
        device.find("排除 1 个应用及 Fastway")
    finally:
        if "Success" not in device.adb("uninstall", FIXTURE).splitlines():
            raise AssertionError("Could not remove picker fixture")
    device.tap("选择应用")
    device.find("请移除不可用的应用")
    device.tap("搜索应用名称或包名")
    device.shell("input text syntheticpicker")
    if device.find(row).get("checked") != "true":
        raise AssertionError("Missing app selection was lost")
    device.find("请移除不可用的应用")
    device.find("保存", enabled=False)
    device.shell("input text xyz")
    device.find("清空搜索，查看不可用项")
    device.tap("清除搜索")
    device.tap(row)
    device.find("请至少选择一项")
    device.tap("取消")
    device.find("排除 1 个应用及 Fastway")
    print("Unavailable app remained checked, blocked saving and survived cancellation")


def exercise(device, stack):
    keyboard = device.shell("settings get secure show_ime_with_hard_keyboard")
    if keyboard not in ("0", "1", "null"):
        raise SystemExit("Unexpected keyboard setting")
    restore = ("delete secure show_ime_with_hard_keyboard" if keyboard == "null"
               else f"put secure show_ime_with_hard_keyboard {keyboard}")
    stack.callback(device.shell, f"settings {restore}")
    device.shell("settings put secure show_ime_with_hard_keyboard 1")
    device.install(stack)
    device.tap("设置")
    device.tap("选择应用")
    device.find("仅预览")
    device.tap("排除选中")
    device.find("请至少选择一项")

    def type_more(text, expected):
        device.shell(f"input text {text}")
        field = device.find(expected)
        if field.get("class") != "android.widget.EditText" or field.get("focused") != "true":
            raise AssertionError("Search lost focus while the results changed")

    device.tap("搜索应用名称或包名")
    type_more("sett", "sett")
    type_more("ings", "settings")
    device.tap(SETTINGS)
    device.find("已选 1 项")
    type_more("xyz", "settingsxyz")
    device.find("无匹配应用")
    device.tap("清除搜索")
    type_more("com.android.settings", r"com\.android\.settings")
    if device.find(SETTINGS).get("checked") != "true":
        raise AssertionError("Filtering discarded the selection")
    device.tap("保存")
    device.find("排除 1 个应用及 Fastway")

    device.tap("选择应用")
    device.tap("搜索应用名称或包名")
    type_more("settings", "settings")
    if device.find(SETTINGS).get("checked") != "true":
        raise AssertionError("The saved app was not checked on reopen")
    device.tap("仅选中")
    device.tap("取消")
    device.find("排除 1 个应用及 Fastway")
    device.tap("选择应用")
    device.tap("全部应用")
    device.tap("保存")
    device.find("全部应用（Fastway 除外）")
    print("Search retained focus and selections across empty results, clearing, save and cancel")
    missing_app(device)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial", required=True)
    parser.add_argument("--apk", type=Path, required=True)
    args = parser.parse_args()
    with ExitStack() as cleanup:
        exercise(Emulator(args.serial, args.apk), cleanup)
