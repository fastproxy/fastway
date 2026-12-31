"""Check the target-specific release graph and collect notices from locked sources."""
import argparse
import collections
import json
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[1]
ALLOWED = {
    "0BSD", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "BSL-1.0", "CC0-1.0",
    "CDLA-Permissive-2.0", "ISC", "LLVM-exception", "MIT", "MIT-0", "MPL-2.0",
    "Unicode-3.0", "Unlicense", "WTFPL", "Zlib",
}
WRAPPER = ROOT / "Core/vendor/xray-proxy-compat/Cargo.toml"
QUINN = ROOT / "Server/vendor/quinn-proto/Cargo.toml"


def graph(info):
    edges = {node["id"]: node["deps"] for node in info["resolve"]["nodes"]}
    packages = {pkg["id"]: pkg for pkg in info["packages"]}
    root = info["resolve"]["root"]
    pending = [root]
    seen = set()
    while pending:
        key = pending.pop()
        if key in seen:
            continue
        seen.add(key)
        for dep in edges[key]:
            if any(kind["kind"] != "dev" for kind in dep["dep_kinds"]):
                pending.append(dep["pkg"])
        if key != root:
            yield packages[key]


def validate(pkg):
    if Path(pkg["manifest_path"]).resolve() == WRAPPER:
        return
    names = set(re.findall(r"[\w.-]+", pkg["license"] or "")) - {"AND", "OR", "WITH"}
    if not names or names - ALLOWED:
        raise SystemExit(f"Review distribution of {pkg['name']} {pkg['version']} ({pkg['license']})")


def resolve(crate, target):
    command = ["cargo", "metadata", "--locked", "--all-features", "--format-version", "1",
               "--filter-platform", target]
    packages = list(graph(json.loads(subprocess.check_output(command, cwd=ROOT / crate))))
    if crate == "Android/native":
        local = {ROOT / "Tunnel/Cargo.toml", ROOT / "Core/Cargo.toml"}
        packages = [pkg for pkg in packages if Path(pkg["manifest_path"]).resolve() not in local]
    for pkg in packages:
        validate(pkg)
    print(f"{crate} {target} checked {len(packages)} normal and build dependencies")
    return packages


def licenses(pkg, directories):
    folder = Path(pkg["manifest_path"]).parent
    if folder == QUINN.parent:
        yield (folder / "FASTWAY.md").read_text(encoding="utf-8").strip()
    if pkg["name"] == "tun":
        header = (folder / "src/lib.rs").read_text(encoding="utf-8").split("\n\n", 1)[0]
        if "PUBLIC LICENSE" not in header:
            raise SystemExit("Review tun's source license")
        yield header
        return
    same_project = {"alloc-stdlib": "alloc-no-stdlib", "asn1-rs-impl": "asn1-rs"}
    if pkg["name"] in same_project:
        folder = directories[same_project[pkg["name"]]]
    paths = sorted(f for f in folder.iterdir() if f.name.lower().startswith(
        ("license", "licence", "unlicense", "copying", "notice", "copyright")))
    if not paths and pkg["license"] == "MPL-2.0":
        paths = [folder.parent.parent / "LICENSE"]
    if not paths and pkg["name"] in {"delegate", "etherparse", "jni", "jni-macros", "jni-sys-macros",
                                     "kisaseed", "marmo-net", "marmo-proto", "russh", "russh-util", "russh-cryptovec"}:
        if "Apache-2.0" not in pkg["license"]:
            raise SystemExit(f"Recheck Apache license option for {pkg['name']}")
        paths = [directories["serde"] / "LICENSE-APACHE"]
    for item in paths:
        for path in sorted(item.rglob("*")) if item.is_dir() else [item]:
            if path.is_file():
                yield path.read_text(encoding="utf-8").strip()


def notices(packages, destination):
    packages = {pkg["id"]: pkg for pkg in packages if Path(pkg["manifest_path"]).resolve() != WRAPPER}
    directories = {p["name"]: Path(p["manifest_path"]).parent for p in packages.values()}
    texts = collections.defaultdict(list)
    lines = [
        "Fastway third-party software",
        "Original Fastway sources and the local adapter are covered by the separate Fastway LICENSE.",
        "The components below keep their own terms. Use the links to obtain the corresponding source.",
        "MPL-2.0 components use the exact upstream revision linked below, without local modifications.",
        "",
    ]
    for pkg in sorted(packages.values(), key=lambda p: (p["name"], p["version"])):
        name = f"{pkg['name']} {pkg['version']}"
        if Path(pkg["manifest_path"]).resolve() == QUINN:
            url = f"https://crates.io/crates/quinn-proto/{pkg['version']} (Fastway changes below)"
        elif not pkg["source"]:
            raise SystemExit(f"Review local source for {name}")
        elif pkg["source"].startswith("git+"):
            url = pkg["repository"].rstrip("/") + "/tree/" + pkg["source"].split("#")[-1]
        else:
            url = f"https://crates.io/crates/{pkg['name']}/{pkg['version']}"
        lines.extend([f"{name}    {pkg['license']}", url])
        body = list(licenses(pkg, directories))
        if not body or not all(body):
            raise SystemExit(f"Missing license text for {name}")
        for text in body:
            texts[text].append(name)
    for text, names in texts.items():
        lines.extend(["", "-" * 72, ", ".join(names), "", text])
    destination.write_text("\n".join(lines) + "\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", action="append")
    parser.add_argument("--output", type=Path)
    components = parser.add_mutually_exclusive_group()
    components.add_argument("--gateway", action="store_true")
    components.add_argument("--core", action="store_true")
    components.add_argument("--android", action="store_true")
    args = parser.parse_args()
    targets = args.target
    if not targets:
        version = subprocess.check_output(["rustc", "-vV"], cwd=ROOT / "Core", text=True)
        targets = [next(line.split()[1] for line in version.splitlines() if line.startswith("host:"))]
    crates = ["Server"] if args.gateway else ["Core"] if args.core else ["Core", "Tunnel"]
    if args.android:
        crates = ["Android/native"]
    packages = [pkg for target in targets for crate in crates for pkg in resolve(crate, target)]
    if args.output:
        notices(packages, args.output)


if __name__ == "__main__":
    main()
