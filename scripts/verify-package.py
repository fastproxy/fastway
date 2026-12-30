"""Check the expanded payload of the actual macOS installer without installing it."""
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import tempfile
import time

app = Path(sys.argv[1]) / "Contents"
architectures = {"arm64", "x86_64"} if sys.argv[2] == "universal" else {sys.argv[2]}
metadata = plistlib.loads((app / "Info.plist").read_bytes())
minimum = tuple(map(int, metadata["LSMinimumSystemVersion"].split(".")))
executables = app / "MacOS"
resources = app / "Resources"
tools = {"Fastway", "FastwayRecovery", "FastwayScript", "fastway-core", "fastway-tunnel"}


def require(condition, message):
    if not condition:
        raise SystemExit(message)


require({f.name for f in executables.iterdir()} == tools, "Unexpected executable list")
for name in tools:
    path = executables / name
    slices = subprocess.check_output(["lipo", "-archs", str(path)], text=True).split()
    require(set(slices) == architectures, f"Unexpected architecture for {name}")
    for arch in slices:
        info = subprocess.check_output(["vtool", "-arch", arch, "-show-build", str(path)], text=True)
        # Rust may use the older deployment command for x86_64. Restrict
        # "version" to that command so a linker version cannot pass this check.
        minos = re.findall(r"(?:platform\s+MACOS\s+minos|"
                           r"cmd LC_VERSION_MIN_MACOSX\s+cmdsize \d+\s+version)\s+(\d+)\.(\d+)", info)
        require(minos and all((int(major), int(minor)) <= minimum for major, minor in minos),
                f"Incompatible deployment version for {name} ({arch})")
notices = (resources / "ThirdParty.txt").read_text(encoding="utf-8")
require(not re.search(r"^(?:ssr-client-rs|socks5-impl|tun2proxy) ", notices, re.M), "Unexpected legacy dependency")
require(all(crate in notices for crate in ("maxminddb ", "ipstack ", "kisaseed ")),
        "Incomplete dependency listing")
require((resources / "LICENSE").read_bytes() == Path("LICENSE").read_bytes(), "Wrong Fastway license")
require((resources / "THIRD_PARTY.md").read_bytes() == Path("THIRD_PARTY.md").read_bytes(),
        "Wrong third-party documentation")
for asset in ["geoip.dat", "geosite.dat", "geoip-LICENSE", "domain-list-community-LICENSE"]:
    expected = (resources / "Rules/NOTICE.txt").read_text(encoding="utf-8")
    digest = hashlib.sha256((resources / "Rules" / asset).read_bytes()).hexdigest()
    require(digest in expected, f"Incorrect rule asset {asset}")

if architectures == {"x86_64"} and os.uname().machine == "arm64":
    # Cold Rosetta translation can exceed the import check's time budget.
    started = time.monotonic()
    version = subprocess.check_output([executables / "fastway-core", "--version"], timeout=90)
    require(version.startswith(b"fastway-core "), "Cannot run Intel core under Rosetta")
    print(f"Intel core startup under Rosetta took {time.monotonic() - started:.3f} s", flush=True)

with tempfile.TemporaryDirectory() as folder:
    config = Path(folder) / "example.json"
    base = {"proxies": [{"name": "A", "type": "http", "server": "127.0.0.1", "port": 8080}],
            "rules": ["PROCESS-NAME,Example,REJECT", "GEOSITE,cn,A", "GEOIP,CN,A,no-resolve", "MATCH,A"]}
    config.write_text(json.dumps(base))
    report = subprocess.check_output([executables / "fastway-core", "--config", config,
                                      "--check-import"], timeout=15)
    require(json.loads(report)["rules"] == 4, "Bundled geodata is missing")
    output = subprocess.check_output([executables / "FastwayScript"], timeout=8,
                                     input=b"fixture\0function main(c){c.rules=['MATCH,A'];return c}\0{}")
    require(json.loads(output) == {"rules": ["MATCH,A"]}, "Script runner did not transform the profile")
    base["proxies"] = [{"name": "A", "type": "ssr", "server": "127.0.0.1", "port": 8080,
                        "cipher": "aes-256-cfb", "password": "fixture"}]
    for protocol, obfs in [("auth_sha1_v4", "plain"), ("auth_chain_f", "tls1.2_ticket_fastauth")]:
        base["proxies"][0].update(protocol=protocol, obfs=obfs)
        config.write_text(json.dumps(base))
        subprocess.run([executables / "fastway-core", "--config", config, "--check"],
                       check=True, capture_output=True, timeout=10)
    base["proxies"][0].update(protocol="auth_unknown", obfs="plain")
    config.write_text(json.dumps(base))
    rejected = subprocess.run([executables / "fastway-core", "--config", config, "--check"],
                              capture_output=True, timeout=10)
    require(rejected.returncode != 0, "Packaged Core accepted unsupported SSR authentication")
subprocess.run([sys.executable, "-B", "Tests/Integration/verify_package_routes.py"],
               env={**os.environ, "FASTWAY_CORE_EXECUTABLE": str((executables / "fastway-core").resolve())},
               check=True, timeout=60)
print("Verified signed payload, deployment target, rule data, script runner, TCP and UDP routes, SSR and notices")
