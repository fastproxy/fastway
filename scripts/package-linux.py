"""Package matching, prebuilt Fastway Linux releases and their license notices."""
import argparse
import gzip
import hashlib
import io
import os
from pathlib import Path
import plistlib
import subprocess
import sys
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[1]
TARGETS = [f"{arch}-unknown-linux-{lib}" for arch in ("aarch64", "x86_64") for lib in ("musl", "gnu")]


def checksum(data, name):
    return f"{hashlib.sha256(data).hexdigest()}  {name}\n"


def collect(target, target_dir, temp, version, build):
    assets = {"LICENSE": (ROOT / "LICENSE").read_bytes()}
    for crate, tool, kind in (("Core", "fastway-core", "core"), ("Server", "fastway-server", "gateway")):
        binary = (target_dir or ROOT / crate / "target") / target / "release" / tool
        if not binary.is_file():
            raise SystemExit(f"Build {tool} for {target} before packaging")
        description = subprocess.check_output(["file", "-b", binary.resolve()], text=True)
        cpu = "ARM aarch64" if target.startswith("aarch64") else "x86-64"
        if target.endswith("musl"):
            correct_lib = "statically linked" in description or "static-pie linked" in description
        else:
            correct_lib = "ld-linux-" in description
        if "ELF 64-bit LSB" not in description or cpu not in description or not correct_lib:
            raise SystemExit(f"Expected {target} for {tool}, got {description.strip()}")
        notice = temp / f"ThirdParty-{tool}.txt"
        subprocess.run([sys.executable, "-B", ROOT / "scripts/distribution-notices.py",
                        "--" + kind, "--target", target, "--output", notice], check=True)
        assets[tool] = binary.read_bytes()
        assets[notice.name] = notice.read_bytes()
    assets["README.txt"] = (
        f"Fastway {version} ({build}) · {target}\n\n"
        "本地测试构建。仅含内核、可选网关、许可及来源说明。未安装服务，不含配置、身份或地理数据。\n"
        "请先运行 sha256sum -c SHA256SUMS 核对文件，再使用合成配置在本机验证。\n"
        "内核需要单独的配置。使用 GEOIP 国家规则或 GEOSITE 时请按使用指南提供数据文件。\n"
        "网关需要单独配置监听地址和身份。应用 UDP 默认关闭，需在服务端以 --udp-ports 放行目标端口，"
        "并在本地配对节点开启 udp: true。升级已有网关之前请保留回退用的旧程序与配置。\n"
        "在 Linux VPS 上运行 ./fastway-server --help 查看内置管理命令，可从 Windows、Linux 或 macOS 通过 SSH 调用。\n"
        "The Linux gateway includes its own Rust CLI. Preview one systemd unit with\n"
        "./fastway-server plan --unified --workers 2 --json\n"
        "See deploy/private-proxy.en.md in the source tree for pairing and installation.\n"
        "每个第三方组件保留自己的许可。发布前请核对相应源代码和分发条件。\n"
    ).encode()
    assets["SHA256SUMS"] = "".join(checksum(data, name) for name, data in assets.items()).encode()
    return assets


def archive(folder, name, assets):
    path = folder / (name + ".tar.gz")
    with gzip.GzipFile(filename=str(path), mode="wb", mtime=0, compresslevel=5) as compressed:
        with tarfile.open(mode="w", fileobj=compressed) as package:
            for item, data in assets.items():
                info = tarfile.TarInfo(name + "/" + item)
                info.size = len(data)
                info.mode = 0o755 if item.startswith("fastway-") else 0o644
                package.addfile(info, io.BytesIO(data))
    with tarfile.open(path, "r:gz") as package:
        if package.getnames() != [name + "/" + item for item in assets]:
            raise SystemExit(f"Unexpected files in {path.name}")
        for item, expected in assets.items():
            if package.extractfile(name + "/" + item).read() != expected:
                raise SystemExit(f"Content mismatch in {path.name} for {item}")
    return checksum(path.read_bytes(), path.name)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", action="append", choices=TARGETS, required=True)
    parser.add_argument("--target-dir", type=Path, default=os.getenv("CARGO_TARGET_DIR"),
                        help="Shared Cargo target directory. By default read each crate's own target directory.")
    parser.add_argument("--output", type=Path, help="New directory for the archives and SHA256SUMS")
    args = parser.parse_args()
    with (ROOT / "Resources/Info.plist").open("rb") as source:
        metadata = plistlib.load(source)
    version = metadata["CFBundleShortVersionString"]
    build = metadata["CFBundleVersion"]
    if not (version.isascii() and all(p.isdigit() for p in version.split(".")) and build.isascii() and build.isdigit()):
        raise SystemExit("Expected numeric version and build")
    release = f"Fastway-{version}-{build}"
    dest = args.output or ROOT / "dist" / (release + "-linux")
    if dest.exists() or dest.is_symlink():
        parser.error("Output exists. Choose an unused directory with --output.")
    dest.parent.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=dest.parent) as work:
        temp = Path(work)
        folder = temp / "packages"
        folder.mkdir()
        checks = []
        for target in TARGETS:
            if target in args.target:
                assets = collect(target, args.target_dir, temp, version, build)
                checks.append(archive(folder, release + "-" + target, assets))
        (folder / "SHA256SUMS").write_text("".join(checks), encoding="ascii")
        folder.rename(dest)
    print(dest)


if __name__ == "__main__":
    main()
