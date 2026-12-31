"""Independent paired routes with local TLS peers and an auxiliary gateway."""
import contextlib
import shutil
import socket
import socketserver
import ssl
import time
import unittest

from test_core import Engine, by_file, group, node, server, verify
from test_private_h2 import MultiplexPeer, StandbyPeer, h2
from test_private_proxy import LOCAL, issue
from test_private_udp import MAGIC, PrivateUdpFixture, packet, receive
from test_udp import associate, frame, udp


class Backup(socketserver.StreamRequestHandler):
    def handle(self):
        self.request.settimeout(4)
        request = self.rfile.readline(2048).split()
        if request[:1] == [b"CONNECT"]:
            self.server.hits.append(request[1])


class PairedSocks(socketserver.BaseRequestHandler):
    def handle(self):
        self.request.settimeout(4)
        try:
            with self.server.tls.wrap_socket(self.request, server_side=True) as sock:
                self.server.protocols.append(sock.selected_alpn_protocol())
                if verify.receive(sock, 3) != b"\x05\x01\x00":
                    return
                sock.sendall(b"\x05\x00")
                command = verify.receive(sock, 4)
                if command == b"\x05\x01\x00\x03":
                    host = verify.receive(sock, verify.receive(sock, 1)[0]).decode()
                elif command == b"\x05\x01\x00\x01":
                    host = socket.inet_ntoa(verify.receive(sock, 4))
                else:
                    return
                port = int.from_bytes(verify.receive(sock, 2), "big")
                self.server.hits.append((host, port))
                if host == "probe.test":
                    sock.sendall(b"\x05\x00\x00\x01" + bytes(6))
                    verify.read_header(sock)
                    status = b"204 No Content" if self.server.healthy else b"503 Unavailable"
                    sock.sendall(b"HTTP/1.1 " + status + b"\r\nContent-Length: 0\r\n\r\n")
                    return
                if host == "denied.test":
                    time.sleep(0.6)  # Longer than the automatic group's racing delay.
                    sock.sendall(b"\x05\x02\x00\x01" + bytes(6))
                    return
                sock.sendall(b"\x05\x00\x00\x01" + bytes(6))
                if (host, port) == ("192.0.2.1", 65535):
                    sock.sendall(MAGIC)
                    if verify.receive(sock, len(MAGIC)) == MAGIC:
                        self.server.targets.append(receive(sock))
                        sock.sendall(b"\0")
                        sock.sendall(packet(receive(sock)))
                    return
                while data := sock.recv(4096):
                    sock.sendall(data)
        except OSError:
            pass


class PrivatePaths(PrivateUdpFixture):
    def install(self, name, port, pair, network, listener=None):
        shutil.copytree(pair / "client", self.root / f".fastway/identities/{LOCAL}-{port}")
        path = {"name": name, "type": "fastway-mtls", "server": LOCAL,
                "port": port, "network": network}
        if listener is not None:
            path["x-fastway-transport-port"] = listener
        return path

    def mock(self, handler, pair, alpn):
        peer = self.ctx.enter_context(server(handler))
        peer.protocols, peer.responses, peer.targets = [], {}, []
        peer.healthy = True
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.minimum_version = ssl.TLSVersion.TLSv1_3
        tls.verify_mode = ssl.CERT_REQUIRED
        tls.load_verify_locations(pair / "server/client-ca.crt")
        tls.load_cert_chain(pair / "server/server.crt", pair / "server/server.key")
        tls.set_alpn_protocols([alpn])
        peer.tls = tls
        return peer

    @unittest.skipUnless(h2, "requires Python h2")
    def test_adaptive_switches_protocol_on_one_gateway_without_replaying_or_migrating(self):
        primary = self.mock(MultiplexPeer, self.pair, "h2")
        auxiliary = self.mock(PairedSocks, self.pair, "fastway-socks/5")
        main = self.install("Main", primary.port, self.pair, "h2")
        other = dict(main, name="Other", network="socks5")
        other["x-fastway-transport-port"] = auxiliary.port
        routes = group("Personal", ["Main", "Other"], kind="adaptive")
        routes["expected-status"] = 204
        primary.replies = {"probe.test:80": b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n"}
        engine = Engine(self.root, {"proxies": [main, other], "proxy-groups": [routes]}, {})
        engine.start(self.ctx)

        def health(healthy):
            primary.responses["probe.test:80"] = "200" if healthy else "403"
            auxiliary.healthy = not healthy
            self.assertEqual(engine.api("/groups/Personal/probe", "PUT")[0], 204)
            self.assertEqual(engine.status()["groups"][0]["current"], "Main" if healthy else "Other")

        health(True)
        with verify.socks(engine.proxy, "first.test", 443) as a:
            a.sendall(b"first")
            self.assertEqual(verify.receive(a, 5), b"first")
            health(False)
            with verify.socks(engine.proxy, "second.test", 443) as b:
                health(True)
                for stream in (a, b):
                    stream.sendall(b"held")
                    self.assertEqual(verify.receive(stream, 4), b"held")
        self.assertEqual([t for t in primary.hits if t != "probe.test:80"], ["first.test:443"])
        self.assertEqual([t for t in auxiliary.hits if t[0] != "probe.test"], [("second.test", 443)])

    @unittest.skipUnless(h2, "requires Python h2")
    def test_distinct_pairs_keep_concurrent_streams_and_udp_opt_in(self):
        first = self.mock(MultiplexPeer, self.pair, "h2")
        other = issue(self.root / "other")
        primary = self.ctx.enter_context(server(StandbyPeer))
        second = self.mock(PairedSocks, other, "fastway-socks/5")
        a = self.install("Home", first.port, self.pair, "h2")
        b = self.install("Work", primary.port, other, "socks5", second.port)
        config = {
            "proxies": [a, b, dict(b, name="Media", udp=True)],
            "proxy-groups": [group("Personal", ["Home", "Work", "Media"])],
            "rules": ["DOMAIN,work.test,Work", "DOMAIN,media.test,Media", "MATCH,Home"],
        }
        engine = Engine(self.root, config, {})
        engine.start(self.ctx)
        self.assertEqual(engine.api("/private/transports")[0], 404)
        nodes = engine.status()["groups"][0]["nodes"]
        self.assertEqual([n["network"] for n in nodes], ["h2", "socks5", "socks5"])
        self.assertEqual([n.get("udp", False) for n in nodes], [False, False, True])
        with verify.socks(engine.proxy, "home.test", 443) as home, \
                verify.socks(engine.proxy, "work.test", 80) as work:
            control, relay = associate(engine.proxy)
            with control, udp() as client:
                client.sendto(frame(("work.test", 443), b"blocked"), relay)
                request = frame(("media.test", 443), b"media")
                client.sendto(request, relay)
                self.assertEqual(client.recvfrom(4096), (request, relay))
            home.sendall(b"home")
            work.sendall(b"work")
            self.assertEqual(verify.receive(work, 4), b"work")
            self.assertEqual(verify.receive(home, 4), b"home")
        self.assertEqual(first.hits, ["home.test:443"])
        self.assertEqual(second.hits, [("work.test", 80), ("192.0.2.1", 65535)])
        self.assertEqual(second.targets, [b"media.test:443"])
        self.assertEqual(second.protocols, ["fastway-socks/5"] * 2)
        self.assertFalse(primary.hits)

    def test_authenticated_denial_is_terminal_in_automatic_and_ordered_groups(self):
        primary = self.ctx.enter_context(server(StandbyPeer))
        peer = self.mock(PairedSocks, self.pair, "fastway-socks/5")
        path = self.install("Private", primary.port, self.pair, "socks5", peer.port)
        backup = self.ctx.enter_context(server(Backup))
        for kind in ("url-test", "fallback"):
            with self.subTest(kind=kind), contextlib.ExitStack() as ctx:
                config = {
                    "proxies": [path, node("Backup", backup)],
                    "proxy-groups": [group("G", ["Private", "Backup"], kind=kind)],
                }
                engine = Engine(self.root, config, {})
                engine.start(ctx)
                stream, response = verify.connect(engine.proxy, "denied.test:443")
                stream.close()
                self.assertIn("502", response)
                self.assertNotIn(b"denied.test:443", backup.hits)
        self.assertEqual(peer.hits.count(("denied.test", 443)), 2)
        self.assertFalse(primary.hits)

    def test_certificate_error_cannot_disclose_to_ordered_fallback(self):
        wrong = issue(self.root / "wrong", "192.0.2.1")
        primary = self.ctx.enter_context(server(StandbyPeer))
        peer = self.mock(PairedSocks, wrong, "fastway-socks/5")
        path = self.install("Private", primary.port, wrong, "socks5", peer.port)
        backup = self.ctx.enter_context(server(Backup))
        config = {
            "proxies": [path, node("Backup", backup)],
            "proxy-groups": [group("G", ["Private", "Backup"], kind="fallback")],
        }
        engine = Engine(self.root, config, {})
        engine.start(self.ctx)
        stream, response = verify.connect(engine.proxy, "denied.test:443")
        stream.close()
        self.assertIn("502", response)
        self.assertNotIn(b"denied.test:443", backup.hits)
        self.assertFalse(peer.hits or primary.hits)

    def test_quic_paths_use_auxiliary_listener_and_primary_identity(self):
        primary = self.ctx.enter_context(server(StandbyPeer))
        listener = self.gateway("--multi")
        path = self.install("Private", primary.port, self.pair, "h3", listener)
        for network in ("h3", "tuic", "tuic4", "hysteria"):
            with self.subTest(network=network), contextlib.ExitStack() as ctx:
                config = {"proxies": [dict(path, network=network)],
                          "proxy-groups": [group("G", ["Private"])]}
                engine = Engine(self.root, config, {})
                engine.start(ctx)
                stream, response = verify.connect(engine.proxy, f"{LOCAL}:443")
                stream.close()
                self.assertIn("502", response)
                quality = engine.status()["quality"]
                self.assertEqual(quality["connectFailures"], 1)
                self.assertEqual(quality["quicFailures"], 0)
        self.assertFalse(primary.hits)

    def test_no_identity_from_provider_or_credential_overrides(self):
        path = self.install("Private", 443, self.pair, "tuic", 8443)
        self.assertEqual(Engine(self.root, {"proxies": [path]}, {}).check(), 0)
        provider = {"proxy-providers": {"feed": by_file("feed")}}
        self.assertNotEqual(Engine(self.root, provider, {"feed": [path]}).check(), 0)
        for extra in ({"password": "invalid"}, {"uuid": "invalid"}, {"sni": "invalid.test"},
                      {"skip-cert-verify": True}, {"alpn": ["h3"]}, {"port": 444}):
            with self.subTest(extra=extra):
                config = {"proxies": [{**path, **extra}]}
                self.assertNotEqual(Engine(self.root, config, {}).check(), 0)


if __name__ == "__main__":
    unittest.main()
