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

app = Path(sys.argv[1]) / "Contents"
metadata = plistlib.loads((app / "Info.plist").read_bytes())
minimum = tuple(map(int, metadata["LSMinimumSystemVersion"].split(".")))
executables = app / "MacOS"
resources = app / "Resources"
tools = {"Fastway", "FastwayRecovery", "FastwayScript", "fastway-core", "fastway-tunnel"}


def require(condition, message):
    if not condition:
        raise SystemExit(message)


require(metadata["CFBundleIdentifier"] == "com.aiomni.fastway", "Wrong Fastway app identifier")
require(minimum == (26, 0), "Expected a macOS 26.0 deployment target")
require({f.name for f in executables.iterdir()} == tools, "Unexpected executable list")
extension = app / "PlugIns/FastwayControls.appex/Contents"
control = plistlib.loads((extension / "Info.plist").read_bytes())
require(control["CFBundleIdentifier"] == "com.aiomni.fastway.controls", "Wrong Control Center identifier")
for key in ["LSMinimumSystemVersion", "CFBundleShortVersionString", "CFBundleVersion"]:
    require(control[key] == metadata[key], f"Inconsistent {key} between app and extension")
for path in [*(executables / name for name in tools), extension / "MacOS/FastwayControls"]:
    slices = subprocess.check_output(["lipo", "-archs", path], text=True).split()
    require(slices == ["arm64"], f"Unexpected architecture for {path.name}")
    info = subprocess.check_output(["vtool", "-show-build", path], text=True)
    require(re.findall(r"platform\s+MACOS\s+minos\s+(\d+\.\d+)", info) == ["26.0"],
            f"Incompatible deployment version for {path.name}")
features = ["Domain", "MenuBarFeature", "NodesFeature", "OverviewFeature", "PrivateServerFeature",
            "RulesFeature", "SettingsFeature", "TrafficFeature", "CompanyVPNFeature"]
for language in ["zh-Hans", "zh-Hant"]:
    for folder in [resources, *(resources / f"FastwayKit_{feature}.bundle/Contents/Resources" for feature in features)]:
        require((folder / f"{language}.lproj/Localizable.strings").stat().st_size > 0, f"Missing {language} in {folder}")
for name in ["Fastway.icns", "Assets.car", "FastwayKit_DesignSystem.bundle/Contents/Resources/Assets.car",
             "FastwayKit_DesignSystem.bundle/Contents/Resources/Connect.mp4"]:
    require((resources / name).stat().st_size > 0, f"Missing UI resource {name}")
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
