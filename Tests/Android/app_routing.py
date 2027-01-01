"""Exercise Android app selection on a fresh, disposable English AOSP emulator."""

import argparse
from contextlib import ExitStack
from pathlib import Path

from emulator import Emulator


SETTINGS = r".+，com\.android\.settings"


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


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial", required=True)
    parser.add_argument("--apk", type=Path, required=True)
    args = parser.parse_args()
    with ExitStack() as cleanup:
        exercise(Emulator(args.serial, args.apk), cleanup)
