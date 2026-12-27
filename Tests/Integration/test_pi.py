"""Exercise Pi cutover and recovery with temporary HOME, fake systemctl and fake curl.
Execute from the Fastway repository root. Operates on dummy files only.
"""
import os
import pathlib
import subprocess
import tempfile
import unittest

class PiCutover(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = pathlib.Path(tmp.name)
        self.stage = self.root/"candidate"
        self.units = self.root/".config/systemd/user"
        self.bin = self.root/"mockbin"
        self.src = pathlib.Path("scripts/install-pi.sh").resolve()

        def file(name, body="test fixture", mode=0o644):
            p = self.root/name
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(body)
            p.chmod(mode)
            return p

        self.env = {
            "HOME": str(self.root), "XDG_RUNTIME_DIR": str(self.root/"run"),
            "PATH": f"{self.bin}:/usr/bin:/bin", "LANG": "en_US.UTF-8"
        }
        (self.root/"run").mkdir()
        file(self.stage/"target/release/fastway-core", mode=0o755)
        file(self.stage/"fastway.service")
        file(self.stage/"network-monitor-fastway.conf")
        self.old = file(".local/lib/legacy-proxy/mihomo", mode=0o755)
        self.oldunit = file(self.units/"legacy-proxy.service")
        self.monitor = file(self.units/"network-monitor.service", "[Unit]\nWants=legacy-proxy.service\nAfter=legacy-proxy.service\n")
        self.before = self.monitor.read_bytes()
        self.engine = self.root/".local/bin/fastway-core"
        self.newunit = self.units/"fastway.service"
        self.dropin = self.units/"network-monitor.service.d/50-fastway.conf"
        self.env["FAIL_AT"] = "enable-check"
        self.enabled = file("legacy-proxy.service.enabled")
        self.active = file("legacy-proxy.service.active")
        file("network-monitor.service.active")
        file(self.bin/"systemctl", """#!/bin/bash
echo "$*" >> "$HOME/commands"
unit="$HOME/${!#}"
case "$2" in
    is-enabled)
        if [[ "$3" == fastway.service && "$FAIL_AT" == "enable-check" ]]; then
            echo disabled; exit 1
        fi
        if [[ -f "$unit.enabled" ]]; then echo enabled; else echo disabled; exit 1; fi ;;
    is-active) test -f "$unit.active" ;;
    enable) touch "$unit.enabled" ;;
    disable)
        rm -f "$unit.enabled"
        if [[ "$3" == --now ]]; then rm -f "$unit.active"; fi ;;
    start|restart)
        [[ "$3" == "fastway.service" && "$FAIL_AT" == "start" ]] && exit 2
        [[ "$3" == "legacy-proxy.service" && "$FAIL_AT" == "rollback" ]] && exit 2
        touch "$unit.active" ;;
    stop) rm -f "$unit.active" ;;
    show)
        if [[ "$FAIL_AT" == late || "$FAIL_AT" == rollback ]]; then
            test ! -e "$HOME/.local/lib/legacy-proxy/mihomo" && touch "$HOME/removed"
            exit 1
        fi ;;
esac
""", 0o755)
        file(self.bin/"install", """#!/bin/bash
if [[ "$FAIL_AT" == dropin && "$*" == *network-monitor-fastway.conf* ]]; then exit 3; fi
exec /usr/bin/install "$@"
""", 0o755)
        file(self.bin/"curl", """#!/bin/bash
case "$*" in
    *localhost/status*) echo '{"proxyPort":7890,"unsupportedCount":0,"groups":[{"name":"OpenAI / Codex","nodes":[1]}]}' ;;
    *status/network*)
        echo "${!#}" >> "$HOME/monitor-requests"
        echo '{"traffic_online":true,"metadata_online":true,"metadata":{"total_nodes":1}}' ;;
    *api.openai.com*) echo 401 ;;
    *) echo 204 ;;
esac
""", 0o755)
        file(self.bin/"sleep", "#!/bin/bash\nexit 0\n", 0o755)

    def install(self, fail=True):
        result = subprocess.run(["/bin/bash", str(self.src), str(self.stage)], cwd=self.root, env=self.env,
                                capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode != 0, fail, result.stdout + result.stderr)
        return result

    def test_missing_dropin_does_not_leave_stale_unit(self):
        (self.stage/"network-monitor-fastway.conf").unlink()
        failure = self.install()
        self.assertIn("network-monitor-fastway.conf", failure.stderr)
        self.assertFalse((self.units/"fastway.service").exists(), "retry blocked by already existing fastway.service")

    def test_failed_final_enable_check_preserves_original(self):
        self.install()
        self.assertEqual(set((self.root/"monitor-requests").read_text().splitlines()),
                         {"http://127.0.0.1:8080/status/network"})
        commands = (self.root/"commands").read_text()
        self.assertIn("is-enabled fastway.service", commands)
        self.assertTrue(self.old.is_file() and self.oldunit.is_file(), "old binary/unit removed before final check")
        self.assertEqual(self.before, self.monitor.read_bytes())


    def assert_recovered(self):
        self.assertEqual(self.monitor.read_bytes(), self.before)
        self.assertTrue(self.old.is_file() and self.oldunit.is_file())
        self.assertTrue(self.active.exists())
        self.assertFalse(self.newunit.exists())
        self.assertFalse(self.dropin.exists())
        self.assertFalse((self.root/"fastway.service.active").exists())
        self.assertFalse(list(self.stage.glob("fastway-backup.*")))

    def test_partial_publish_preserves_previous_binary_and_allows_retry(self):
        self.engine.parent.mkdir(parents=True)
        self.engine.write_text("previous version")
        self.engine.chmod(0o751)
        self.env["FAIL_AT"] = "dropin"
        failure = self.install()
        self.assertIn("Original files and services verified", failure.stderr)
        self.assert_recovered()
        self.assertEqual(self.engine.read_text(), "previous version")
        self.assertEqual(self.engine.stat().st_mode & 0o777, 0o751)
        self.env["FAIL_AT"] = ""
        self.install(fail=False)
        self.assertEqual(self.engine.read_bytes(), (self.stage/"target/release/fastway-core").read_bytes())

    def test_start_failure_restores_running_but_disabled_original(self):
        self.enabled.unlink()
        self.env["FAIL_AT"] = "start"
        self.install()
        self.assert_recovered()
        self.assertFalse(self.enabled.exists())
        self.assertFalse(self.engine.exists())

    def test_late_failure_after_original_removed(self):
        self.env["FAIL_AT"] = "late"
        self.install()
        self.assertTrue((self.root/"removed").exists())
        self.assertTrue(self.enabled.exists())
        self.assert_recovered()

    def test_failed_rollback_reports_error_and_keeps_private_backups(self):
        self.env["FAIL_AT"] = "rollback"
        result = self.install()
        self.assertIn("Recovery incomplete", result.stderr)
        self.assertNotIn("Original files and services verified", result.stderr)
        backup, = self.stage.glob("fastway-backup.*")
        self.assertEqual(backup.stat().st_mode & 0o777, 0o700)
        self.assertEqual((backup/"network-monitor.service").read_bytes(), self.before)
        self.assertTrue((backup/"mihomo").exists())

    def test_success_only_removes_old_paths_after_verification(self):
        self.env["FAIL_AT"] = ""
        self.env["FASTWAY_MONITOR_URL"] = "http://monitor.test:8080/status/network"
        self.install(fail=False)
        self.assertEqual(set((self.root/"monitor-requests").read_text().splitlines()),
                         {self.env["FASTWAY_MONITOR_URL"]})
        commands = (self.root/"commands").read_text()
        self.assertGreaterEqual(commands.count("is-enabled fastway.service"), 2)
        self.assertTrue(self.engine.exists() and self.newunit.exists() and self.dropin.exists())
        self.assertFalse(self.old.exists() or self.oldunit.exists())
        self.assertNotIn("legacy-proxy.service", self.monitor.read_text())
        self.assertIn("After=fastway.service", self.monitor.read_text())
        backup, = self.stage.glob("fastway-backup.*")
        self.assertEqual((backup/"enabled-state").read_text(), "enabled\n")


if __name__ == "__main__":
    unittest.main()
