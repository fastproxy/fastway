import argparse
import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import sys

SCHEMA = 1
VERSION = re.compile(r"([0-9]{8})-([1-9][0-9]{0,5})")
PLATFORM = re.compile(r"[a-z][a-z0-9]*")
NAME = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]*")


def fail(message):
    raise SystemExit(message)


def order(version):
    match = VERSION.fullmatch(version)
    if not match:
        fail(f"Version {version!r} must look like 20261231-1")
    try:
        datetime.datetime.strptime(match[1], "%Y%m%d")
    except ValueError:
        fail(f"Version {version!r} has an invalid date")
    return int(match[1]), int(match[2])


def tag_version(tag, platform):
    if not PLATFORM.fullmatch(platform):
        fail(f"Invalid platform {platform!r}")
    if not tag.startswith(platform + "-"):
        fail(f"Tag {tag!r} must start with {platform}-")
    version = tag[len(platform) + 1:]
    order(version)
    return version


def load_previous(path):
    if path is None:
        return {}
    manifest = json.loads(Path(path).read_text(encoding="utf-8"))
    if manifest.get("schema") != SCHEMA or not isinstance(manifest.get("platforms"), dict):
        fail("The published manifest has an unknown format")
    return manifest["platforms"]


def describe(folder, asset, base):
    name = asset["file"]
    if not NAME.fullmatch(name):
        fail(f"Invalid asset name {name!r}")
    data = (folder / name).read_bytes()
    return {
        "architecture": asset["architecture"],
        "kind": asset["kind"],
        "name": name,
        "url": f"{base}/download/{asset['tag']}/{name}",
        "size": len(data),
        "sha256": hashlib.sha256(data).hexdigest(),
    }


def update(folder, tag, platform, repository, previous, published):
    version = tag_version(tag, platform)
    release = json.loads((folder / "release.json").read_text(encoding="utf-8"))
    if release["platform"] != platform or release["version"] != version:
        fail(f"The package is {release['platform']} {release['version']}, not {platform} {version}")
    if not release["assets"]:
        fail("The package has no assets")
    platforms = dict(load_previous(previous))
    current = platforms.get(platform)
    if current and order(version) <= order(current["version"]):
        fail(f"{version} must be newer than the published {current['version']}")
    base = f"https://github.com/{repository}/releases"
    platforms[platform] = {
        "version": version,
        "publishedAt": published,
        "minimumSystemVersion": release["minimumSystemVersion"],
        "notes": f"{base}/tag/{tag}",
        "assets": [describe(folder, {**asset, "tag": tag}, base) for asset in release["assets"]],
    }
    return {"schema": SCHEMA, "platforms": dict(sorted(platforms.items()))}


def main(arguments):
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="command", required=True)
    version = commands.add_parser("version")
    publish = commands.add_parser("update")
    for command in (version, publish):
        command.add_argument("--tag", required=True)
        command.add_argument("--platform", required=True)
    publish.add_argument("--folder", type=Path, required=True)
    publish.add_argument("--repository", default=os.environ.get("GITHUB_REPOSITORY"))
    publish.add_argument("--previous", type=Path)
    publish.add_argument("--output", type=Path, required=True)
    options = parser.parse_args(arguments)
    if options.command == "version":
        print(tag_version(options.tag, options.platform))
        return
    if not options.repository:
        fail("Set --repository to owner/name")
    published = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    manifest = update(options.folder, options.tag, options.platform, options.repository, options.previous, published)
    options.output.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main(sys.argv[1:])
