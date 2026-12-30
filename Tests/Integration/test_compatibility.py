"""Offline imports and rule decisions through the release core on loopback."""
import contextlib
import ctypes
import json
import os
import pathlib
import re
import socketserver
import subprocess
import sys
import tempfile
import time
import unittest

from test_core import CatalogSubscription, Engine, Node, by_file, by_provider, group, node, server, verify


def executable():
    if sys.platform == "darwin":
        buffer = ctypes.create_string_buffer(4096)
        assert ctypes.CDLL("/usr/lib/libproc.dylib").proc_pidpath(os.getpid(), buffer, len(buffer)) > 0
        return pathlib.Path(os.fsdecode(buffer.value))
    return pathlib.Path("/proc/self/exe").resolve()


class RuleCompatibility(unittest.TestCase):
    def setUp(self):
        self.ctx = contextlib.ExitStack()
        self.addCleanup(self.ctx.close)
        self.root = pathlib.Path(self.ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp")))
        a = self.ctx.enter_context(server(Node, "A"))
        b = self.ctx.enter_context(server(Node, "B"))
        self.base = {"proxies": [node("A", a), node("B", b)], "proxy-groups": [group("G", ["A", "B"])]}
        self.profile = {**self.base, "rules": ["MATCH,A"]}
        self.engine = Engine(self.root, self.profile, {})

    def prepare(self, rules, **options):
        self.profile = {**self.base, "rules": rules, **options}
        self.engine.config.write_text(json.dumps(self.profile))

    def start(self, rules, **options):
        self.prepare(rules, **options)
        self.assertEqual(self.engine.check(), 0)
        self.engine.start(self.ctx)

    def identify(self, host="resource.test", port=443):
        with verify.socks(self.engine.proxy, host, port) as sock:
            sock.sendall(b"identify\n")
            return verify.receive(sock, 2)

    def test_download_requires_exact_node_and_never_uses_an_alternative(self):
        class Refuse(socketserver.StreamRequestHandler):
            def handle(self):
                self.server.hits.append(self.rfile.readline(512).split()[:2])
                self.wfile.write(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")

        a = self.ctx.enter_context(server(Refuse))
        b = self.ctx.enter_context(server(Refuse))
        self.base["proxies"] = [node("A", a), node("B", b)]
        self.start(["MATCH,G"])
        self.assertEqual(self.engine.api("/groups/G/selection", "PUT", {"name": "B"})[0], 204)
        current = self.engine.status()["groups"][0]
        ids = {n["name"]: n["nodeId"] for n in current["nodes"]}
        path = "/groups/G/nodes/A/download"
        self.assertEqual(self.engine.api(path, "POST", {"nodeId": ids["B"]})[0], 502)
        self.assertNotEqual(self.engine.api(path, "POST", {"nodeId": ids["A"], "url": "https://unused.invalid"})[0], 200)
        self.assertEqual(a.hits + b.hits, [])
        self.assertEqual(self.engine.api(path, "POST", {"nodeId": ids["A"]})[0], 502)
        self.assertEqual(a.hits, [[b"CONNECT", b"speed.cloudflare.com:443"]])
        self.assertEqual(b.hits, [])
        self.assertEqual(self.engine.status()["groups"][0]["fixed"], "B")

    def test_saved_selection_survives_a_restart_but_not_an_endpoint_or_group_change(self):
        self.base["proxy-groups"] = [group("G", ["A", "B", "DIRECT"]), group("Second", ["A", "B"])]
        self.start(["MATCH,G"])
        select = "/groups/G/selection"
        self.assertEqual(self.engine.api(select, "PUT", {"name": "B"})[0], 204)
        identity = self.engine.status()["groups"][0]["fixedIdentity"]
        self.assertRegex(identity, r"^[0-9a-f]{64}$")
        self.assertEqual(self.engine.api(select, "PUT", {"name": "DIRECT"})[0], 204)
        self.assertNotIn("fixedIdentity", self.engine.status()["groups"][0])
        self.assertEqual(self.engine.api(select, "DELETE")[0], 204)
        self.assertNotIn("fixedIdentity", self.engine.status()["groups"][0])

        def launch(nodes):
            directory = self.ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp"))
            engine = Engine(directory, {**self.profile, "proxies": nodes}, {})
            engine.start(self.ctx)
            return engine

        a, b = self.base["proxies"]
        other = launch([b, a])
        self.assertEqual(other.identify(), "A")
        choice = {"name": "B", "identity": identity}
        self.assertEqual(other.api("/selections/restore", "PUT", {"G": choice, "Second": choice})[0], 400)
        self.assertEqual(other.identify(), "A")
        self.assertEqual(other.api("/selections/restore", "PUT", {"G": choice})[0], 204)
        self.assertEqual(other.identify(), "B")
        self.assertEqual(other.status()["groups"][0]["fixedIdentity"], identity)
        changed = launch([a, dict(b, port=a["port"])])
        self.assertEqual(changed.api("/selections/restore", "PUT", {"G": choice})[0], 400)
        self.assertIsNone(changed.status()["groups"][0]["fixed"])

    def test_saved_selection_limit_accepts_64_groups_without_relaxing_other_controls(self):
        names = [f"Group-{i:02d}" for i in range(65)]
        self.base["proxy-groups"] = [group(name, ["A", "B"]) for name in names]
        self.start(["MATCH,Group-00"])
        for name in names:
            self.assertEqual(self.engine.api(f"/groups/{name}/selection", "PUT", {"name": "B"})[0], 204)
        choices = {g["name"]: {"name": "B", "identity": g["fixedIdentity"]}
                   for g in self.engine.status()["groups"]}
        for name in names:
            self.assertEqual(self.engine.api(f"/groups/{name}/selection", "DELETE")[0], 204)
        restore = "/selections/restore"
        self.assertNotEqual(self.engine.api(restore, "PUT", choices)[0], 204)
        self.assertEqual(self.engine.identify(), "A")
        del choices[names[-1]]
        self.assertGreater(len(json.dumps(choices)), 4096)
        self.assertEqual(self.engine.api(restore, "PUT", choices)[0], 204)
        self.assertEqual(self.engine.identify(), "B")
        self.assertEqual(sum(g["fixed"] == "B" for g in self.engine.status()["groups"]), 64)
        self.assertEqual(self.engine.api(restore, "PUT", {"G": {"name": "A", "identity": "f" * 65536}})[0], 413)
        self.assertEqual(self.engine.api("/groups/Group-00/selection", "PUT", {"name": "B" * 4096})[0], 413)

    def test_bound_selection_keeps_the_endpoint_until_explicit_release(self):
        a, b = self.base["proxies"]
        profile = {"proxy-providers": {"P": by_file("P")}, "proxy-groups": [by_provider("G", "P")],
                   "rules": ["MATCH,G"]}
        engine = Engine(self.root, profile, {"P": [a, b]})
        engine.start(self.ctx)
        select = "/groups/G/selection"
        self.assertEqual(engine.api(select, "PUT", {"name": "B"})[0], 204)
        identity = engine.status()["groups"][0]["fixedIdentity"]
        bind = {"identity": identity, "remember": True}
        self.assertEqual(engine.api(select, "PATCH", dict(bind, identity="stale"))[0], 400)
        self.assertEqual(engine.api(select, "PATCH", bind)[0], 204)
        engine.write_nodes("P", [b, a])
        self.assertEqual(engine.api("/subscriptions/P", "PUT")[0], 204)
        for replacement in (dict(b, tls=True), dict(b, port=a["port"])):
            engine.write_nodes("P", [a, replacement])
            self.assertNotEqual(engine.api("/subscriptions/P", "PUT")[0], 204)
            self.assertEqual(engine.identify(), "B")
        self.assertEqual(engine.api(select, "PATCH", dict(bind, remember=False))[0], 204)
        self.assertEqual(engine.api("/subscriptions/P", "PUT")[0], 204)
        self.assertEqual(engine.identify(), "A")
        self.assertEqual(engine.api(select, "PATCH", bind)[0], 400)
        engine.write_nodes("P", [a, b])
        self.assertEqual(engine.api("/subscriptions/P", "PUT")[0], 204)
        choice = {"name": "B", "identity": identity}
        self.assertEqual(engine.api("/selections/restore", "PUT", {"G": choice})[0], 204)
        engine.write_nodes("P", [a, dict(b, port=a["port"])])
        self.assertNotEqual(engine.api("/subscriptions/P", "PUT")[0], 204)
        self.assertEqual(engine.api(select, "DELETE")[0], 204)
        self.assertEqual(engine.api("/subscriptions/P", "PUT")[0], 204)

    def test_mixed_process_and_geo_rules_see_the_client(self):
        path = executable()
        unmatched = [f"PROCESS-NAME,unused-{i},REJECT" for i in range(10)]
        rules = [*unmatched, f"PROCESS-NAME,{path.name},B", "GEOIP,private,REJECT", "MATCH,A"]
        self.start(rules)
        self.assertEqual(self.engine.identify(), "B")
        self.assertEqual(self.identify(), b"B\n")
        for test, expected in ((f"PROCESS-PATH,{path}", b"B\n"),
                               (f"PROCESS-PATH,/none/{path.name}", b"A\n"),
                               (f"PROCESS-PATH-WILDCARD,*/{path.name}", b"B\n"),
                               ("PROCESS-NAME-WILDCARD,?*", b"B\n"),
                               ("PROCESS-NAME-WILDCARD,not-this*", b"A\n"),
                               (f"PROCESS-PATH-REGEX,^.+/{re.escape(path.name)}$", b"B\n"),
                               (r"PROCESS-NAME-REGEX,^[^/]{1,128}$", b"B\n"),
                               (r"PROCESS-NAME-REGEX,^Helper\(.*", b"A\n"),
                               (r"AND,((PROCESS-NAME-REGEX,^[^(]+$),(NETWORK,tcp))", b"B\n"),
                               (f"AND,((PROCESS-NAME,{path.name}),(NETWORK,tcp))", b"B\n"),
                               (f"NOT,((PROCESS-NAME,{path.name}))", b"A\n")):
            with self.subTest(rule=test.split(",")[0]):
                self.assertEqual(self.engine.reload({**self.base, "rules": [test + ",B", "MATCH,A"]}), 204)
                self.assertEqual(self.identify(), expected)
        self.assertEqual(self.engine.reload({**self.base, "rules": ["PROCESS-NAME-REGEX,[,DIRECT"]}), 400)
        self.assertEqual(self.identify(), b"A\n")

    def test_country_and_site_data_obey_order_and_no_resolve(self):
        (self.root / "geoip.yaml").write_text("ZZ: [192.0.2.0/24, '2001:db8::/32']\n")
        (self.root / "geosite.yaml").write_text("TEST: [example.test, 'full:exact.test']\n")
        self.start(["DOMAIN,keep.example.test,A", "GEOSITE,test,B", "GEOIP,zz,B,no-resolve",
                    "GEOIP,private,B,no-resolve", "MATCH,A"])
        for host in ["www.example.test", "exact.test", "192.0.2.5", "2001:db8::3", "127.0.0.1"]:
            self.assertEqual(self.identify(host), b"B\n")
        for host in ["keep.example.test", "notexample.test", "not.exact.test", "192.0.3.1", "resource.test"]:
            self.assertEqual(self.identify(host), b"A\n")

    def test_reload_keeps_local_databases_even_when_another_default_exists(self):
        ip = self.root / "geoip.yaml"
        site = self.root / "geosite.yaml"
        ip.write_text("CN: [192.0.2.0/24]\n")
        site.write_text("CN: [local.test]\n")
        self.start(["GEOSITE,cn,B", "GEOIP,cn,B,no-resolve", "MATCH,A"])
        for file, replacement in [(site, "CN: [other.test]\n"), (ip, "CN: [192.0.3.0/24]\n")]:
            with self.subTest(file=file.name):
                data = file.read_text()
                file.unlink()
                file.with_suffix(".yml").write_text(replacement)
                self.assertEqual(self.engine.reload(self.profile), 400)
                self.assertEqual(self.identify("local.test"), b"B\n")
                self.assertEqual(self.identify("192.0.2.5"), b"B\n")
                file.write_text(data)
                self.assertEqual(self.engine.reload(self.profile), 204)
        site.write_text("CN: [other.test]\n")
        self.assertEqual(self.engine.reload(self.profile), 204)
        self.assertEqual(self.identify("local.test"), b"A\n")
        self.assertEqual(self.identify("other.test"), b"B\n")

    def test_file_inline_and_classical_provider_decisions(self):
        (self.root / "sites.txt").write_text("# synthetic\n+.sites.test\nexact.test\n")
        sources = {
            "sites": {"type": "file", "behavior": "domain", "format": "text", "path": "sites.txt"},
            "ips": {"type": "inline", "behavior": "ipcidr", "payload": ["192.0.2.0/24"]},
            "rules": {"type": "inline", "behavior": "classical",
                      "payload": ["DOMAIN-SUFFIX,company.test", "AND,((NETWORK,tcp),(DST-PORT,9443))"]},
        }
        self.start(["RULE-SET,sites,B", "RULE-SET,ips,B,no-resolve", "RULE-SET,rules,B", "MATCH,A"],
                   **{"rule-providers": sources})
        for host in ["sites.test", "sub.sites.test", "exact.test", "192.0.2.5", "vpn.company.test"]:
            self.assertEqual(self.identify(host), b"B\n")
        self.assertEqual(self.identify(port=9443), b"B\n")
        self.assertEqual(self.identify(), b"A\n")
        self.assertEqual(self.engine.reload({**self.profile, "rules": ["RULE-SET,missing,DIRECT"]}), 400)
        self.assertEqual(self.identify("sites.test"), b"B\n")
        (self.root / "sites.txt").unlink()
        self.assertEqual(self.engine.reload(self.profile), 400)
        self.assertEqual(self.identify("sites.test"), b"B\n")
        (self.root / "sites.txt").write_text("only.other.test\n")
        self.assertEqual(self.engine.reload(self.profile), 204)
        self.assertEqual(self.identify("sites.test"), b"A\n")
        self.assertEqual(self.identify("only.other.test"), b"B\n")

    def test_missing_or_invalid_data_never_silently_bypasses_policy(self):
        for name, data in (
            ("absent", {"type": "file", "behavior": "domain", "path": "missing.yaml"}),
            ("bad", {"type": "inline", "behavior": "ipcidr", "payload": ["invalid"]}),
            ("cycle", {"type": "inline", "behavior": "classical", "payload": ["RULE-SET,cycle"]}),
            ("escape", {"type": "file", "behavior": "domain", "path": "../outside.yaml"}),
        ):
            self.prepare([f"RULE-SET,{name},REJECT", "MATCH,DIRECT"], **{"rule-providers": {name: data}})
            self.assertNotEqual(self.engine.check(), 0)
        self.prepare(["GEOIP,ZZ,REJECT", "MATCH,DIRECT"], **{"x-fastway-geoip": "missing.dat"})
        self.assertNotEqual(self.engine.check(), 0)

    def test_unavailable_primary_cannot_turn_into_direct_on_import(self):
        self.base["proxies"].insert(0, {
            "name": "legacy", "type": "ssr", "server": "127.0.0.1", "port": 1,
            "cipher": "aes-256-ctr", "protocol": "auth_unsupported", "password": "fixture",
        })
        for kind in ["select", "fallback", "url-test"]:
            for target in ["DIRECT", "DirectGroup"]:
                with self.subTest(kind=kind, target=target):
                    groups = [dict(group("G", ["legacy", target, "A"]), type=kind),
                              group("DirectGroup", ["DIRECT"])]
                    self.prepare(["MATCH,G"], **{"proxy-groups": groups})
                    self.assertIn("DIRECT", self.report(success=False)["error"])
        self.prepare(["MATCH,G"], **{"proxy-groups": [group("G", ["DIRECT", "legacy"])]})
        warnings = self.report(success=True)["warnings"]
        ssr, = [note for note in warnings if "SSR" in note]
        self.assertIn("混淆", ssr)
        self.assertNotIn("仅支持 plain", ssr)
        self.assertNotIn("fixture", ssr)
        self.base["proxies"][0].update(protocol="auth_chain_f", obfs="tls1.2_ticket_fastauth")
        self.prepare(["MATCH,G"], **{"proxy-groups": [group("G", ["legacy", "DIRECT"])]})
        self.assertFalse(any("SSR" in note for note in self.report(success=True)["warnings"]))

    def test_remote_refresh_is_offline_at_check_and_preserves_last_good(self):
        sub = self.ctx.enter_context(server(CatalogSubscription))
        sub.status = "200 OK"
        sub.body = b"payload: ['+.test']\n"
        providers = {"test": {"type": "http", "behavior": "domain", "interval": 3600,
                              "url": f"http://127.0.0.1:{sub.port}/rules"}}
        self.prepare(["RULE-SET,test,B", "MATCH,A"], **{"rule-providers": providers})
        self.assertEqual(self.engine.check(), 0)
        self.assertEqual(sub.hits, [])
        self.engine.start(self.ctx)
        self.assertEqual(self.engine.identify(), "B")
        self.assertEqual(sub.hits, [b"/rules"])
        sub.body = b"not a rule set"
        self.assertEqual(self.engine.api("/providers/rules/test", "PUT")[0], 502)
        self.assertEqual(self.engine.identify(), "B")
        sub.body = b"payload: ['+.other.test']\n"
        self.assertEqual(self.engine.api("/providers/rules/test", "PUT")[0], 204)
        self.assertEqual(self.engine.identify(), "A")
        self.assertEqual(self.identify("www.other.test"), b"B\n")
        self.assertEqual(len(sub.hits), 3)
        sub.status = "500 Offline"
        again = Engine(self.root, self.profile, {})
        with contextlib.ExitStack() as ctx:
            again.socket = self.root / "other.sock"
            again.start(ctx)
            self.assertEqual(again.identify(), "A")
        self.assertEqual(len(sub.hits), 3)

    def test_remote_redirect_and_inactive_sources_never_change_the_route(self):
        sub = self.ctx.enter_context(server(CatalogSubscription))
        sub.status = "200 OK"
        sub.body = b"payload: ['+.test']\n"
        providers = {name: {"type": "http", "behavior": "domain",
                            "url": f"http://127.0.0.1:{sub.port}/{name}"}
                     for name in ["active", "unused"]}
        self.start(["RULE-SET,active,B", "MATCH,A"], **{"rule-providers": providers})
        self.assertEqual(self.engine.identify(), "B")
        self.assertEqual(sub.hits, [b"/active"])
        self.assertEqual(self.engine.api("/providers/rules/unused", "PUT")[0], 404)
        sub.status = f"302 Found\r\nLocation: http://127.0.0.1:{sub.port}/unused"
        self.assertEqual(self.engine.api("/providers/rules/active", "PUT")[0], 502)
        self.assertIn("规则集", self.engine.status()["warning"])
        self.assertEqual(self.engine.identify(), "B")
        self.assertEqual(self.engine.reload({**self.profile, "rules": ["MATCH,A"]}), 204)
        self.assertIsNone(self.engine.status()["warning"])
        self.assertEqual(self.engine.api("/providers/rules/active", "PUT")[0], 404)
        self.assertEqual(self.engine.identify(), "A")
        self.assertEqual(sub.hits, [b"/active", b"/active"])

    def test_expired_rule_cache_refreshes_in_background_without_manual_action(self):
        sub = self.ctx.enter_context(server(CatalogSubscription))
        sub.status = "200 OK"
        sub.body = b"payload: ['+.test']\n"
        source = {"type": "http", "behavior": "domain", "interval": 60,
                  "url": f"http://127.0.0.1:{sub.port}/active"}
        self.prepare(["RULE-SET,active,B", "MATCH,A"], **{"rule-providers": {"active": source}})
        with contextlib.ExitStack() as ctx:
            self.engine.start(ctx)
            self.assertEqual(self.engine.identify(), "B")
        cache, = (self.root / ".fastway").glob("rules-*.bin")
        self.assertEqual(cache.stat().st_mode & 0o777, 0o600)
        os.utime(cache, (1, 1))
        sub.body = b"payload: ['+.others.invalid']\n"
        again = Engine(self.root, self.profile, {})
        again.start(self.ctx)
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline and again.identify() == "B":
            time.sleep(.02)
        self.assertEqual(again.identify(), "A")
        self.assertEqual(sub.hits, [b"/active", b"/active"])
        self.assertEqual(cache.read_bytes(), sub.body)

    def test_remote_classical_sources_rebind_together_on_local_geo_reload(self):
        db = self.root / "geoip.yaml"
        db.write_text("ZZ: [192.0.2.0/24]\n")
        providers = {}
        peers = []
        for name, port in (("one", 443), ("two", 8443)):
            sub = self.ctx.enter_context(server(CatalogSubscription))
            peers.append(sub)
            sub.status = "200 OK"
            sub.body = f"payload: ['AND,((DST-PORT,{port}),(GEOIP,ZZ,no-resolve))']\n".encode()
            providers[name] = {"type": "http", "behavior": "classical",
                               "url": f"http://127.0.0.1:{sub.port}/rules"}
        self.start(["RULE-SET,one,B", "RULE-SET,two,B", "MATCH,A"], **{"rule-providers": providers})
        for port in [443, 8443]:
            self.assertEqual(self.identify("192.0.2.5", port), b"B\n")
        db.write_text("ZZ: [192.0.3.0/24]\n")
        self.assertEqual(self.engine.reload(self.profile), 204)
        for port in [443, 8443]:
            self.assertEqual(self.identify("192.0.2.5", port), b"A\n")
            self.assertEqual(self.identify("192.0.3.5", port), b"B\n")
        db.unlink()
        self.assertEqual(self.engine.reload(self.profile), 400)
        for port in [443, 8443]:
            self.assertEqual(self.identify("192.0.3.5", port), b"B\n")
        self.assertEqual([peer.hits for peer in peers], [[b"/rules"], [b"/rules"]])

    def test_import_from_working_directory_with_a_bare_filename(self):
        (self.root / "sites.txt").write_text("+.example.test\n")
        self.prepare(["RULE-SET,local,A", "MATCH,REJECT"], **{"rule-providers": {
            "local": {"type": "file", "behavior": "domain", "format": "text", "path": "sites.txt"}}})
        result = subprocess.run([pathlib.Path(self.engine.command[0]).resolve(), "--config",
                                 self.engine.config.name, "--check-import"],
                                capture_output=True, timeout=10, cwd=self.root)
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual(json.loads(result.stdout)["rules"], 2)

    def report(self, *args, success):
        result = subprocess.run(self.engine.command + ["--check-import", *args],
                                capture_output=True, timeout=10)
        self.assertEqual(result.returncode == 0, success)
        self.assertLessEqual(len(result.stdout), 8192)
        self.assertNotIn(b"REDACT_ME", result.stdout + result.stderr)
        return json.loads(result.stdout)

    def test_import_diagnostic_redacts_unknown_rules_and_preserves_indices(self):
        self.prepare(["DOMAIN,ordinary.test,A", "UNKNOWN-SHAPE,REDACT_ME,B", "MATCH,A"])
        self.assertIn("2", self.report(success=False)["error"])
        self.prepare(["MATCH,A"], script={"code": "REDACT_ME"}, dns={"enable": True})
        info = self.report(success=True)
        self.assertEqual(info["proxies"], 2)
        self.assertIn("script", str(info["warnings"]))
        self.assertIn("dns", str(info["warnings"]))
        self.engine.config.write_text("proxies: [REDACT_ME\n")
        self.assertTrue(self.report(success=False)["error"])

    def test_data_errors_identify_the_rule_but_not_its_source(self):
        self.prepare(["DOMAIN,example.test,A", "RULE-SET,REDACT_ME,B"])
        error = self.report(success=False)["error"]
        self.assertIn("2", error)
        self.assertIn("RULE-SET", error)
        self.prepare(["GEOIP,ZZ,REJECT"], **{"x-fastway-geoip": "REDACT_ME.dat"})
        self.assertIn("GEOIP", self.report(success=False)["error"])
        self.prepare(["DOMAIN,example.test,A", "MATCH,REDACT_ME"])
        self.assertIn("2", self.report(success=False)["error"])
        source = {"type": "http", "behavior": "domain", "url": "http://example.invalid/REDACT_ME"}
        self.prepare(["RULE-SET,test,B"], **{"rule-providers": {"test": source}})
        self.assertIn("HTTPS", self.report(success=False)["error"])
        source["url"] = "https://example.invalid/REDACT_ME"
        self.prepare(["RULE-SET,test,B"], **{"rule-providers": {"test": source}})
        self.assertIn("远程规则集", str(self.report(success=True)["warnings"]))

    def test_script_conversion_and_boundary(self):
        self.engine.config.write_text("mode: rule\nproxies:\n  - { name: A, type: http, server: 127.0.0.1, port: 80 }\n")
        result = subprocess.run(self.engine.command + ["--profile-json"], capture_output=True, timeout=10, check=True)
        self.assertEqual(json.loads(result.stdout)["proxies"][0]["name"], "A")
        original = self.root / "original.json"
        original.write_text(json.dumps(self.base))
        self.prepare(["DOMAIN,company.test,B", "MATCH,A"])
        self.assertEqual(self.report("--scripted", str(original), success=True)["rules"], 2)
        self.prepare(["DOMAIN,REDACT_ME.test,B", "MATCH,DIRECT"])
        changes = self.report("--scripted", str(original), success=True)["warnings"]
        self.assertIn("修改了规则", str(changes))
        self.assertIn("1 条规则指向 DIRECT", str(changes))
        for options in [
            {"proxies": [{"name": "P", "type": "fastway-mtls", "server": "127.0.0.1", "port": 443}]},
            {"proxy-providers": {"p": {"type": "http", "url": "https://unused.invalid/REDACT_ME"}}},
            {"proxy-providers": {"p": {"type": "file", "path": "REDACT_ME.yaml"}}},
            {"x-fastway-geosite": "REDACT_ME.dat"},
            {"x-fastway-standby": {}},
            {"x-fastway-optimized": True},
            {"x-fastway-quic-port": 12345},
            {"dns": {"nameserver": ["REDACT_ME"]}},
            {"script": {"code": "REDACT_ME"}},
            {"proxies": [{**self.base["proxies"][0], "server": "REDACT_ME.invalid"}]},
        ]:
            self.prepare(["MATCH,A"], **options)
            self.assertTrue(self.report("--scripted", str(original), success=False)["error"])


if __name__ == "__main__":
    unittest.main()
