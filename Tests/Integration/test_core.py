"""Fastway local regression tests. Run in the repository root after building Core.

Use python3 Tests/Integration/test_core.py -v.  FASTWAY_CORE_EXECUTABLE can override
the release build. All listeners, providers and upstreams run on loopback.
"""
import base64
import contextlib
import importlib.util
import json
import os
import pathlib
import secrets
import select
import socket
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import urllib.parse
from concurrent.futures import ThreadPoolExecutor, TimeoutError as FutureTimeout

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("verify_core", "scripts/verify-core.py")
verify = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verify)
binary = os.environ.get("FASTWAY_CORE_EXECUTABLE", "Core/target/release/fastway-core")


class LocalServer(socketserver.ThreadingTCPServer):
    daemon_threads = True
    request_queue_size = 64


class LocalServer6(LocalServer):
    address_family = socket.AF_INET6


@contextlib.contextmanager
def server(handler, name="", *, ipv6=False, port=0):
    listener, host = (LocalServer6, "::1") if ipv6 else (LocalServer, "127.0.0.1")
    with listener((host, port), handler) as mock:
        mock.name = name
        mock.port = mock.server_address[1]
        mock.hits = []
        mock.started = threading.Event()
        mock.finish = threading.Event()
        thread = threading.Thread(target=lambda: mock.serve_forever(0.02), daemon=True)
        thread.start()
        try:
            yield mock
        finally:
            mock.finish.set()
            mock.shutdown()
            thread.join(timeout=2)


class Node(socketserver.StreamRequestHandler):
    """Local fake CONNECT upstream. It never resolves or dials a target."""
    def handle(self):
        self.request.settimeout(4)
        first = self.rfile.readline(2048).split()
        if len(first) < 2 or first[0] != b"CONNECT":
            return
        while self.rfile.readline(4096) not in (b"\r\n", b""):
            pass
        self.wfile.write(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        line = self.rfile.readline(2048)
        if line.startswith(b"GET "):
            self.server.hits.append(line.split()[1])
            while self.rfile.readline(4096) not in (b"\r\n", b""):
                pass
            if b" /slow " in line:
                self.server.started.set()
                self.server.finish.wait(timeout=4)
            status = b"503 Down" if b" /fail " in line else b"204 No Content"
            self.wfile.write(b"HTTP/1.1 " + status + b"\r\nContent-Length: 0\r\n\r\n")
        elif line == b"identify\n":
            self.wfile.write(self.server.name.encode() + b"\n")


class Subscription(socketserver.StreamRequestHandler):
    def handle(self):
        self.request.settimeout(4)
        self.rfile.readline(4096)
        while self.rfile.readline(4096) not in (b"\r\n", b""):
            pass
        self.server.hits.append(1)
        if len(self.server.hits) > 1:
            self.server.started.set()
            self.server.finish.wait(timeout=6)
        name = "old" if len(self.server.hits) == 1 else "new"
        body = json.dumps({"proxies": [node(name, self.server.upstream)]}).encode()
        self.wfile.write(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: %d\r\n\r\n" % len(body) + body)


class CatalogSubscription(socketserver.StreamRequestHandler):
    def handle(self):
        self.request.settimeout(4)
        self.server.hits.append(self.rfile.readline(4096).split()[1])
        while self.rfile.readline(4096) not in (b"\r\n", b""):
            pass
        body = getattr(self.server, "body", None)
        if body is None:
            body = json.dumps({"proxies": self.server.nodes}).encode()
        headers = (f"HTTP/1.1 {self.server.status}\r\n"
                   f"Subscription-Userinfo: upload=2; download={len(self.server.hits)}; total=100; expire=1999999999\r\n"
                   f"Content-Length: {len(body)}\r\nConnection: close\r\n\r\n")
        self.wfile.write(headers.encode() + body)


def node(name, mock):
    return {"name": name, "type": "http", "server": "127.0.0.1", "port": mock.port}


def group(name, members, probe="ok", kind="select"):
    return {"name": name, "type": kind, "proxies": members, "url": "http://probe.test/" + probe}


def by_provider(name, provider):
    return dict(group(name, []), use=[provider])


def by_file(name):
    return {"type": "file", "path": name + ".json"}


class Engine:
    def __init__(self, folder, profile, files):
        self.folder = pathlib.Path(folder)
        self.config = self.folder / "profile.json"
        self.socket = self.folder / "api.sock"
        self.token = secrets.token_hex(32)
        self.config.write_text(json.dumps(profile))
        for name, proxies in files.items():
            self.write_nodes(name, proxies)
        self.command = [binary, "--config", str(self.config)]

    def write_nodes(self, source, proxies):
        (self.folder / (source + ".json")).write_text(json.dumps({"proxies": proxies}))

    def check(self):
        return subprocess.run(self.command + ["--check"], capture_output=True, timeout=10).returncode

    def start(self, ctx, *, environment=None):
        env = {k: v for k, v in os.environ.items() if not k.startswith("FASTWAY_")}
        env.update(environment or {})
        env["FASTWAY_CONTROL_TOKEN"] = self.token
        proc = subprocess.Popen(
            self.command + ["--control-port", "0", "--proxy-port", "0", "--supervised",
                            "--control-socket", str(self.socket)],
            env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        ctx.callback(self.stop, proc)
        if not select.select([proc.stdout], [], [], 12)[0]:
            raise TimeoutError("engine not ready")
        ready = json.loads(proc.stdout.readline())
        self.control = ready["controlPort"]
        self.proxy = ready["proxyPort"]
        return proc

    def stop(self, proc):
        proc.stdin.close()
        try:
            status = proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
            raise TimeoutError("supervised core did not stop on stdin EOF") from None
        finally:
            proc.stdout.close()
        if status != 0:
            raise RuntimeError(f"core exited with status {status}")

    def status(self):
        code, body = verify.local_http(self.control, "/status", token=self.token)
        if code != 200:
            raise RuntimeError(code)
        return json.loads(body)

    def api(self, path, method="GET", body=None):
        return verify.unix_http(self.socket, path, method, body)

    def reload(self, profile):
        return self.api("/configs", "PUT", {"payload": json.dumps(profile)})[0]

    def identify(self):
        sock, header = verify.connect(self.proxy, "resource.test:443")
        with sock:
            if "200 OK" not in header:
                return header.splitlines()[0]
            sock.sendall(b"identify\n")
            with sock.makefile("rb") as reader:
                return reader.readline(256).decode().strip()


class CoreIntegration(unittest.TestCase):
    def setUp(self):
        self.ctx = contextlib.ExitStack()
        self.addCleanup(self.ctx.close)
        self.tmp = self.ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp"))
        self.a = self.ctx.enter_context(server(Node, "A"))
        self.b = self.ctx.enter_context(server(Node, "B"))

    def engine(self, profile, files=None, start=True):
        engine = Engine(self.tmp, profile, files or {})
        if start:
            engine.start(self.ctx)
        return engine

    def test_engine_reports_abnormal_exit_during_cleanup(self):
        engine = self.engine({}, start=False)
        engine.command = [sys.executable, "-c", """
import sys
print('{"controlPort":0,"proxyPort":0}', flush=True)
sys.stdin.read()
sys.exit(7)
"""]
        with self.assertRaisesRegex(RuntimeError, "status 7"), contextlib.ExitStack() as stack:
            engine.start(stack)

    def test_profile_size_limit_applies_before_edit_and_on_reload(self):
        profile = {"proxies": [node("A", self.a)], "rules": ["MATCH,A"]}
        engine = self.engine(profile)
        limit = 20 * 1024 * 1024
        payload = json.dumps(profile).ljust(limit)
        engine.config.write_bytes(payload.encode())
        self.assertEqual(engine.check(), 0)
        with engine.config.open("ab") as file:
            file.write(b" ")
        for options in [["--check"], ["--check-import"], ["--profile-json"],
                        ["--subscription-settings"], ["--set-auto-policy", "adaptive"]]:
            with self.subTest(options=options):
                result = subprocess.run(engine.command + options, capture_output=True, timeout=10)
                self.assertNotEqual(result.returncode, 0)
                if options == ["--check-import"]:
                    self.assertTrue(json.loads(result.stdout)["error"])
                else:
                    self.assertEqual(result.stdout, b"")
        self.assertEqual(engine.config.stat().st_size, limit + 1)
        self.assertEqual(engine.api("/configs", "PUT", {"payload": payload + " "})[0], 400)
        self.assertEqual(engine.status()["rules"], profile["rules"])
        self.assertEqual(engine.identify(), "A")

    def test_profile_tools_reject_pipes_without_waiting_for_a_writer(self):
        engine = self.engine({}, start=False)
        engine.config.unlink()
        os.mkfifo(engine.config)
        for options in [["--profile-json"], ["--check-import"], ["--set-auto-policy", "adaptive"]]:
            with self.subTest(options=options):
                result = subprocess.run(engine.command + options, capture_output=True, timeout=3)
                self.assertNotEqual(result.returncode, 0)

    def test_example_profile_routes_through_the_selected_node(self):
        source = self.ctx.enter_context(server(CatalogSubscription))
        source.status = "200 OK"
        source.nodes = [node("A", self.a), node("B", self.b)]
        example = pathlib.Path("examples/subscription.example.yaml").read_text()
        placeholder = "https://provider.example/nodes.yaml"
        self.assertIn(placeholder, example)
        engine = self.engine({}, start=False)
        engine.config.write_text(example.replace(placeholder, f"http://127.0.0.1:{source.port}/nodes.yaml"))
        self.assertEqual(engine.check(), 0)
        self.assertEqual(source.hits, [])
        engine.start(self.ctx)
        self.assertEqual(engine.api("/groups/Manual/selection", "PUT", {"name": "B"})[0], 204)
        self.assertEqual(engine.identify(), "B")
        self.assertEqual(source.hits, [b"/nodes.yaml"])
        self.assertEqual((self.a.hits, self.b.hits), ([], []))

    def test_duplicate_label_must_not_cross_providers(self):
        profile = {"proxy-providers": {"A": by_file("A"), "B": by_file("B")},
                   "proxy-groups": [by_provider("onlyB", "B")], "rules": ["MATCH,onlyB"]}
        engine = self.engine(profile, {"A": [node("shared", self.a)], "B": [node("shared", self.b)]})
        self.assertEqual(engine.identify(), "B", "group configured with use: [B]")

    def test_group_measurements_are_independent(self):
        profile = {"proxies": [node("shared", self.a)],
                   "proxy-groups": [group("G1", ["shared"]), group("G2", ["shared"], "fail")]}
        engine = self.engine(profile)
        for name in ("G1", "G2"):
            code, data = engine.api(f"/groups/{name}/nodes/shared/probe", "PUT")
            self.assertEqual(code, 200)
            self.assertEqual(json.loads(data)["delay"] is not None, name == "G1")
        delays = [g["nodes"][0]["delay"] for g in engine.status()["groups"]]
        self.assertEqual([d is not None for d in delays], [True, False], f"delays={delays}")

    def test_subscription_add_is_explicit_and_preserves_policy(self):
        source = self.ctx.enter_context(server(Subscription))
        base = f"http://127.0.0.1:{source.port}"
        first = {"type": "http", "url": base + "/one", "path": "cached.yaml", "interval": 1800,
                 "override": {"udp": False}}
        original = {"proxy-providers": {"网络订阅": first},
                    "proxy-groups": [{"name": "AUTO", "type": "fallback", "use": ["网络订阅"],
                                      "disable-udp": True, "filter": "local"},
                                     {"name": "Manual", "type": "select", "use": ["网络订阅"]}],
                    "rules": ["DOMAIN,block.test,REJECT", "DOMAIN,local.test,DIRECT", "MATCH,AUTO"]}
        engine = self.engine(original, start=False)
        second = base + "/two?token=synthetic"
        result = subprocess.run(engine.command + ["--add-subscription", "45"], input=second.encode(),
                                capture_output=True, timeout=10, check=True)
        self.assertEqual(json.loads(engine.config.read_bytes()), original)
        engine.config.write_bytes(result.stdout)
        updated = json.loads(subprocess.check_output(engine.command + ["--profile-json"], timeout=10))
        original["proxy-providers"]["网络订阅 2"] = {"type": "http", "url": second, "interval": 2700}
        original["proxy-groups"][0]["use"].append("网络订阅 2")
        self.assertEqual(updated, original)
        for options, address in [
            (["--add-subscription", "45"], second),
            (["--set-subscription", "45"], base + "/three"),
            (["--add-subscription", "45"], ""),
            (["--add-subscription", "45", "--provider", "网络订阅"], base + "/three"),
            (["--add-subscription", "45", "--set-subscription", "45"], base + "/three"),
            (["--remove-subscription", "网络订阅"], ""),
        ]:
            rejected = subprocess.run(engine.command + options, input=address.encode(), capture_output=True, timeout=10)
            self.assertNotEqual(rejected.returncode, 0)
            self.assertEqual(rejected.stdout, b"")
            self.assertNotIn(b"synthetic", rejected.stderr)
        edit = subprocess.run(engine.command + ["--set-subscription", "35", "--provider", "网络订阅 2"],
                              input=(base + "/three").encode(), capture_output=True, timeout=10, check=True)
        engine.config.write_bytes(edit.stdout)
        original["proxy-providers"]["网络订阅 2"].update(url=base + "/three", interval=2100)
        self.assertEqual(json.loads(subprocess.check_output(engine.command + ["--profile-json"], timeout=10)), original)
        self.assertEqual(source.hits, [])

    def test_subscription_add_preserves_implicit_sources_and_refuses_local_or_ambiguous_groups(self):
        sources = {"z": {"type": "http", "url": "http://127.0.0.1:1/z"},
                   "a": {"type": "http", "url": "http://127.0.0.1:1/a"}}
        engine = self.engine({"proxy-providers": sources}, start=False)
        address = b"http://127.0.0.1:1/c"
        command = engine.command + ["--add-subscription", "5"]
        result = subprocess.run(command, input=address, capture_output=True, timeout=10, check=True)
        engine.config.write_bytes(result.stdout)
        profile = json.loads(subprocess.check_output(engine.command + ["--profile-json"], timeout=10))
        self.assertEqual(profile["proxy-groups"][0]["use"], ["a", "z", "网络订阅"])
        local = {"proxies": [node("private", self.a)]}
        for original in [
            local,
            {**local, "proxy-providers": sources},
            {**local, "proxy-providers": sources,
             "proxy-groups": [{"name": "AUTO", "type": "select", "proxies": ["private"], "use": ["a"]}]},
            {"proxy-providers": sources,
             "proxy-groups": [{"name": "Custom", "type": "select", "use": ["a", "z"]}]},
        ]:
            engine.config.write_text(json.dumps(original))
            rejected = subprocess.run(command, input=address, capture_output=True, timeout=10)
            self.assertNotEqual(rejected.returncode, 0)
            self.assertEqual(rejected.stdout, b"")
            self.assertEqual(json.loads(engine.config.read_bytes()), original)

    def test_new_subscription_has_independent_service_group_and_visible_rules(self):
        source = self.ctx.enter_context(server(Subscription))
        source.upstream = self.a
        engine = self.engine({}, start=False)
        engine.config.unlink()
        url = f"http://127.0.0.1:{source.port}/subscription"
        created = subprocess.run(engine.command + ["--set-subscription", "120"], input=url.encode(),
                                 capture_output=True, timeout=10, check=True)
        engine.config.write_bytes(created.stdout)
        engine.start(self.ctx)
        snapshot = engine.status()
        service = "域名策略 · OpenAI / Codex"
        self.assertEqual([g["name"] for g in snapshot["groups"]], ["AUTO", service])
        self.assertIn("DOMAIN-SUFFIX,chatgpt.com," + service, snapshot["rules"])
        self.assertIn("DOMAIN-SUFFIX,baidu.com,DIRECT", snapshot["rules"])
        self.assertEqual(snapshot["rules"][-1], "MATCH,AUTO")
        status, body = engine.api("/proxies/" + urllib.parse.quote(service, safe=""))
        self.assertEqual(status, 200)
        self.assertEqual(json.loads(body)["testUrl"], "https://chatgpt.com/robots.txt")
        self.assertEqual(len(source.hits), 1)

    def test_optimized_reload_keeps_explicit_rules_pins_and_mode_precedence(self):
        rules = ["DOMAIN,blocked.cn,REJECT", "DOMAIN,proxy.baidu.com,AUTO", "MATCH,AUTO"]
        profile = {"proxies": [node("a", self.a), node("b", self.b)],
                   "proxy-groups": [group("AUTO", ["a", "b"])], "rules": rules}
        engine = self.engine(profile)
        self.assertEqual(engine.api("/proxies/AUTO", "PUT", {"name": "b"})[0], 204)
        self.assertEqual(engine.status()["rules"], rules)
        optimized = dict(profile, **{"x-fastway-optimized": True})
        self.assertEqual(engine.reload(optimized), 204)
        effective = engine.status()["rules"]
        self.assertEqual(effective[:2], rules[:2])
        self.assertIn("DOMAIN-SUFFIX,cn,DIRECT", effective)
        self.assertEqual(engine.reload(optimized), 204)
        self.assertEqual(engine.status()["rules"], effective)
        sock, reply = verify.connect(engine.proxy, "blocked.cn:443")
        sock.close()
        self.assertIn("403", reply)
        for mode, dest in (("rule", "proxy.baidu.com"), ("global", "blocked.cn")):
            self.assertEqual(engine.api("/mode", "PATCH", {"mode": mode})[0], 204)
            with verify.socks(engine.proxy, dest, 443) as sock:
                sock.sendall(b"identify\n")
                self.assertEqual(verify.receive(sock, 2), b"B\n")
        self.assertEqual(engine.reload(profile), 204)
        self.assertEqual(engine.status()["rules"], rules)
        self.assertEqual(engine.status()["groups"][0]["fixed"], "b")

    def test_provider_healthcheck_scope(self):
        profile = {"proxy-providers": {"A": by_file("A"), "B": by_file("B")},
                   "proxy-groups": [by_provider("AUTO", "A"), by_provider("onlyB", "B")]}
        engine = self.engine(profile, {"A": [node("na", self.a)], "B": [node("nb", self.b)]})
        code, _ = engine.api("/providers/proxies/B/healthcheck")
        self.assertEqual(code, 204)
        route_code, _ = engine.api("/providers/proxies/B/nb/healthcheck")
        self.assertEqual((len(self.a.hits), len(self.b.hits), route_code), (0, 2, 200))

    def test_refresh_survives_concurrent_rule_reload(self):
        sub = self.ctx.enter_context(server(Subscription))
        sub.upstream = self.a
        profile = {"proxy-providers": {"p": {"type": "http", "url": f"http://127.0.0.1:{sub.port}/"}},
                   "proxy-groups": [by_provider("G", "p")], "rules": ["MATCH,G"]}
        engine = self.engine(profile)
        self.assertEqual(engine.status()["groups"][0]["current"], "old")
        with ThreadPoolExecutor(max_workers=2) as pool:
            task = pool.submit(engine.api, "/subscriptions/p", "PUT")
            try:
                self.assertTrue(sub.started.wait(timeout=3))
                updated = dict(profile, rules=["DOMAIN,blocked.test,REJECT", "MATCH,G"])
                change = pool.submit(engine.reload, updated)
                try:
                    change.result(timeout=0.5)
                except FutureTimeout:
                    pass
            finally:
                sub.finish.set()
            self.assertEqual(change.result(), 204)
            self.assertEqual(task.result()[0], 204)
        snapshot = engine.status()
        self.assertEqual(snapshot["rules"], updated["rules"])
        self.assertEqual(snapshot["groups"][0]["current"], "new")

    def test_reload_preserves_flows_without_duplicate_probes(self):
        echo = self.ctx.enter_context(server(verify.Echo))
        profile = {"proxies": [node("n", self.a)],
                   "proxy-groups": [group("AUTO", ["n"], "ok", "url-test")],
                   "rules": ["MATCH,DIRECT"]}
        engine = self.engine(profile)
        clients = []
        for i in range(3):
            client = self.ctx.enter_context(verify.socks(engine.proxy, "127.0.0.1", echo.port))
            clients.append(client)
            updated = dict(profile, rules=[f"DOMAIN,block{i}.test,REJECT", "MATCH,DIRECT"])
            self.assertEqual(engine.reload(updated), 204)
        time.sleep(1.6)
        for client in clients:
            client.sendall(b"OK")
            self.assertEqual(verify.receive(client, 2), b"OK")
        self.assertEqual(len(self.a.hits), 1, "only the latest state should schedule a probe")

    def test_removed_global_group_does_not_break_routing(self):
        profile = {"mode": "global", "proxies": [node("n", self.a)],
                   "proxy-groups": [group("AUTO", ["n"]), group("old", ["n"])]}
        engine = self.engine(profile)
        self.assertEqual(engine.api("/proxies/GLOBAL", "PUT", {"name": "old"})[0], 204)
        self.assertEqual(engine.identify(), "A")
        updated = dict(profile, **{"proxy-groups": [group("AUTO", ["n"])]})
        self.assertEqual(engine.reload(updated), 204)
        self.assertEqual(engine.identify(), "A")

    def test_check_catches_invalid_graph(self):
        for groups, rule in [([group("G", ["missing", "n"])], "MATCH,G"),
                             ([group("G", ["G"])], "MATCH,G"),
                             ([group("G", ["n"])], "MATCH,missing")]:
            profile = {"proxies": [node("n", self.a)], "proxy-groups": groups, "rules": [rule]}
            with self.subTest(profile=profile):
                engine = self.engine(profile, start=False)
                self.assertNotEqual(engine.check(), 0, "invalid static route accepted")

    def test_unknown_member_is_not_selectable(self):
        profile = {"proxies": [node("n", self.a)], "proxy-groups": [group("G", ["missing", "n"])]}
        engine = self.engine(profile, start=False)
        if engine.check() != 0:
            return
        engine.start(self.ctx)
        status = engine.status()["groups"][0]
        self.assertEqual(status["current"], "n", f"{status} response={engine.identify()}")

    def test_refresh_protects_fixed_route_until_user_unpins(self):
        profile = {"proxy-providers": {"P": by_file("P")}, "proxy-groups": [by_provider("G", "P")]}
        engine = self.engine(profile, {"P": [node("na", self.a), node("nb", self.b)]})
        self.assertEqual(engine.api("/groups/G/selection", "PUT", {"name": "na"})[0], 204)
        self.assertEqual(engine.identify(), "A")
        engine.write_nodes("P", [dict(node("na", self.a), type="unsupported"), node("nb", self.b)])
        self.assertNotEqual(engine.api("/subscriptions/P", "PUT")[0], 204)
        self.assertEqual(engine.identify(), "A")
        self.assertIn("固定", engine.status()["warning"])
        self.assertEqual(engine.api("/groups/G/selection", "DELETE")[0], 204)
        self.assertEqual(engine.api("/subscriptions/P", "PUT")[0], 204)
        self.assertEqual(engine.identify(), "B")
        self.assertIsNone(engine.status()["warning"])

    def test_ssr_can_relay_a_server_greeting(self):
        target = b"\x03\x0bserver.test\x00\x19"

        class Banner(socketserver.BaseRequestHandler):
            def handle(self):
                self.request.settimeout(3)
                self.server.hits.append(verify.receive(self.request, len(target)))
                self.request.sendall(b"ready\n")

        mock = self.ctx.enter_context(server(Banner))
        profile = {"proxies": [dict(node("n", mock), type="ssr", cipher="none",
                                    protocol="origin", obfs="plain", password="localtest")],
                   "proxy-groups": [group("G", ["n"])]}
        engine = self.engine(profile)
        with verify.socks(engine.proxy, "server.test", 25) as client:
            client.sendall(b"hello")
            self.assertEqual(verify.receive(client, 6), b"ready\n")
        with verify.socks(engine.proxy, "server.test", 25) as client:
            client.settimeout(2)
            self.assertEqual(verify.receive(client, 6), b"ready\n")
        self.assertEqual(mock.hits, [target, target])

    def test_classic_shadowsocks_and_ssr_encrypted_greeting_before_client_data(self):
        # AES-256-CFB test vector for b"ready\n" with password "localtest",
        # IV 00..0f and the origin/plain wire format. No external server.
        greeting = bytes(range(16)) + bytes.fromhex("f7b492b38729")

        class EncryptedBanner(socketserver.BaseRequestHandler):
            def handle(self):
                self.request.settimeout(3)
                # A bare IV is insufficient. Wait for the entire encrypted
                # address of server.test:25 before returning the greeting.
                verify.receive(self.request, 16 + len(b"\x03\x0bserver.test\x00\x19"))
                self.request.sendall(greeting)

        mock = self.ctx.enter_context(server(EncryptedBanner))
        profile = {"proxies": [dict(node("n", mock), type="ssr", cipher="aes-256-cfb",
                                    protocol="origin", obfs="plain", password="localtest"),
                               dict(node("classic", mock), type="ss", cipher="aes-256-cfb",
                                    password="localtest")],
                   "proxy-groups": [group("G", ["n", "classic"])]}
        engine = self.engine(profile)
        for name in ("n", "classic"):
            with self.subTest(name=name):
                self.assertEqual(engine.api("/proxies/G", "PUT", {"name": name})[0], 204)
                with verify.socks(engine.proxy, "server.test", 25) as client:
                    client.settimeout(2)
                    self.assertEqual(verify.receive(client, 6), b"ready\n")

    def catalog(self, engine, provider=None, success=True):
        command = engine.command + ["--subscription-catalog", "--asset-dir", str(engine.folder),
                                    "--state-dir", str(engine.folder / ".fastway"),
                                    "--proxy-port", str(self.a.port), "--control-port", str(self.b.port)]
        if provider is not None:
            command += ["--provider", provider]
        env = dict(os.environ, FASTWAY_TUN_EGRESS="invalid", FASTWAY_TUN_DNS="invalid",
                   HTTP_PROXY=f"http://127.0.0.1:{self.b.port}", NO_PROXY="")
        result = subprocess.run(command, capture_output=True, timeout=10, env=env)
        if success:
            self.assertEqual(result.returncode, 0, result.stderr)
            return json.loads(result.stdout)
        self.assertNotEqual(result.returncode, 0, result.stdout)

    def test_subscription_format_follows_body_and_keeps_route_on_failure(self):
        sub = self.ctx.enter_context(server(CatalogSubscription))
        sub.status = "200 OK"
        sub.body = (f"[Proxy]\nshared = http, 127.0.0.1, {self.a.port}\n"
                    "[Rule]\nFINAL,DIRECT\n").encode()
        path = "/feed?via=quantumult%20x"
        source = {"type": "http", "url": f"http://127.0.0.1:{sub.port}{path}"}
        engine = self.engine({"proxy-providers": {"P": source},
                              "proxy-groups": [by_provider("G", "P")], "rules": ["MATCH,G"]},
                             start=False)
        first = self.catalog(engine, "P")
        self.assertEqual(first["groups"][0]["current"], "shared")
        self.assertEqual(self.catalog(engine)["providers"], first["providers"])
        with contextlib.ExitStack() as running:
            engine.start(running)
            self.assertEqual(engine.identify(), "A")
            self.assertEqual(engine.api("/proxies/G", "PUT", {"name": "shared"})[0], 204)
            sub.body = (f"[server_local]\nhttp=127.0.0.1:{self.b.port}, tag=shared\n"
                        "[filter_local]\nfinal, direct\n").encode()
            self.assertEqual(engine.api("/subscriptions/P", "PUT")[0], 204)
            self.assertEqual(engine.status()["groups"][0]["fixed"], "shared")
            self.assertEqual(engine.identify(), "B")
            invalid_feeds = (
                b"<html>expired</html>", b"ss://invalid", b"[Proxy]\nOnly = direct",
                b"anytls=127.0.0.1:1, password=example, tls-verification=false, tag=shared",
                b"[Proxy]\nshared = unknown, 127.0.0.1, 1\nother = http, 127.0.0.1, 1",
            )
            for invalid in invalid_feeds:
                sub.body = invalid
                self.assertEqual(engine.api("/subscriptions/P", "PUT")[0], 502)
                self.assertEqual(engine.identify(), "B")
        engine.start(self.ctx)
        self.assertEqual(engine.identify(), "B")
        self.assertEqual(engine.status()["providers"][0]["usage"]["Download"], 2)
        self.assertEqual(sub.hits, [path.encode()] * (2 + len(invalid_feeds)))

    def test_subscription_protocols_survive_format_changes_and_cache_reload(self):
        sub = self.ctx.enter_context(server(CatalogSubscription))
        sub.status = "200 OK"
        source = {"type": "http", "url": f"http://127.0.0.1:{sub.port}/feed"}
        engine = self.engine({"proxy-providers": {"P": source},
                              "proxy-groups": [by_provider("G", "P")], "rules": ["MATCH,G"]},
                             start=False)
        host, port = "127.0.0.1", self.a.port
        uid = "00aabbcc-ddee-4477-8800-112233445566"
        links = (f"hy2://example@{host}:{port}#HY\n"
                 f"tuic://{uid}:example@{host}:{port}#TU\n"
                 f"anytls://example@{host}:{port}#AT").encode()
        feeds = {
            "yaml": ("proxies:\n"
                     f"  - {{name: HY, type: hysteria2, server: {host}, port: {port}, password: example}}\n"
                     f"  - {{name: TU, type: tuic, server: {host}, port: {port}, uuid: {uid}, password: example}}\n"
                     f"  - {{name: AT, type: anytls, server: {host}, port: {port}, password: example}}").encode(),
            "proxy": (f"[Proxy]\nHY = hysteria2, {host}, {port}, password=example\n"
                      f"TU = tuic-v5, {host}, {port}, uuid={uid}, password=example\n"
                      f"AT = anytls, {host}, {port}, password=example").encode(),
            "server_local": (f"[server_local]\nhysteria2={host}:{port}, password=example, "
                             f"port-hopping={port},2000-2010, tag=HY\n"
                             f"tuic={host}:{port}, uuid={uid}, password=example, tag=TU\n"
                             f"anytls={host}:{port}, password=example, tag=AT").encode(),
            "links": links,
            "base64": base64.b64encode(links),
        }
        for index, (name, body) in enumerate(feeds.items(), 1):
            with self.subTest(feed=name):
                sub.body = body
                fresh = self.catalog(engine, "P")
                self.assertEqual(fresh["providers"][0]["usage"]["Download"], index)
                nodes = fresh["groups"][0]["nodes"]
                self.assertEqual([(n["name"], n["kind"], n.get("protocolVersion")) for n in nodes
                                  if n["available"]],
                                 [("HY", "hysteria2", None), ("TU", "tuic", 5), ("AT", "anytls", None)])
                self.assertEqual(self.catalog(engine)["groups"][0]["nodes"], nodes)
        self.assertEqual(sub.hits, [b"/feed"] * len(feeds))

    def test_pasted_subscription_normalizes_uri_protocols_without_exposing_credentials(self):
        sub = self.ctx.enter_context(server(CatalogSubscription))
        sub.status = "200 OK"
        engine = self.engine({}, start=False)
        engine.config.unlink()
        path = "/nodes?via=stash"
        url = f"http://127.0.0.1:{sub.port}{path}"
        created = subprocess.run(engine.command + ["--set-subscription", "60"], input=url.encode(),
                                 capture_output=True, timeout=10, check=True)
        engine.config.write_bytes(created.stdout)
        self.assertFalse(sub.hits)
        uid = "00aabbcc-ddee-4477-8800-112233445566"
        endpoint = f"127.0.0.1:{self.a.port}"
        password = "sample-password"
        ss = base64.urlsafe_b64encode(f"aes-128-gcm:{password}".encode()).decode().rstrip("=")
        ssr_password = base64.urlsafe_b64encode(password.encode()).decode().rstrip("=")
        ssr = f"{endpoint}:origin:aes-128-cfb:plain:{ssr_password}/?remarks=U1NS"
        vmess = {"v": "2", "ps": "VM", "add": "127.0.0.1", "port": str(self.a.port),
                 "id": uid, "aid": "0", "net": "ws", "path": "/test", "tls": "tls"}
        links = [
            f"ss://{ss}@{endpoint}#SS",
            "vmess://" + base64.b64encode(json.dumps(vmess).encode()).decode(),
            f"vless://{uid}@{endpoint}?type=grpc&security=tls&serviceName=demo#VL",
            f"trojan://{password}@{endpoint}?sni=example.test#TR",
            f"hy2://{password}@{endpoint}/?sni=example.test#HY",
            f"tuic://{uid}:{password}@{endpoint}?sni=example.test&alpn=h3#TU",
            f"anytls://{password}@{endpoint}?sni=example.test#AT",
            f"tuic://{password}@{endpoint}?sni=example.test#TU4",
            f"snell://{password}@{endpoint}?version=4#SN",
            f"hysteria://{endpoint}?auth={password}&upmbps=100&downmbps=100#HY1",
            f"h2-connect://user:{password}@{endpoint}#H2",
            f"socks5+tls://user:{password}@{endpoint}#S5",
            f"tt://user:{password}@{endpoint}?h3=true#TT",
            f"masque://user:{password}@{endpoint}#MQ",
            f"ssh://user:{password}@{endpoint}?hk=SHA256%3A{'A' * 43}#SSH",
            "ssr://" + base64.urlsafe_b64encode(ssr.encode()).decode().rstrip("="),
            f"http://user:{password}@{endpoint}#HT",
            f"https://user:{password}@{endpoint}#HS",
            f"naive+https://user:{password}@{endpoint}#N2",
            f"naive+quic://user:{password}@{endpoint}#N3",
            f"mierus://user:{password}@127.0.0.1?port={self.a.port}&protocol=TCP&profile=MR",
            f"socks4://user@{endpoint}#S4",
            f"socks4a://user@{endpoint}#S4a",
            f"unknown://{password}@{endpoint}#Ignored",
        ]
        expected = [("SS", "ss"), ("VM", "vmess"), ("VL", "vless"), ("TR", "trojan"),
                    ("HY", "hysteria2"), ("TU", "tuic"), ("AT", "anytls"), ("TU4", "tuic"),
                    ("SN", "snell"), ("HY1", "hysteria"), ("H2", "h2-connect"), ("S5", "socks5"),
                    ("TT", "trust-tunnel"), ("MQ", "masque"), ("SSH", "ssh"), ("SSR", "ssr"),
                    ("HT", "http"), ("HS", "https"), ("N2", "naive"), ("N3", "naive"),
                    ("MR", "mieru"), ("S4", "socks4"), ("S4a", "socks4a")]
        plain = "\r\n".join(links).encode()
        for sub.body in (plain, base64.encodebytes(plain), base64.urlsafe_b64encode(plain).rstrip(b"=")):
            catalog = self.catalog(engine, "网络订阅")
            nodes = catalog["groups"][0]["nodes"]
            self.assertEqual([(n["name"], n["kind"]) for n in nodes if n["available"]], expected)
            self.assertEqual({n["name"]: n["protocolVersion"] for n in nodes if "protocolVersion" in n},
                             {"TU": 5, "TU4": 4, "SN": 4})
            self.assertEqual(catalog["providers"][0]["skipped"], 1)
            self.assertNotIn(password, json.dumps(catalog))
            self.assertNotIn(uid, json.dumps(catalog))
            self.assertEqual(self.catalog(engine)["providers"], catalog["providers"])
        self.assertEqual(sub.hits, [path.encode()] * 3)

    def test_disconnected_refresh_only_downloads_selected_subscription(self):
        sub = self.ctx.enter_context(server(CatalogSubscription))
        sub.status = "200 OK"
        sub.nodes = [node("old", self.a)]
        source = {"type": "http", "url": f"http://127.0.0.1:{sub.port}/selected"}
        other = dict(source, url=f"http://127.0.0.1:{sub.port}/other")
        profile = {"proxy-providers": {"A": source, "B": source, "other": other, "local": by_file("local")},
                   "proxy-groups": [by_provider("A1", "A"), by_provider("B1", "B"), by_provider("L", "local")],
                   "rules": ["MATCH,L"]}
        engine = self.engine(profile, {"local": [node("file", self.a)]}, start=False)
        self.assertEqual([g["current"] for g in self.catalog(engine)["groups"]], [None, None, "file"])
        self.catalog(engine, "unknown", success=False)
        self.assertFalse(sub.hits)
        first = self.catalog(engine, "B")
        self.assertEqual([g["current"] for g in first["groups"]], ["old", "old", "file"])
        self.assertEqual(first["providers"][0]["usage"]["Download"], 1)
        sub.nodes = [node("new", self.b), node("extra", self.a)]
        fresh = self.catalog(engine, "A")
        self.assertEqual([g["current"] for g in fresh["groups"]], ["new", "new", "file"])
        for provider in fresh["providers"][:2]:
            self.assertEqual(provider["nodes"], 2)
            self.assertEqual(provider["usage"], {"Upload": 2, "Download": 2, "Total": 100, "Expire": 1999999999})
        cache = next((engine.folder / ".fastway").glob("*.yaml"))
        os.utime(cache, (1, 1))
        saved = self.catalog(engine)
        self.assertEqual(saved["providers"], fresh["providers"])
        self.assertEqual([g["current"] for g in saved["groups"]], ["new", "new", "file"])
        self.assertEqual(sub.hits, [b"/selected", b"/selected"])

    def test_disconnected_refresh_can_populate_required_sources_one_at_a_time(self):
        sub = self.ctx.enter_context(server(CatalogSubscription))
        sub.status = "200 OK"
        sub.nodes = [node("alpha", self.a)]
        sources = {name: {"type": "http", "url": f"http://127.0.0.1:{sub.port}/{name}"} for name in ("A", "B")}
        profile = {"proxy-providers": sources,
                   "proxy-groups": [dict(by_provider("A1", "A"), filter="^alpha$"),
                                    group("Parent", ["B1"]), by_provider("B1", "B")],
                   "rules": ["DOMAIN,example.test,A1", "DOMAIN,other.test,B1", "MATCH,Parent"]}
        engine = self.engine(profile, start=False)
        first = self.catalog(engine, "A")
        self.assertEqual([g["current"] for g in first["groups"]], ["alpha", None, None])
        sub.nodes = [node("beta", self.b)]
        self.catalog(engine, "A", success=False)
        self.assertEqual(self.catalog(engine), first)
        complete = self.catalog(engine, "B")
        self.assertEqual([g["current"] for g in complete["groups"]], ["alpha", "B1", "beta"])
        self.assertEqual(sub.hits, [b"/A", b"/A", b"/B"])

    def test_disconnected_refresh_keeps_known_explicit_routes_until_all_sources_load(self):
        sub = self.ctx.enter_context(server(CatalogSubscription))
        sub.status = "200 OK"
        sub.nodes = [node("a", self.a)]
        sources = {n: {"type": "http", "url": f"http://127.0.0.1:{sub.port}/{n}"} for n in ("A", "B")}
        profile = {"proxy-providers": sources, "proxy-groups": [group("G", ["a", "b"]), group("B1", ["b"])],
                   "rules": ["DOMAIN,a.test,a", "DOMAIN,b.test,b", "DOMAIN,other.test,B1", "MATCH,G"]}
        engine = self.engine(profile, start=False)
        first = self.catalog(engine, "A")
        self.assertEqual([g["current"] for g in first["groups"]], ["a", None])
        sub.nodes = [node("unrelated", self.b)]
        self.catalog(engine, "A", success=False)
        self.catalog(engine, "B", success=False)
        self.assertEqual(self.catalog(engine), first)
        sub.nodes = [node("b", self.b)]
        complete = self.catalog(engine, "B")
        self.assertEqual([n["name"] for n in complete["groups"][0]["nodes"]], ["a", "b"])
        self.assertEqual([g["current"] for g in complete["groups"]], ["a", "b"])
        self.assertEqual(sub.hits, [b"/A", b"/A", b"/B", b"/B"])

    def test_disconnected_refresh_does_not_defer_missing_local_file_routes(self):
        sub = self.ctx.enter_context(server(CatalogSubscription))
        sub.status = "200 OK"
        sub.nodes = [node("a", self.a)]
        source = {"type": "http", "url": f"http://127.0.0.1:{sub.port}/a"}
        profile = {"proxy-providers": {"A": source, "local": by_file("local")},
                   "proxy-groups": [group("G", ["a", "local-node"])]}
        engine = self.engine(profile, start=False)
        self.catalog(engine, "A", success=False)
        self.assertFalse(list((engine.folder / ".fastway").glob("*.yaml")))

    def test_disconnected_refresh_failure_preserves_nodes_and_usage(self):
        sub = self.ctx.enter_context(server(CatalogSubscription))
        sub.status = "200 OK"
        sub.nodes = [node("required", self.a)]
        source = {"type": "http", "url": f"http://127.0.0.1:{sub.port}/"}
        engine = self.engine({"proxy-providers": {"p": source}, "proxy-groups": [group("G", ["required"])]},
                             start=False)
        self.catalog(engine, success=False)
        self.assertFalse(sub.hits)
        first = self.catalog(engine, "p")
        cache = next((engine.folder / ".fastway").glob("*.yaml"))
        original = cache.read_bytes()
        for status, nodes in [("503 Down", sub.nodes), ("302 Found", sub.nodes),
                              ("206 Partial Content", sub.nodes), ("200 OK", []),
                              ("200 OK", [node("wrong", self.b)])]:
            with self.subTest(status=status, nodes=nodes):
                sub.status, sub.nodes = status, nodes
                self.catalog(engine, "p", success=False)
                self.assertEqual(cache.read_bytes(), original)
                self.assertFalse(list(cache.parent.glob("*.temp")))
                self.assertEqual(self.catalog(engine), first)
        self.assertEqual(len(sub.hits), 6)
        engine.start(self.ctx)
        self.assertEqual(engine.status()["providers"], first["providers"])
        self.assertEqual(engine.identify(), "A")
        self.assertEqual(len(sub.hits), 6)

    def test_cached_subscription_uses_remaining_interval(self):
        sub = self.ctx.enter_context(server(Subscription))
        sub.upstream = self.a
        sub.finish.set()
        provider = {"type": "http", "url": f"http://127.0.0.1:{sub.port}/", "interval": 60}
        profile = {"proxy-providers": {"p": provider}, "proxy-groups": [by_provider("G", "p")]}
        engine = self.engine(profile, start=False)
        with contextlib.ExitStack() as previous:
            engine.start(previous)
            self.assertEqual(engine.status()["groups"][0]["current"], "old")
        path = next((engine.folder / ".fastway").glob("*.yaml"))
        at = time.time() - 58
        os.utime(path, (at, at))
        engine.start(self.ctx)
        self.assertEqual(len(sub.hits), 1)
        from datetime import datetime
        stamp = json.loads(engine.api("/providers/proxies/p")[1])["updatedAt"]
        self.assertAlmostEqual(datetime.fromisoformat(stamp[:19]+"+00:00").timestamp(), at, delta=1.1)
        sub.started.wait(timeout=4)
        self.assertTrue(sub.started.is_set(), "58 s old at startup, no refresh by age 62 s")
        self.wait_for(lambda: engine.status()["groups"][0]["current"] == "new")


    def wait_for(self, condition, seconds=4):
        deadline = time.monotonic() + seconds
        while not condition():
            if time.monotonic() > deadline:
                self.fail("timed out waiting for state change")
            time.sleep(0.02)

    def test_duplicate_group_members_can_be_selected_independently(self):
        profile = {"proxy-providers": {"A": by_file("A"), "B": by_file("B")},
                   "proxy-groups": [dict(group("G", []), use=["A", "B"])]}
        engine = self.engine(profile, {"A": [node("shared", self.a)], "B": [node("shared", self.b)]})
        nodes = engine.status()["groups"][0]["nodes"]
        self.assertEqual([n["name"] for n in nodes], ["shared [A]", "shared [B]"])
        self.assertNotEqual(nodes[0]["nodeId"], nodes[1]["nodeId"])
        for name in ("G", "GLOBAL"):
            self.assertEqual(engine.api(f"/proxies/{name}", "PUT", {"name": "shared"})[0], 400)
        self.assertEqual(engine.api("/proxies/G", "PUT", {"name": nodes[1]["name"]})[0], 204)
        self.assertEqual(engine.identify(), "B")
        engine.write_nodes("A", [node("other", self.a)])
        self.assertEqual(engine.api("/subscriptions/A", "PUT")[0], 204)
        self.assertEqual(engine.status()["groups"][0]["fixed"], "shared")
        self.assertEqual(engine.identify(), "B")

    def test_pin_never_moves_to_a_different_source_with_the_same_label(self):
        profile = {"proxy-providers": {"A": by_file("A"), "B": by_file("B")},
                   "proxy-groups": [by_provider("G", "B")]}
        engine = self.engine(profile, {"A": [node("shared", self.a)], "B": [node("shared", self.b)]})
        self.assertEqual(engine.api("/proxies/G", "PUT", {"name": "shared"})[0], 204)
        changed = dict(profile, **{"proxy-groups": [by_provider("G", "A")]})
        self.assertEqual(engine.reload(changed), 400)
        self.assertEqual(engine.identify(), "B")
        self.assertEqual(engine.api("/proxies/G", "DELETE")[0], 204)
        self.assertEqual(engine.reload(changed), 204)
        self.assertEqual(engine.identify(), "A")

    def test_invalid_refresh_does_not_overwrite_the_cache(self):
        sub = self.ctx.enter_context(server(Subscription))
        sub.finish.set()
        sub.upstream = self.a
        url = f"http://127.0.0.1:{sub.port}/"
        profile = {"proxy-providers": {"p": {"type": "http", "url": url}},
                   "proxy-groups": [by_provider("G", "p")]}
        engine = self.engine(profile, start=False)
        with contextlib.ExitStack() as first:
            engine.start(first)
            self.assertEqual(engine.api("/proxies/G", "PUT", {"name": "old"})[0], 204)
            self.assertNotEqual(engine.api("/subscriptions/p", "PUT")[0], 204)
            self.assertEqual(engine.status()["groups"][0]["current"], "old")
        engine.start(self.ctx)
        self.assertEqual(engine.status()["groups"][0]["current"], "old")
        self.assertEqual(len(sub.hits), 2)
        self.assertFalse(list((engine.folder / ".fastway").glob("*.temp")))

    def test_reject_duplicate_source_and_invalid_dynamic_member_on_refresh(self):
        profile = {"proxy-providers": {"P": by_file("P")},
                   "proxy-groups": [group("G", ["a"])]}
        engine = self.engine(profile, {"P": [node("a", self.a)]})
        for entries in [[node("a", self.a), node("a", self.b)], [node("renamed", self.b)],
                        [node("DIRECT", self.b)]]:
            engine.write_nodes("P", entries)
            self.assertNotEqual(engine.api("/subscriptions/P", "PUT")[0], 204)
            self.assertEqual(engine.identify(), "A")

    def test_domain_precedence_survives_reloads_and_duplicate_targets(self):
        padding = [f"DOMAIN,other{i}.test,REJECT" for i in range(256)]
        rules = padding + [
            "DOMAIN-KEYWORD,first,A",
            "DOMAIN-SUFFIX,Example.Test.,B",
            "DOMAIN-SUFFIX,nested.example.test,REJECT",
            "DOMAIN,nested.example.test,REJECT",
            "DOMAIN-SUFFIX,example.test,REJECT",
            "DOMAIN,exact.test,B",
            "DOMAIN,exact.test,REJECT",
            "AND,((NETWORK,tcp),(DOMAIN,nested.test)),B",
            "DOMAIN,nested.test,REJECT",
            "MATCH,A",
        ]
        profile = {"proxies": [node("A", self.a), node("B", self.b)],
                   "proxy-groups": [group("G", ["A", "B"])], "rules": rules}
        engine = self.engine(profile)

        def check(host, receiver):
            with self.subTest(host=host, receiver=receiver):
                sock, reply = verify.connect(engine.proxy, host + ":443")
                with sock:
                    self.assertIn("200 OK", reply)
                    sock.sendall(b"identify\n")
                    self.assertEqual(verify.receive(sock, 2), receiver.encode() + b"\n")

        for host in ["example.test", "nested.example.test", "sub.nested.example.test",
                     "exact.test", "nested.test"]:
            check(host, "B")
        for host in ["notexample.test", "first.example.test", "sub.exact.test"]:
            check(host, "A")
        invalid = ["DOMAIN,example.test,missing"] + rules
        self.assertNotEqual(engine.reload(dict(profile, rules=invalid)), 204)
        self.assertEqual(engine.status()["rules"], rules)
        check("example.test", "B")
        updated = ["DOMAIN,example.test,A"] + rules
        self.assertEqual(engine.reload(dict(profile, rules=updated)), 204)
        self.assertEqual(engine.status()["rules"], updated)
        check("example.test", "A")
        check("sub.example.test", "B")

    def test_rule_descriptions_and_connection_traces_agree_with_the_winner(self):
        condition = "((NETWORK,tcp),(DOMAIN,resource.test))"
        policy = "Group (A,B)"
        rules = [f" AND , {condition} , {policy} , no-resolve ",
                 f"DOMAIN,another.test,{policy}", "MATCH, A"]
        engine = self.engine({"proxies": [node("A", self.a), node("B", self.b)],
                              "proxy-groups": [group(policy, ["B", "A"])], "rules": rules})
        self.assertEqual(engine.status()["rules"], rules)
        code, data = engine.api("/rules")
        self.assertEqual(code, 200)
        self.assertEqual(json.loads(data)["rules"], [
            {"index": 0, "type": "AND", "payload": condition, "proxy": policy},
            {"index": 1, "type": "DOMAIN", "payload": "another.test", "proxy": policy},
            {"index": 2, "type": "MATCH", "payload": "", "proxy": "A"},
        ])
        sock, reply = verify.connect(engine.proxy, "resource.test:443")
        with sock:
            self.assertIn("200 OK", reply)
            code, data = engine.api("/connections")
            self.assertEqual(code, 200)
            flow, = json.loads(data)["connections"]
            self.assertEqual((flow["rule"], flow["rulePayload"]), ("AND", condition))
            self.assertIn(policy, flow["chains"])
            self.assertIn("B", flow["chains"])
            self.assertEqual(flow["metadata"]["destinationPort"], "443")
            self.assertNotIn("privateTransport", flow["metadata"])
            self.assertNotIn("trafficClass", flow["metadata"])
            sock.sendall(b"identify\n")
            self.assertEqual(verify.receive(sock, 2), b"B\n")

    def test_delta_tracks_catalog_rules_and_counters_independently(self):
        cfg = {"proxies": [node("a", self.a), node("b", self.b)],
               "proxy-groups": [group("G", ["a", "b"])],
               "rules": [f"DOMAIN,test{i}.invalid,REJECT" for i in range(20000)] + ["MATCH,G"]}
        engine = self.engine(cfg)
        def updates(known):
            path = f'/updates?rules={known["rulesRevision"]}&catalog={known["catalogRevision"]}'
            code, data = verify.local_http(engine.control, path, token=engine.token)
            self.assertEqual(code, 200)
            return json.loads(data)
        initial = engine.status()
        self.assertEqual(initial["rules"], cfg["rules"])
        self.assertEqual(verify.local_http(engine.control, "/updates")[0], 401)
        self.assertEqual(engine.identify(), "A")
        steady = updates(initial)
        self.assertTrue({"rules", "groups", "providers", "unsupportedCount"}.isdisjoint(steady))
        self.assertLess(len(json.dumps(steady)), 400)
        self.assertGreater(steady["downloadTotal"], 0)
        self.assertEqual(engine.api("/proxies/G", "PUT", {"name": "b"})[0], 204)
        delta = updates(initial)
        self.assertEqual(delta["groups"][0]["current"], "b")
        self.assertNotIn("rules", delta)
        self.assertEqual(engine.identify(), "B")
        self.assertEqual(engine.reload(dict(cfg, rules=["MATCH,REJECT"])), 204)
        self.assertEqual(updates(delta)["rules"], ["MATCH,REJECT"])
        self.assertIn("403", engine.identify())

    def test_dedup_and_status_isolation_on_shared_nodes(self):
        names = [f"n{i}" for i in range(200)]
        groups = [group(f"g{i}", names, "ok", "url-test") for i in range(6)]
        cfg = {"proxies": [node(n, self.a) for n in names], "proxy-groups": groups}
        engine = self.engine(cfg)
        self.wait_for(lambda: all(n["tested"] for n in engine.status()["groups"][0]["nodes"]), 10)
        for g in engine.status()["groups"]:
            self.assertEqual(sum(n["delay"] is not None for n in g["nodes"]), 200)
        self.assertEqual(len(self.a.hits), 200)

    def test_expected_status_and_egress_are_part_of_the_probe_key(self):
        cfg = {"proxies": [node("n", self.a)],
               "proxy-groups": [dict(group("G1", ["n"]), **{"expected-status": 200}),
                                dict(group("G2", ["n"]), **{"expected-status": 204})]}
        engine = self.engine(cfg)
        for name in ("G1", "G2"):
            self.assertEqual(engine.api(f"/groups/{name}/probe", "PUT")[0], 204)
        self.assertEqual([g["nodes"][0]["delay"] is not None for g in engine.status()["groups"]],
                         [False, True])
        self.assertEqual(verify.local_http(engine.control, "/egress", "DELETE", engine.token)[0], 204)
        self.assertTrue(all(not g["nodes"][0]["tested"] for g in engine.status()["groups"]))

    def test_manual_jobs_coalesce_and_cancel_independently(self):
        cfg = {"proxies": [node("n", self.a)],
               "proxy-groups": [group(name, ["n"], "slow") for name in ("G1", "G2")]}
        engine = self.engine(cfg)
        def start(name):
            code, body = engine.api(f"/groups/{name}/probe", "POST")
            self.assertEqual(code, 200)
            return json.loads(body)["id"]
        one = start("G1")
        self.assertTrue(self.a.started.wait(2))
        self.assertEqual(start("G1"), one)
        two = start("G2")
        self.assertNotEqual(one, two)
        time.sleep(.1)
        self.assertEqual(len(self.a.hits), 1)
        self.assertTrue(json.loads(engine.api(f"/probes/{two}", "DELETE")[1])["cancelled"])
        self.a.finish.set()
        def progress():
            return json.loads(engine.api(f"/probes/{one}")[1])
        self.wait_for(lambda: progress()["done"])
        self.assertEqual(progress()["completed"], 1)
        self.assertEqual(len(self.a.hits), 1)
        self.assertEqual(engine.api("/groups/unknown/probe", "POST")[0], 404)

    def test_late_probe_after_egress_change_cannot_repopulate_history(self):
        profile = {"proxies": [node("n", self.a)], "proxy-groups": [group("G", ["n"], "slow")]}
        engine = self.engine(profile)
        with ThreadPoolExecutor(max_workers=1) as pool:
            probe = pool.submit(engine.api, "/groups/G/nodes/n/probe", "PUT")
            self.assertTrue(self.a.started.wait(2))
            self.assertEqual(verify.local_http(engine.control, "/egress", "DELETE", engine.token)[0], 204)
            self.a.finish.set()
            probe.result()
        self.assertFalse(engine.status()["groups"][0]["nodes"][0]["tested"])

    def test_ssr_half_close_delivers_remaining_downstream_data(self):
        class FinalReply(socketserver.StreamRequestHandler):
            def handle(self):
                self.request.settimeout(3)
                payload = self.rfile.read()
                self.wfile.write(b"ok" if payload.endswith(b"hello") else b"no")
        mock = self.ctx.enter_context(server(FinalReply))
        profile = {"proxies": [dict(node("n", mock), type="ssr", cipher="none",
                                    protocol="origin", obfs="plain", password="localtest")],
                   "proxy-groups": [group("G", ["n"])]}
        engine = self.engine(profile)
        with verify.socks(engine.proxy, "server.test", 25) as client:
            client.settimeout(3)
            client.sendall(b"hello")
            client.shutdown(socket.SHUT_WR)
            self.assertEqual(verify.receive(client, 2), b"ok")


    def test_check_resolves_relative_file_providers_and_unknown_targets(self):
        cfg = {"proxy-providers": {"P": by_file("P")}, "proxy-groups": [group("G", ["n"])]}
        engine = self.engine(cfg, {"P": [node("n", self.a)]}, start=False)
        self.assertEqual(engine.check(), 0)
        engine.write_nodes("P", [node("different", self.b)])
        self.assertNotEqual(engine.check(), 0)
        engine.write_nodes("P", [node("n", self.a), node("n", self.b)])
        self.assertNotEqual(engine.check(), 0)

    def test_success_elsewhere_does_not_hide_a_failed_pin_update(self):
        profile = {"proxy-providers": {"A": by_file("A"), "B": by_file("B")},
                   "proxy-groups": [by_provider("G1", "A"), by_provider("G2", "B")]}
        engine = self.engine(profile, {"A": [node("a", self.a)], "B": [node("b", self.b)]})
        self.assertEqual(engine.api("/proxies/G1", "PUT", {"name": "a"})[0], 204)
        engine.write_nodes("A", [node("renamed", self.a)])
        self.assertEqual(engine.api("/subscriptions/A", "PUT")[0], 502)
        self.assertEqual(engine.api("/subscriptions/B", "PUT")[0], 204)
        self.assertIn("固定", engine.status()["warning"])
        self.assertEqual(engine.api("/proxies/G1", "DELETE")[0], 204)
        self.assertEqual(engine.api("/subscriptions/A", "PUT")[0], 204)
        self.assertIsNone(engine.status()["warning"])

    def test_rule_reload_and_unrelated_source_refresh_preserve_manual_job(self):
        cfg = {"proxy-providers": {"B": by_file("B")},
               "proxies": [node("x", self.a)],
               "proxy-groups": [group("G", ["x"], "slow"), by_provider("B-group", "B")]}
        engine = self.engine(cfg, {"B": [node("b", self.b)]})
        job = json.loads(engine.api("/groups/G/probe", "POST")[1])
        self.assertTrue(self.a.started.wait(2))
        self.assertEqual(engine.api("/proxies/G", "PUT", {"name": "x"})[0], 204)
        self.assertEqual(engine.api("/configs", "PATCH", {"mode": "global"})[0], 204)
        before = engine.status()
        self.assertEqual(engine.reload(dict(cfg, rules=["DOMAIN,blocked.invalid,REJECT", "MATCH,G"])), 204)
        after = engine.status()
        self.assertEqual(after["mode"], "global")
        self.assertEqual(after["groups"][0]["fixed"], "x")
        self.assertEqual(after["catalogRevision"], before["catalogRevision"])
        self.assertGreater(after["rulesRevision"], before["rulesRevision"])
        self.assertEqual(engine.api("/subscriptions/B", "PUT")[0], 204)
        self.a.finish.set()
        def progress():
            return json.loads(engine.api(f'/probes/{job["id"]}')[1])
        self.wait_for(lambda: progress()["done"])
        self.assertFalse(progress()["cancelled"])
        self.assertEqual(progress()["completed"], 1)
        self.assertEqual(len(self.a.hits), 1)

    def test_expired_cache_starts_immediate_refresh_without_dropping_old_route(self):
        sub = self.ctx.enter_context(server(Subscription))
        sub.upstream = self.a
        profile = {"proxy-providers": {"p": {"type": "http", "url": f"http://127.0.0.1:{sub.port}/",
                                             "interval": 60}},
                   "proxy-groups": [by_provider("G", "p")]}
        engine = self.engine(profile, start=False)
        with contextlib.ExitStack() as first:
            engine.start(first)
        cache, = (engine.folder / ".fastway").glob("*.yaml")
        at = time.time() - 100
        os.utime(cache, (at, at))
        engine.start(self.ctx)
        self.assertTrue(sub.started.wait(2))
        self.assertEqual(engine.status()["groups"][0]["current"], "old")
        self.assertEqual(engine.identify(), "A")
        sub.finish.set()
        self.wait_for(lambda: engine.status()["groups"][0]["current"] == "new")


if __name__ == "__main__":
    unittest.main()
