"""Live subscription refresh with synthetic loopback sources."""
import contextlib
import json
import socket
import tempfile
import time
import unittest
from concurrent.futures import ThreadPoolExecutor

from test_core import (CatalogSubscription, Engine, Node, Subscription,
                       by_file, by_provider, node, server, verify)
from test_udp import associate, frame, udp


class ProviderRefresh(unittest.TestCase):
    def setUp(self):
        self.ctx = contextlib.ExitStack()
        self.addCleanup(self.ctx.close)
        self.folder = self.ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp"))
        self.upstream = self.ctx.enter_context(server(Node, "A"))

    def start(self, sources):
        providers = {name: {"type": "http", "url": f"http://127.0.0.1:{sub.port}/"}
                     for name, sub in sources.items()}
        profile = {"proxy-providers": providers,
                   "proxy-groups": [by_provider("G" + name, name) for name in sources]}
        engine = Engine(self.folder, profile, {})
        engine.start(self.ctx)
        return engine

    def source(self, handler=CatalogSubscription):
        sub = self.ctx.enter_context(server(handler))
        sub.upstream = self.upstream
        sub.status = "200 OK"
        sub.nodes = [node("a", self.upstream)]
        return sub

    def test_usage_refresh_preserves_probe_results_and_pin(self):
        sub = self.source()
        sub.nodes[0].update(username="fixture", password="initial")
        engine = self.start({"p": sub})
        self.assertEqual(engine.api("/proxies/Gp", "PUT", {"name": "a"})[0], 204)
        self.assertEqual(engine.api("/groups/Gp/nodes/a/probe", "PUT")[0], 200)
        before = engine.status()
        self.assertTrue(before["groups"][0]["nodes"][0]["tested"])
        self.assertEqual(engine.api("/subscriptions/p", "PUT")[0], 204)
        after = engine.status()
        self.assertEqual(after["groups"], before["groups"])
        self.assertEqual(after["groups"][0]["fixed"], "a")
        self.assertEqual(after["providers"][0]["usage"]["Download"], 2)
        self.assertGreater(after["catalogRevision"], before["catalogRevision"])
        cache, = (engine.folder / ".fastway").glob("*.yaml")
        usage = json.loads(cache.read_bytes().splitlines()[0].removeprefix(b"# Fastway-Usage: "))
        self.assertEqual(usage["Download"], 2)
        sub.nodes[0]["password"] = "rotation"
        self.assertEqual(engine.api("/subscriptions/p", "PUT")[0], 204)
        self.assertFalse(engine.status()["groups"][0]["nodes"][0]["tested"])

    def test_identical_file_preserves_udp_association_and_revision(self):
        listener = self.ctx.enter_context(socket.socket())
        listener.settimeout(2)
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        proxy = {"name": "s", "type": "socks5", "server": "127.0.0.1",
                 "port": listener.getsockname()[1], "udp": True}
        profile = {"proxy-providers": {"p": by_file("p")},
                   "proxy-groups": [by_provider("G", "p")], "rules": ["MATCH,G"]}
        engine = Engine(self.folder, profile, {"p": [proxy]})
        engine.start(self.ctx)
        client = self.ctx.enter_context(udp())
        origin = self.ctx.enter_context(udp())
        control, relay = associate(engine.proxy)
        self.ctx.enter_context(control)
        packet = frame(("resource.invalid", 443), b"before")
        client.sendto(packet, relay)
        upstream = self.ctx.enter_context(listener.accept()[0])
        upstream.settimeout(2)
        self.assertEqual(verify.receive(upstream, 3), b"\x05\x01\x00")
        upstream.sendall(b"\x05\x00")
        self.assertEqual(verify.receive(upstream, 10)[:4], b"\x05\x03\x00\x01")
        upstream.sendall(b"\x05\x00\x00" + frame(origin.getsockname(), b"")[3:])
        actual, peer = origin.recvfrom(65535)
        self.assertEqual(actual, packet)
        revision = engine.status()["catalogRevision"]
        self.assertEqual(engine.api("/subscriptions/p", "PUT")[0], 204)
        self.assertEqual(engine.status()["catalogRevision"], revision)
        packet = frame(("resource.invalid", 443), b"after")
        client.sendto(packet, relay)
        self.assertEqual(origin.recvfrom(65535), (packet, peer))

    def test_network_change_discards_inflight_response_and_cache(self):
        sub = self.source(Subscription)
        engine = self.start({"p": sub})
        cache, = (engine.folder / ".fastway").glob("*.yaml")
        previous = cache.read_bytes()
        with ThreadPoolExecutor(max_workers=1) as pool:
            task = pool.submit(engine.api, "/subscriptions/p", "PUT")
            try:
                self.assertTrue(sub.started.wait(2))
                self.assertEqual(verify.local_http(engine.control, "/egress", "DELETE", engine.token)[0], 204)
            finally:
                sub.finish.set()
            self.assertEqual(task.result()[0], 502)
        self.assertEqual(engine.status()["groups"][0]["current"], "old")
        self.assertEqual(cache.read_bytes(), previous)
        self.assertFalse(list(cache.parent.glob("*.temp")))
        self.assertEqual(engine.api("/subscriptions/p", "PUT")[0], 204)
        self.assertEqual(engine.status()["groups"][0]["current"], "new")

    def test_concurrent_manual_requests_share_four_slots(self):
        sources = {str(i): self.source(Subscription) for i in range(6)}
        engine = self.start(sources)
        with ThreadPoolExecutor(max_workers=6) as pool:
            tasks = [pool.submit(engine.api, f"/subscriptions/{name}", "PUT") for name in sources]
            try:
                deadline = time.monotonic() + 2
                while sum(s.started.is_set() for s in sources.values()) < 4 and time.monotonic() < deadline:
                    time.sleep(.01)
                time.sleep(.1)
                self.assertEqual(sum(s.started.is_set() for s in sources.values()), 4)
            finally:
                for sub in sources.values():
                    sub.finish.set()
            self.assertEqual([task.result()[0] for task in tasks], [204] * 6)

    def test_manual_failure_wakes_only_its_timer(self):
        sub, other, denied, invalid = [self.source() for _ in range(4)]
        engine = self.start({"p": sub, "q": other, "r": denied, "s": invalid})
        denied.status = "403 Forbidden"
        invalid.body = b"proxies: []"
        for name in ["r", "s"]:
            self.assertEqual(engine.api(f"/subscriptions/{name}", "PUT")[0], 502)
        sub.status = "503 Unavailable"
        self.assertEqual(engine.api("/subscriptions/p", "PUT")[0], 502)
        self.assertEqual(engine.status()["groups"][0]["current"], "a")
        sub.status = "200 OK"
        sub.nodes = [node("recovered", self.upstream)]
        deadline = time.monotonic() + 20
        while engine.status()["groups"][0]["current"] != "recovered":
            if time.monotonic() >= deadline:
                self.fail("transient failure did not trigger an early refresh")
            time.sleep(.2)
        self.assertEqual(len(sub.hits), 3)
        self.assertEqual(len(other.hits), 1)
        self.assertEqual((len(denied.hits), len(invalid.hits)), (2, 2))
        self.assertIsNotNone(engine.status()["warning"])
        denied.status = "200 OK"
        invalid.body = None
        for name in ["r", "s"]:
            self.assertEqual(engine.api(f"/subscriptions/{name}", "PUT")[0], 204)
        self.assertIsNone(engine.status()["warning"])


if __name__ == "__main__":
    unittest.main()
