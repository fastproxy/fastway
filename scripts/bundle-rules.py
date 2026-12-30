"""Install exact, offline V2Fly rule assets. Only the build host downloads files."""
import argparse
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

GEOIP = "202612050636"
GEOSITE = "20261229055302"
ASSETS = {
    "geoip.dat": (
        f"https://github.com/v2fly/geoip/releases/download/{GEOIP}/geoip.dat",
        "abfb82e23d03573848fd58c2504813a95ad409abec6e2b234f287a69bae54579",
    ),
    "geosite.dat": (
        f"https://github.com/v2fly/domain-list-community/releases/download/{GEOSITE}/dlc.dat",
        "6b123a3d271af3b8cb85f33abbd4df2a54908e4c6b7a918a17cc15c89da51f0c",
    ),
    "geoip-LICENSE": (
        f"https://raw.githubusercontent.com/v2fly/geoip/{GEOIP}/LICENSE",
        "5e436ff8ffbb77d8607220e9bce20c8915d860010feeb6c1ebef5a85688e9b39",
    ),
    "domain-list-community-LICENSE": (
        f"https://raw.githubusercontent.com/v2fly/domain-list-community/{GEOSITE}/LICENSE",
        "b9d84a22870d3f21c91a4c6e410c9cc51d00902f5233ad0c84011479244bf7d2",
    ),
}


def verify(path, expected):
    if path.stat().st_size > 100 << 20 or hashlib.sha256(path.read_bytes()).hexdigest() != expected:
        raise SystemExit(f"Rule asset failed SHA-256 verification: {path.name}")


def install(destination, cache, offline):
    destination.mkdir(parents=True, exist_ok=True)
    cache.mkdir(parents=True, exist_ok=True)
    notice = [
        f"V2Fly GeoIP {GEOIP} (unmodified), Creative Commons Attribution-ShareAlike 4.0",
        "https://github.com/v2fly/geoip  https://creativecommons.org/licenses/by-sa/4.0/",
        "IP Geolocation by DB-IP  https://db-ip.com/  https://creativecommons.org/licenses/by/4.0/",
        f"V2Fly domain-list-community {GEOSITE} (unmodified dlc.dat renamed geosite.dat), MIT",
        "https://github.com/v2fly/domain-list-community",
        "These data files retain their own licenses. Fastway's license applies separately.",
    ]
    for filename, (url, sha) in ASSETS.items():
        source = cache / filename
        if not source.exists():
            if offline:
                raise SystemExit(f"Missing offline asset {source}")
            with tempfile.TemporaryDirectory(dir=cache) as folder:
                staged = Path(folder) / filename
                subprocess.run(["curl", "--proto", "=https", "--proto-redir", "=https",
                                "-fsSL", "--retry", "2", "--max-time", "240", "--max-filesize",
                                str(100 << 20), "-o", str(staged), url], check=True)
                verify(staged, sha)
                staged.replace(source)
        verify(source, sha)
        output = destination / filename
        shutil.copyfile(source, output)
        verify(output, sha)
        notice.extend(["", filename, url, "SHA-256 " + sha])
    (destination / "NOTICE.txt").write_text("\n".join(notice) + "\n", encoding="utf-8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    args = parser.parse_args()
    cache = Path(os.environ.get("FASTWAY_RULES_DIR", f".build/rules/{GEOIP}-{GEOSITE}"))
    install(args.destination, cache, os.environ.get("FASTWAY_OFFLINE_BUILD") == "1")
