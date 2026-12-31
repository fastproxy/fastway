"""Check local APK build products without logging identifying strings."""
import argparse
from pathlib import Path
import zipfile


def check(apk):
    roots = {Path.home(), Path(__file__).resolve().parents[2]}
    prefixes = [b"/Users/", b"/home/", b"/private/var/folders/"]
    prefixes.extend(str(root).encode() + b"/" for root in roots if root != Path("/"))
    with zipfile.ZipFile(apk) as package:
        names = set(package.namelist())
        required = {"lib/arm64-v8a/libfastway_android.so", "assets/LICENSE",
                    "assets/THIRD-PARTY.txt", "AndroidManifest.xml", "classes.dex"}
        if not required <= names:
            raise SystemExit("Incomplete Fastway APK")
        for entry in package.infolist():
            if entry.filename.lower().endswith((".jks", ".keystore", ".p12", ".pfx", ".key")):
                raise SystemExit("Unexpected credential file in APK")
            data = package.read(entry)
            if any(prefix in data for prefix in prefixes):
                raise SystemExit("Local build path found in APK")
        print(f"Checked {len(names)} APK entries for local paths and signing files")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("apk", type=Path, nargs="+")
    for path in parser.parse_args().apk:
        check(path)
