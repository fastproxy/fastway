"""Packaging checks use synthetic metadata and never download assets."""
import hashlib
import io
from pathlib import Path
import plistlib
import runpy
import tarfile
import tempfile
import unittest
from unittest import mock


class Distribution(unittest.TestCase):
    def test_license_gate_covers_transitive_and_build_dependencies(self):
        helper = runpy.run_path("scripts/distribution-notices.py")

        def dependency(name, kind=None):
            return {"pkg": name, "dep_kinds": [{"kind": kind}]}

        nodes = {
            "core": [dependency("library"), dependency("compiler", "build"), dependency("test", "dev")],
            "library": [dependency("old")],
            "compiler": [dependency("library")],
            "old": [], "test": [],
        }
        packages = [{"id": name, "manifest_path": f"/fixture/{name}/Cargo.toml", "name": name,
                     "version": "1", "license": "MIT OR Apache-2.0"} for name in nodes]
        info = {"packages": packages, "resolve": {"root": "core",
                "nodes": [{"id": name, "deps": edges} for name, edges in nodes.items()]}}
        selected = list(helper["graph"](info))
        self.assertCountEqual([item["name"] for item in selected], ["library", "compiler", "old"])
        for package in selected:
            helper["validate"](package)
            for license_name in ["GPL-3.0-or-later", "AGPL-3.0-only", "MIT AND GPL-2.0", None]:
                with self.subTest(package=package["name"], license=license_name):
                    with self.assertRaises(SystemExit):
                        helper["validate"]({**package, "license": license_name})

    def test_offline_build_rejects_missing_and_changed_rule_data_before_copying(self):
        helper = runpy.run_path("scripts/bundle-rules.py")
        with tempfile.TemporaryDirectory() as folder, mock.patch("subprocess.run") as network:
            root = Path(folder)
            cache = root / "cache"
            dest = root / "resources"
            with self.assertRaisesRegex(SystemExit, "Missing offline asset"):
                helper["install"](dest, cache, True)
            name = next(iter(helper["ASSETS"]))
            (cache / name).write_bytes(b"bad download")
            with self.assertRaisesRegex(SystemExit, "SHA-256"):
                helper["install"](dest, cache, True)
            self.assertFalse((dest / name).exists())
            network.assert_not_called()


class LinuxPackages(unittest.TestCase):
    target = "aarch64-unknown-linux-musl"
    matching = "ELF 64-bit LSB executable, ARM aarch64, statically linked"

    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.release = self.root / self.target / "release"
        self.release.mkdir(parents=True)
        for name in ("fastway-core", "fastway-server"):
            (self.release / name).write_bytes(name.encode())
        (self.root / "LICENSE").write_bytes(b"fixture license")
        (self.root / "Resources").mkdir()
        info = {"CFBundleShortVersionString": "1.0", "CFBundleVersion": "12"}
        (self.root / "Resources/Info.plist").write_bytes(plistlib.dumps(info))
        self.package = runpy.run_path("scripts/package-linux.py")["main"]

    def build(self, output, description=matching):
        def notices(cmd, *, check):
            self.assertTrue(check)
            self.assertEqual(cmd[4:7], ["--target", self.target, "--output"])
            cmd[-1].write_text(cmd[3])

        args = ["package-linux.py", "--target-dir", str(self.root), "--target", self.target,
                "--output", str(output)]
        with (mock.patch.dict(self.package.__globals__, ROOT=self.root), mock.patch("sys.argv", args),
              mock.patch("sys.stderr", io.StringIO()), mock.patch("sys.stdout", io.StringIO()),
              mock.patch("subprocess.check_output", return_value=description),
              mock.patch("subprocess.run", side_effect=notices)):
            self.package()

    def test_matching_payloads_notices_permissions_and_reproducible_hashes(self):
        name = "Fastway-1.0-12-" + self.target
        a, b = self.root / "a", self.root / "b"
        self.build(a)
        self.build(b)
        archive = a / (name + ".tar.gz")
        self.assertEqual(archive.read_bytes(), (b / archive.name).read_bytes())
        outer = hashlib.sha256(archive.read_bytes()).hexdigest()
        self.assertEqual((a / "SHA256SUMS").read_text(), f"{outer}  {archive.name}\n")
        with tarfile.open(archive) as package:
            data = {}
            for member in package:
                leaf = Path(member.name).name
                self.assertTrue(member.isfile())
                self.assertEqual(member.name, name + "/" + leaf)
                self.assertNotIn(leaf, data)
                self.assertEqual(member.mode, 0o755 if leaf.startswith("fastway-") else 0o644)
                data[leaf] = package.extractfile(member).read()
        checks = data.pop("SHA256SUMS").decode()
        self.assertEqual(checks, "".join(f"{hashlib.sha256(v).hexdigest()}  {k}\n" for k, v in data.items()))
        self.assertEqual(data["LICENSE"], b"fixture license")
        self.assertEqual(data["ThirdParty-fastway-core.txt"], b"--core")
        self.assertEqual(data["ThirdParty-fastway-server.txt"], b"--gateway")
        self.assertEqual(data["fastway-core"], b"fastway-core")
        self.assertEqual(data["fastway-server"], b"fastway-server")
        self.assertIn(self.target.encode(), data["README.txt"])

    def test_incompatible_or_incomplete_release_leaves_no_output(self):
        output = self.root / "dist"
        for description in ["ELF 64-bit LSB executable, x86-64, statically linked",
                            "ELF 64-bit LSB executable, ARM aarch64, ld-linux-aarch64.so.1"]:
            with self.assertRaisesRegex(SystemExit, "Expected " + self.target):
                self.build(output, description)
            self.assertFalse(output.exists())
        (self.release / "fastway-server").unlink()
        with self.assertRaisesRegex(SystemExit, "Build fastway-server"):
            self.build(output)
        self.assertFalse(output.exists())

    def test_existing_directory_and_dangling_link_are_preserved(self):
        output = self.root / "dist"
        output.mkdir()
        with self.assertRaises(SystemExit):
            self.build(output)
        self.assertEqual(list(output.iterdir()), [])
        link = self.root / "other"
        link.symlink_to(output / "missing")
        with self.assertRaises(SystemExit):
            self.build(link)
        self.assertEqual(link.readlink(), output / "missing")
        self.assertEqual(list(output.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
