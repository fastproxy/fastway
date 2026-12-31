import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

path = Path(__file__).resolve().parents[2] / "scripts" / "release-manifest.py"
spec = importlib.util.spec_from_file_location("release_manifest", path)
manifest = importlib.util.module_from_spec(spec)
spec.loader.exec_module(manifest)


class ReleaseManifestTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def publish(self, platform, version, files, previous=None):
        for name in files:
            (self.folder / name).write_bytes(name.encode())
        (self.folder / "release.json").write_text(json.dumps({
            "platform": platform, "version": version, "minimumSystemVersion": "1",
            "assets": [{"file": name, "architecture": name.split(".")[0], "kind": "zip"} for name in files],
        }))
        source = None
        if previous is not None:
            source = self.folder / "previous.json"
            source.write_text(json.dumps(previous))
        return manifest.update(
            self.folder, f"{platform}-{version}", platform, "owner/name", source, "2026-12-31T00:00:00Z"
        )

    def test_platforms_release_independently_with_several_assets(self):
        first = self.publish("macos", "20261231-2", ["arm64.zip"])
        second = self.publish("windows", "20270105-1", ["x64.zip", "arm64.zip"], first)
        self.assertEqual(second["platforms"]["macos"], first["platforms"]["macos"])
        self.assertEqual([a["architecture"] for a in second["platforms"]["windows"]["assets"]], ["x64", "arm64"])
        self.assertEqual(
            second["platforms"]["windows"]["assets"][0]["url"],
            "https://github.com/owner/name/releases/download/windows-20270105-1/x64.zip",
        )
        third = self.publish("macos", "20261231-10", ["arm64.zip"], second)
        self.assertEqual(third["platforms"]["windows"], second["platforms"]["windows"])
        self.assertEqual(third["platforms"]["macos"]["version"], "20261231-10")

    def test_older_versions_and_malformed_tags_are_rejected(self):
        published = self.publish("macos", "20261231-10", ["arm64.zip"])
        for version in ("20261231-10", "20261231-9", "20261230-11"):
            with self.subTest(version=version), self.assertRaises(SystemExit):
                self.publish("macos", version, ["arm64.zip"], published)
        for tag in ("v20261231-1", "macos-20261331-1", "macos-20261231-0", "macos-20261231", "macos-20261231-1\n"):
            with self.subTest(tag=tag), self.assertRaises(SystemExit):
                manifest.tag_version(tag, "macos")

    def test_unknown_published_format_is_never_overwritten(self):
        with self.assertRaises(SystemExit):
            self.publish("macos", "20261231-1", ["arm64.zip"], {"schema": 2, "platforms": {}})


if __name__ == "__main__":
    unittest.main()
