import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

from test_private_proxy import LOCAL, SERVER


ROOT = Path(__file__).resolve().parents[2]


class LocalCLI(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)

    def cli(self, *args, expect=0):
        env = dict(os.environ, HOME=str(self.home), PATH=str(self.home / "empty-path"))
        result = subprocess.run([Path(SERVER).resolve(), *args], cwd=self.home, env=env,
                                capture_output=True, text=True, timeout=10)
        if "--json" in args:
            self.assertFalse(result.stderr, "JSON mode wrote to stderr")
        self.assertEqual(result.returncode, expect, result.stderr)
        return result.stdout

    def report(self, *args, expect=0):
        output = self.cli(*args, expect=expect)
        self.assertFalse("-----BEGIN" in output, "JSON contains PEM data")
        report = json.loads(output)
        self.assertIs(report["ok"], expect == 0)
        if expect:
            self.assertIsInstance(report["error"], str)
            self.assertTrue(report["error"].strip())
        return report


class PrivateCLITests(LocalCLI):
    def test_help_and_protocol_discovery_need_no_credentials(self):
        help_text = self.cli("--help")
        for command in ("plan", "profile", "unit", "preflight", "install", "status", "verify",
                        "start", "stop", "restart", "enable", "disable", "workers", "config",
                        "protocols", "identity", "doctor", "logs"):
            self.assertIn(command, help_text)
        protocols = self.report("--json", "protocols", "list")["protocols"]
        self.assertEqual(self.report("--list-protocols", "--json")["protocols"], protocols)
        self.assertEqual(self.report("--json", "--help")["help"], help_text)
        self.assertEqual(self.report("--version", "--json")["version"], self.cli("--version").split()[1])
        self.assertEqual(len({row["id"] for row in protocols}), 21)
        self.assertCountEqual([(row["id"], row["group"], row["label"]) for row in protocols],
                              [tuple(line.split("\t")) for line in self.cli("--list-protocols").splitlines()[1:]])

    def test_local_outputs_preserve_legacy_defaults(self):
        plan = self.report("plan", "--json")
        self.assertEqual(plan["mode"], "legacy")
        self.assertEqual(plan["listen"], "0.0.0.0:443")
        self.assertEqual(plan["listeners"], ["tcp:443"])
        self.assertEqual(plan["groups"], {"legacy": ["tcp:443"]})
        self.assertEqual(plan["processes"], 1)
        self.assertEqual(plan["workers_per_group"], 1)
        self.assertEqual(plan["worker_children"], 0)
        self.assertEqual(plan["supervisors"], 0)
        self.assertIsNone(plan["udp_ports"])
        self.assertIsNone(plan["multi_port"])
        self.assertEqual(self.cli("unit"), (ROOT / "deploy/fastway-server.service").read_text())
        profile = self.cli("profile", LOCAL)
        self.assertIn(f"server: {LOCAL}, port: 443", profile)
        self.assertNotIn("udp:", profile)
        self.assertNotIn("multi-port", profile)
        self.assertEqual(list(self.home.iterdir()), [])

    def test_unified_outputs_share_topology_and_forwarding(self):
        opts = ["--unified", "--workers", "3", "--multi-port", "9443", "--udp-ports", "443,3478-3481",
                "--listen", f"{LOCAL}:1443"]
        plan = self.report("--json", "plan", *opts)
        self.assertEqual(plan["mode"], "unified")
        self.assertEqual(plan["groups"], {"primary": ["tcp:1443"], "hysteria2": ["udp:1443"],
                                          "multi": ["tcp:9443", "udp:9443"]})
        self.assertEqual(plan["listeners"], ["tcp:1443", "udp:1443", "tcp:9443", "udp:9443"])
        self.assertEqual(plan["workers_per_group"], 3)
        self.assertEqual(plan["worker_children"], 9)
        self.assertEqual(plan["supervisors"], 1)
        self.assertEqual(plan["processes"], 10)
        self.assertEqual(plan["udp_ports"], "443,3478-3481")
        self.assertEqual(plan["multi_port"], 9443)
        unit = self.cli("unit", *opts)
        self.assertEqual(self.report("unit", *opts, "--json")["unit"], unit)
        self.assertEqual(unit.count("ExecStart="), 1)
        self.assertIn("--unified --workers 3 --multi-port 9443 --udp-ports 443,3478-3481", unit)
        self.assertIn(f"--listen {LOCAL}:1443 --credentials-dir %t/fastway-server", unit)
        profile = self.cli("profile", LOCAL, *opts)
        self.assertEqual(self.report("--json", "profile", LOCAL, *opts)["profile"], profile)
        self.assertIn("x-fastway-multi-port: 9443\n", profile)
        self.assertIn(f"server: {LOCAL}, port: 1443, network: h2, udp: true", profile)
        self.assertEqual(list(self.home.iterdir()), [])

    def test_unified_defaults_keep_udp_forwarding_off_and_systemd_hardened(self):
        self.assertIn("udp:8443", self.cli("plan", "--unified"))
        unit = self.cli("unit", "--unified")
        self.assertIn("--unified --workers 1 --multi-port 8443", unit)
        self.assertNotIn("--udp-ports", unit)
        profile = self.cli("profile", LOCAL, "--unified")
        self.assertIn("x-fastway-multi-port: 8443\n", profile)
        self.assertNotIn("udp:", profile)
        for line in ("Type=notify", "NotifyAccess=main", "TasksMax=192", "MemoryMax=576M",
                     "DynamicUser=yes", "SystemCallFilter=@system-service", "ProtectSystem=strict"):
            self.assertIn(line, unit.splitlines())
        limit = self.cli("unit", "--unified", "--workers", "8", "--multi-port", "65535")
        self.assertIn("--workers 8 --multi-port 65535", limit)

    def test_invalid_options_fail_before_activation(self):
        for flags in (["--workers", "2"], ["--multi-port", "8443"], ["--udp-ports", "53"],
                      ["--unified", "--workers", "02"], ["--unified", "--workers", "9"],
                      ["--unified", "--multi-port", "443"], ["--unified", "--unified"],
                      ["--unified", "--workers", "1", "--workers", "2"],
                      ["--listen", "localhost:443"], ["--listen", f"{LOCAL}:0"],
                      ["--unified", "--listen", f"{LOCAL}:8443"]):
            with self.subTest(flags=flags):
                self.report("plan", *flags, "--json", expect=2)
        for value in ("0", "9", "01", "２", "+1", "bad"):
            with self.subTest(value=value):
                self.report("--json", "workers", "scale", value, expect=2)
                self.report("scale", value, "--json", expect=2)
        for command in (["install"], ["preflight", "--invalid"], ["profile", "invalid"],
                        ["profile", LOCAL, "--installed", "--unified"], ["config", "set"],
                        ["logs", "--lines", "1001"], ["config", "validate", "--unified"],
                        ["identity", "issue"], ["config", "validate", "--credentials-dir"],
                        ["install", "gateway", LOCAL, "binary"], ["logs", "--lines", "bad"]):
            with self.subTest(command=command):
                self.report(*command, "--json", expect=2)
        self.assertEqual(list(self.home.iterdir()), [])
