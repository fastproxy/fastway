"""Run from the repository root after building Core, like test_core.py."""
import contextlib
import json
import socketserver
import tempfile
import time
import unittest

from test_core import Engine, group, node, server, verify


class Upstream(socketserver.StreamRequestHandler):
    def handle(self):
        self.request.settimeout(4)
        request = self.rfile.readline(2048).split()
        if len(request) < 2 or request[0] != b"CONNECT" or request[1] == b"probe.test:80":
            return
        while self.rfile.readline(4096) not in (b"\r\n", b""):
            pass
        proxy = self.server
        proxy.hits.append(time.monotonic())
        if proxy.action == "stall":
            proxy.payload.append(self.rfile.read(1))
            proxy.finish.set()
            return
        if proxy.action == "fail" or (proxy.action == "fail_once" and len(proxy.hits) == 1):
            self.wfile.write(b"HTTP/1.1 503 Unavailable\r\n\r\n")
            return
        if proxy.action == "slow":
            time.sleep(0.65)
        self.wfile.write(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        proxy.payload.append(self.rfile.readline(256))
        self.wfile.write(proxy.name.encode() + b"\n")
        self.rfile.read(1)


class Failover(unittest.TestCase):
    def setUp(self):
        self.ctx = contextlib.ExitStack()
        self.addCleanup(self.ctx.close)
        self.a, self.b, self.c = [self.ctx.enter_context(server(Upstream, name)) for name in "ABC"]
        for proxy in (self.a, self.b, self.c):
            proxy.action = "accept"
            proxy.payload = []

    def engine(self, members=("A", "B", "C"), kind="url-test", extra=()):
        proxies = [node(proxy.name, proxy) for proxy in (self.a, self.b, self.c)]
        proxies.append(node("Alias", self.a))
        profile = {"proxies": proxies, "proxy-groups": [group("G", members, kind=kind), *extra],
                   "rules": ["MATCH,G"]}
        folder = self.ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp"))
        engine = Engine(folder, profile, {})
        engine.start(self.ctx)
        return engine

    def test_stall_uses_next_node_closes_loser_and_records_winner(self):
        self.a.action = "stall"
        engine = self.engine()
        with verify.dial(engine.proxy) as client:
            client.sendall(b"CONNECT resource.test:443 HTTP/1.1\r\nHost: resource.test:443\r\n\r\nidentify\n")
            self.assertIn("200 OK", verify.read_header(client))
            self.assertEqual(verify.receive(client, 2), b"B\n")
            self.assertTrue(self.a.finish.wait(1))
            self.assertEqual(self.a.payload, [b""])
            self.assertEqual(self.b.payload, [b"identify\n"])
            self.assertFalse(self.c.hits)
            gap = self.b.hits[0] - self.a.hits[0]
            self.assertGreater(gap, 0.2)
            self.assertLess(gap, 1.5)
            status, body = engine.api("/connections")
            self.assertEqual(status, 200)
            flow, = json.loads(body)["connections"]
            self.assertEqual((flow["chains"], flow["rule"]), (["B", "G"], "MATCH"))

    def test_healthy_first_node_needs_no_other_connection(self):
        self.assertEqual(self.engine().identify(), "A")
        self.assertFalse(self.b.hits or self.c.hits)

    def test_failed_attempts_advance_without_stagger_and_stop_at_three(self):
        self.a.action = self.b.action = self.c.action = "fail"
        result = self.engine(("A", "B", "C", "Alias")).identify()
        self.assertIn("502", result)
        self.assertEqual([len(proxy.hits) for proxy in (self.a, self.b, self.c)], [1, 1, 1])
        self.assertLess(self.c.hits[0] - self.a.hits[0], 0.35)

    def test_same_endpoint_is_not_dialed_in_parallel(self):
        self.a.action = "stall"
        self.assertEqual(self.engine(("A", "Alias", "B")).identify(), "B")
        self.assertEqual(len(self.a.hits), 1)

    def test_endpoint_alias_can_retry_after_failure(self):
        self.a.action = "fail_once"
        self.assertEqual(self.engine(("A", "Alias", "B")).identify(), "A")
        self.assertEqual(len(self.a.hits), 2)
        self.assertFalse(self.b.hits)

    def test_third_node_can_win_after_two_stalls(self):
        self.a.action = self.b.action = "stall"
        self.assertEqual(self.engine().identify(), "C")
        for loser in (self.a, self.b):
            self.assertTrue(loser.finish.wait(1))
            self.assertEqual(loser.payload, [b""])
        self.assertGreater(self.c.hits[0] - self.b.hits[0], 0.2)

    def test_pin_failure_stays_on_pinned_node(self):
        self.b.action = "fail"
        engine = self.engine()
        self.assertEqual(engine.api("/groups/G/selection", "PUT", {"name": "B"})[0], 204)
        self.assertIn("502", engine.identify())
        self.assertEqual(len(self.b.hits), 1)
        self.assertFalse(self.a.hits or self.c.hits)

    def test_explicit_order_and_nested_groups_wait_for_primary(self):
        self.a.action = "slow"
        inner = group("Inner", ["A", "B"], kind="url-test")
        for kind, members in [("fallback", ["A", "B"]), ("select", ["Inner", "C"]),
                              ("url-test", ["Inner", "C"]), ("url-test", ["A", "B", "REJECT"])]:
            with self.subTest(kind=kind, members=members):
                engine = self.engine(members, kind, [inner])
                self.assertEqual(engine.identify(), "A")
                self.assertFalse(self.b.hits or self.c.hits)

    def test_reject_stops_fallback(self):
        self.a.action = "fail"
        self.assertIn("403", self.engine(("A", "REJECT", "B")).identify())
        self.assertFalse(self.b.hits)

    def test_direct_is_terminal(self):
        self.a.action = "fail"
        echo = self.ctx.enter_context(server(verify.Echo))
        engine = self.engine(("A", "DIRECT", "B"))
        with verify.socks(engine.proxy, "127.0.0.1", echo.port) as client:
            client.sendall(b"ok")
            self.assertEqual(verify.receive(client, 2), b"ok")
        self.assertFalse(self.b.hits)


if __name__ == "__main__":
    unittest.main()
