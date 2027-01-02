"""Real UDP associations, routing and revocation on loopback, without a TUN."""
import contextlib
import json
import socket
import struct
import tempfile
import time
import unittest

from test_core import CatalogSubscription, Engine, by_file, by_provider, group, server, verify
from test_compatibility import executable


def frame(address, data):
    host, port = address[:2]
    try:
        encoded = b"\x01" + socket.inet_pton(socket.AF_INET, host)
    except OSError:
        try:
            encoded = b"\x04" + socket.inet_pton(socket.AF_INET6, host)
        except OSError:
            encoded = b"\x03" + bytes([len(host)]) + host.encode("ascii")
    return b"\0\0\0" + encoded + struct.pack("!H", port) + data


def udp(family=socket.AF_INET):
    sock = socket.socket(family, socket.SOCK_DGRAM)
    sock.settimeout(2)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 65535)
    sock.bind(("127.0.0.1" if family == socket.AF_INET else "::1", 0))
    return sock


def associate(proxy, source=("0.0.0.0", 0), expect=0):
    ctl = verify.dial(proxy)
    try:
        ctl.sendall(b"\x05\x01\x00")
        assert verify.receive(ctl, 2) == b"\x05\x00"
        ctl.sendall(b"\x05\x03\x00" + frame(source, b"")[3:])
        reply = verify.receive(ctl, 10)
        assert reply[:4] == bytes([5, expect, 0, 1]), reply
        return ctl, (socket.inet_ntoa(reply[4:8]), int.from_bytes(reply[-2:], "big"))
    except BaseException:
        ctl.close()
        raise


class UdpProxy(unittest.TestCase):
    def setUp(self):
        self.ctx = contextlib.ExitStack()
        self.addCleanup(self.ctx.close)
        self.client = self.ctx.enter_context(udp())
        self.origin = self.ctx.enter_context(udp())
        self.unavailable = self.ctx.enter_context(udp())

    def start(self, rules, fixed=False, node=None, nested=False):
        folder = self.ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp"))
        self.profile = {
            "proxies": [node or {"name": "tcp-only", "type": "http", "server": "127.0.0.1",
                                 "port": self.unavailable.getsockname()[1]}],
            "proxy-groups": [group("G", [node["name"] if node else "tcp-only", "DIRECT"])],
            "rules": rules,
        }
        if nested:
            for i in range(3):
                self.profile["proxies"].append({"name": f"http-{i}", "type": "http",
                                                "server": "127.0.0.1", "port": 1})
                self.profile["proxy-groups"].append(group(f"T{i}", [f"http-{i}"]))
            self.profile["proxy-groups"].append(group("All", ["T0", "T1", "T2", "G"], kind="fallback"))
        self.engine = Engine(folder, self.profile, {})
        self.engine.start(self.ctx)
        source = self.client.getsockname() if fixed else ("0.0.0.0", 0)
        ctl, self.relay = associate(self.engine.proxy, source)
        self.control = self.ctx.enter_context(ctl)
        self.assertEqual(self.relay[0], "127.0.0.1")
        self.assertNotEqual(self.relay[1], 0)

    def exchange(self, data, origin=None):
        target = origin or self.origin
        self.client.sendto(frame(target.getsockname(), data), self.relay)
        packet, address = target.recvfrom(65535)
        self.assertEqual(packet, data)
        for response in (b"first", data):
            target.sendto(response, address)
            self.assertEqual(self.client.recvfrom(65535), (frame(target.getsockname(), response), self.relay))
        return address

    def assert_quiet(self, sock):
        saved = sock.gettimeout()
        try:
            sock.settimeout(0.15)
            with self.assertRaises(socket.timeout):
                sock.recvfrom(65535)
        finally:
            sock.settimeout(saved)

    def test_first_matching_suffix_for_a_literal_address_and_revocation(self):
        padding = [f"DOMAIN,other{i}.test,REJECT" for i in range(256)]
        rules = padding + ["DOMAIN-SUFFIX,0.1,DIRECT", "DOMAIN,127.0.0.1,REJECT", "MATCH,REJECT"]
        self.start(rules)
        self.exchange(b"earlier suffix")
        code, data = self.engine.api("/connections")
        self.assertEqual(code, 200)
        flow, = json.loads(data)["connections"]
        self.assertEqual((flow["rule"], flow["rulePayload"]), ("DOMAIN-SUFFIX", "0.1"))
        revoked = ["NETWORK,udp,REJECT"] + rules
        self.assertEqual(self.engine.reload(dict(self.profile, rules=revoked)), 204)
        self.await_no_flows()
        self.client.sendto(frame(self.origin.getsockname(), b"blocked"), self.relay)
        self.assert_quiet(self.origin)

    def test_multiple_targets_reply_boundaries_and_stats(self):
        self.start(["NETWORK,udp,DIRECT", "MATCH,REJECT"])
        first = self.exchange(b"alpha")
        self.assertEqual(first, self.exchange(b""))
        self.assertEqual(first, self.exchange(bytes(range(256)) * 240))
        second = self.ctx.enter_context(udp())
        self.exchange(b"beta", second)
        code, body = self.engine.api("/connections")
        self.assertEqual(code, 200)
        flows = json.loads(body)["connections"]
        self.assertEqual(len(flows), 2)
        for flow in flows:
            self.assertEqual(flow["chains"], ["DIRECT"])
            self.assertEqual(flow["metadata"]["network"], "udp")
            self.assertEqual(flow["rule"], "NETWORK")
            self.assertGreater(flow["download"], 0)
        self.assertEqual(self.engine.api("/connections/" + flows[0]["id"], "DELETE")[0], 204)

    def test_ipv6_and_real_process_udp(self):
        self.start([f"AND,((NETWORK,udp),(PROCESS-NAME,{executable().name})),DIRECT", "MATCH,REJECT"])
        self.exchange(b"v4")
        self.exchange(b"v6", self.ctx.enter_context(udp(socket.AF_INET6)))

    def test_bursts_to_one_destination_stay_in_their_own_associations(self):
        self.start(["NETWORK,udp,DIRECT", "MATCH,REJECT"], fixed=True)
        second = self.ctx.enter_context(udp())
        control, relay = associate(self.engine.proxy, second.getsockname())
        self.ctx.enter_context(control)
        targets = [(self.client, self.relay), (second, relay)]
        address = self.origin.getsockname()
        peers = {}
        for batch in range(64):
            expected = [[], []]
            for seq in range(4):
                for idx, (client, server) in enumerate(targets):
                    body = bytes([idx, batch, seq]) + bytes(range(256)) * 4
                    client.sendto(frame(address, body), server)
                    expected[idx].append((frame(address, body), server))
            for _ in range(8):
                body, remote = self.origin.recvfrom(2048)
                self.assertEqual(peers.setdefault(body[0], remote), remote)
                self.origin.sendto(body, remote)
            for idx, (client, _) in enumerate(targets):
                self.assertCountEqual([client.recvfrom(2048) for _ in range(4)], expected[idx])
        self.assertNotEqual(peers[0], peers[1])
        control.close()
        self.exchange(b"first remains active")
        self.control.close()
        self.await_no_flows()

    def test_full_association_releases_capacity_without_evicting_existing_flows(self):
        self.start(["MATCH,DIRECT"], fixed=True)
        origins = [self.ctx.enter_context(udp()) for _ in range(32)]
        for idx, origin in enumerate(origins):
            self.exchange(bytes([idx]), origin)
        self.client.sendto(frame(self.origin.getsockname(), b"excess"), self.relay)
        self.assert_quiet(self.origin)
        self.exchange(b"still live", origins[0])

        def active():
            return json.loads(self.engine.api("/connections")[1])["connections"]

        connections = active()
        self.assertEqual(len(connections), 32)
        self.assertEqual(self.engine.api("/connections/" + connections[0]["id"], "DELETE")[0], 204)
        deadline = time.monotonic() + 2
        while len(active()) == 32 and time.monotonic() < deadline:
            time.sleep(.01)
        self.assertEqual(len(active()), 31)
        self.exchange(b"slot reused")
        self.control.close()
        self.await_no_flows()

    def via_socks(self, enabled, nested=False):
        tcp = self.ctx.enter_context(socket.socket())
        tcp.settimeout(2)
        tcp.bind(("127.0.0.1", 0))
        tcp.listen()
        node = {"name": "upstream", "type": "socks5", "server": "127.0.0.1",
                "port": tcp.getsockname()[1], "udp": enabled}
        target = "All" if nested else "G"
        self.start([f"NETWORK,udp,{target}", "MATCH,REJECT"], node=node, nested=nested)
        entry = self.engine.status()["groups"][0]["nodes"][0]
        self.assertEqual(entry.get("udp", False), enabled)
        return tcp

    def test_upstream_preserves_domain_and_revokes_on_control_eof(self):
        tcp = self.via_socks(True, nested=True)
        address = ("resource.invalid", 443)
        packet = frame(address, b"request")
        self.client.sendto(packet, self.relay)
        ctl = self.ctx.enter_context(tcp.accept()[0])
        ctl.settimeout(2)
        self.assertEqual(verify.receive(ctl, 3), b"\x05\x01\x00")
        ctl.sendall(b"\x05\x00")
        request = verify.receive(ctl, 10)
        self.assertEqual(request[:4], b"\x05\x03\x00\x01")
        ctl.sendall(b"\x05\x00\x00" + frame(self.origin.getsockname(), b"")[3:])
        actual, peer = self.origin.recvfrom(65535)
        self.assertEqual(actual, packet)
        for response in [frame(("resource.invalid", 80), b"wrong-port"),
                         frame(("wrong.invalid", 443), b"wrong-domain")]:
            self.origin.sendto(response, peer)
        self.origin.sendto(frame(("192.0.2.1", 443), b"answer"), peer)
        self.assertEqual(self.client.recvfrom(65535), (frame(address, b"answer"), self.relay))
        self.assert_quiet(self.client)
        flow, = json.loads(self.engine.api("/connections")[1])["connections"]
        self.assertEqual(flow["chains"], ["upstream", "All"])
        self.assertEqual(flow["metadata"]["host"], address[0])
        self.assertEqual(flow["upload"], len(b"request"))
        self.assertEqual(flow["download"], len(b"answer"))
        ctl.close()
        self.await_no_flows()
        self.assertEqual(self.engine.api("/groups/All/selection", "PUT", {"name": "T0"})[0], 204)
        self.client.sendto(packet, self.relay)
        tcp.settimeout(.15)
        with self.assertRaises(socket.timeout):
            tcp.accept()

    def test_disabled_udp_neither_connects_nor_falls_back(self):
        tcp = self.via_socks(False)
        self.client.sendto(frame(self.origin.getsockname(), b"no-fallback"), self.relay)
        self.assert_quiet(self.origin)
        tcp.settimeout(.15)
        with self.assertRaises(socket.timeout):
            tcp.accept()

    def test_group_udp_policy_applies_to_an_explicit_pin_and_nested_groups(self):
        self.start(["NETWORK,udp,All", "MATCH,REJECT"], nested=True)
        for name, member in [("G", "DIRECT"), ("All", "G")]:
            self.assertEqual(self.engine.api(f"/groups/{name}/selection", "PUT", {"name": member})[0], 204)
        self.exchange(b"initial")
        for blocked in ["G", "All"]:
            for row in self.profile["proxy-groups"]:
                row["disable-udp"] = row["name"] == blocked
            self.assertEqual(self.engine.reload(self.profile), 204)
            self.await_no_flows()
            self.client.sendto(frame(self.origin.getsockname(), b"blocked"), self.relay)
            self.assert_quiet(self.origin)
        for row in self.profile["proxy-groups"]:
            row["disable-udp"] = False
        self.assertEqual(self.engine.reload(self.profile), 204)
        self.exchange(b"enabled")

    def test_provider_override_stops_udp_on_initial_load_and_refresh(self):
        listener = self.ctx.enter_context(socket.socket())
        listener.settimeout(.15)
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        node = {"name": "upstream", "type": "socks5", "server": "127.0.0.1",
                "port": listener.getsockname()[1], "udp": True}
        profile = {
            "proxy-providers": {"p": {**by_file("p"), "override": {"udp": False}}},
            "proxy-groups": [by_provider("G", "p")], "rules": ["MATCH,G"],
        }
        folder = self.ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp"))
        self.engine = Engine(folder, profile, {"p": [node]})
        self.engine.start(self.ctx)
        ctl, relay = associate(self.engine.proxy)
        self.ctx.enter_context(ctl)
        for refresh in [False, True]:
            if refresh:
                self.assertEqual(self.engine.api("/providers/proxies/p", "PUT")[0], 204)
            self.client.sendto(frame(self.origin.getsockname(), b"blocked"), relay)
            with self.assertRaises(socket.timeout):
                listener.accept()
            self.assertFalse(self.engine.status()["groups"][0]["nodes"][0].get("udp"))

    def test_http_provider_and_group_udp_restrictions_survive_cached_restart(self):
        sub = self.ctx.enter_context(server(CatalogSubscription))
        sub.status = "200 OK"
        sub.nodes = [{"name": "socks", "server": "127.0.0.1", "port": 1,
                      "type": "socks5", "udp": True}]
        source = {"type": "http", "url": f"http://127.0.0.1:{sub.port}/nodes"}
        profile = {
            "proxy-providers": {"p": source},
            "proxy-groups": [by_provider("G", "p"),
                             {**by_provider("Disabled", "p"), "disable-udp": True}],
            "rules": ["MATCH,G"],
        }
        folder = self.ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp"))
        for override, allowed in [({"udp": False}, False), ({}, True),
                                  ({"udp-over-tcp": {"enabled": True}}, False)]:
            source["override"] = override
            with contextlib.ExitStack() as ctx:
                engine = Engine(folder, profile, {})
                engine.start(ctx)
                groups = engine.status()["groups"]
                self.assertEqual(groups[0]["nodes"][0].get("udp", False), allowed)
                self.assertFalse(groups[1]["nodes"][0].get("udp"))
                self.assertTrue(all(g["nodes"][0]["available"] for g in groups))
        self.assertEqual(sub.hits, [b"/nodes"])
        sub.nodes[0]["udp"] = False
        source["override"] = {"udp": True}
        engine = Engine(folder, profile, {})
        engine.start(self.ctx)
        self.assertEqual(engine.api("/subscriptions/p", "PUT")[0], 204)
        self.assertFalse(engine.status()["groups"][0]["nodes"][0].get("udp"))

    def test_invalid_fragments_spoof_and_lifetime(self):
        self.start(["MATCH,DIRECT"])
        impostor = self.ctx.enter_context(udp())
        packet = frame(self.origin.getsockname(), b"x")
        for datagram in [b"", b"\x00\x00\x00", b"\0\0\0\x03\xFFT", b"\0\0\0\x05",
                         b"\0\0\1" + packet[3:], b"\1\0\0" + packet[3:], packet[:8] + b"\x00\x00"]:
            impostor.sendto(datagram, self.relay)
        self.assert_quiet(self.origin)
        peer = self.exchange(b"hello")
        impostor.sendto(packet, self.relay)
        self.assert_quiet(self.origin)
        impostor.sendto(b"unsolicited", peer)
        self.assert_quiet(self.client)
        self.control.close()
        self.await_no_flows()
        self.client.sendto(packet, self.relay)
        self.assert_quiet(self.origin)

    def await_no_flows(self):
        deadline = time.monotonic() + 2
        while time.monotonic() < deadline:
            if not json.loads(self.engine.api("/connections")[1])["connections"]:
                return
            time.sleep(.02)
        self.fail("UDP flows did not close")

    def test_peer_constraint_and_changed_policy(self):
        self.start(["MATCH,DIRECT"], fixed=True)
        ctl, _ = associate(self.engine.proxy, ("192.0.2.2", 2020), expect=2)
        ctl.close()
        self.ctx.enter_context(udp()).sendto(frame(self.origin.getsockname(), b"other"), self.relay)
        self.assert_quiet(self.origin)
        self.exchange(b"allowed")
        self.assertEqual(self.engine.reload({**self.profile, "rules": ["MATCH,REJECT"]}), 204)
        self.await_no_flows()
        self.client.sendto(frame(self.origin.getsockname(), b"blocked"), self.relay)
        self.assert_quiet(self.origin)

    def test_pin_or_unsupported_proxy_does_not_turn_into_direct(self):
        self.start(["NETWORK,tcp,DIRECT", "MATCH,G"])
        packet = frame(self.origin.getsockname(), b"forbidden")
        self.client.sendto(packet, self.relay)
        self.assert_quiet(self.origin)
        self.assertEqual(self.engine.api("/groups/G/selection", "PUT", {"name": "DIRECT"})[0], 204)
        self.exchange(b"selected")
        self.assertEqual(self.engine.api("/groups/G/selection", "PUT", {"name": "tcp-only"})[0], 204)
        self.await_no_flows()
        self.client.sendto(packet, self.relay)
        self.assert_quiet(self.origin)


if __name__ == "__main__":
    unittest.main()
