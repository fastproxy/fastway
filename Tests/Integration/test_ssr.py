import base64
import contextlib
import itertools
import os
import socket
import tempfile
import unittest

from test_core import Engine, by_file, group, verify


CIPHERS = (
    "none", "table", "rc4", "rc4-md5-6", "rc4-md5", "aes-128-cfb", "aes-192-cfb",
    "aes-256-cfb", "aes-128-ctr", "aes-192-ctr", "aes-256-ctr", "bf-cfb", "camellia-128-cfb",
    "camellia-192-cfb", "camellia-256-cfb", "cast5-cfb", "des-cfb", "idea-cfb", "rc2-cfb",
    "seed-cfb", "salsa20", "chacha20", "chacha20-ietf", "aes-128-gcm", "aes-192-gcm",
    "aes-256-gcm", "chacha20-ietf-poly1305", "xchacha20-ietf-poly1305",
)
PROTOCOLS = (
    "origin", "verify_simple", "auth_simple", "auth_sha1", "auth_sha1_v2", "auth_sha1_v4",
    "auth_aes128_md5", "auth_aes128_sha1", "auth_chain_a", "auth_chain_b", "auth_chain_c",
    "auth_chain_d", "auth_chain_e", "auth_chain_f",
)
OBFS = ("plain", "http_simple", "http_post", "http_mix", "tls1.2_ticket_auth", "tls1.2_ticket_fastauth")


def catalog():
    with contextlib.ExitStack() as ctx:
        root = ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp"))
        rows = [{"name": f"{method}/{protocol}/{obfs}", "type": "ssr", "server": "127.0.0.1",
                 "port": 1, "password": "fixture", "cipher": method, "protocol": protocol, "obfs": obfs}
                for method, protocol, obfs in itertools.product(CIPHERS, PROTOCOLS, OBFS)]
        config = {"proxies": rows, "proxy-groups": [group("G", [row["name"] for row in rows])],
                  "rules": ["MATCH,G"]}
        engine = Engine(root, config, {})
        engine.start(ctx)
        return engine.status()["groups"][0]["nodes"]


class SsrCompatibility(unittest.TestCase):
    def test_plain_upload_flush_and_half_close(self):
        with contextlib.ExitStack() as ctx:
            root = ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp"))
            listener = ctx.enter_context(socket.socket())
            listener.bind(("127.0.0.1", 0))
            listener.listen()
            listener.settimeout(5)
            node = {"name": "plain", "type": "ssr", "server": "127.0.0.1",
                    "port": listener.getsockname()[1], "cipher": "none", "password": "fixture"}
            profile = {"proxies": [node], "proxy-groups": [group("G", ["plain"])], "rules": ["MATCH,G"]}
            engine = Engine(root, profile, {})
            engine.start(ctx)
            client = ctx.enter_context(verify.socks(engine.proxy, "127.0.0.1", 443))
            server = ctx.enter_context(listener.accept()[0])
            server.settimeout(5)
            self.assertEqual(verify.receive(server, 7), b"\x01\x7f\x00\x00\x01\x01\xbb")
            client.sendall(b"x")
            self.assertEqual(verify.receive(server, 1), b"x")
            server.sendall(b"ok")
            self.assertEqual(verify.receive(client, 2), b"ok")
            payload = os.urandom(128 * 1024 + 17)
            for offset in range(0, len(payload), 16384):
                client.sendall(payload[offset:offset + 16384])
            client.shutdown(socket.SHUT_WR)
            self.assertEqual(verify.receive(server, len(payload)), payload)
            self.assertEqual(server.recv(1), b"")
            server.sendall(b"received")
            server.shutdown(socket.SHUT_WR)
            self.assertEqual(verify.receive(client, 8), b"received")
            self.assertEqual(client.recv(1), b"")

    def test_matrix(self):
        nodes = catalog()
        self.assertEqual(len(set(n["name"] for n in nodes)), 28 * 14 * 6)
        unavailable = [n["name"] for n in nodes if n["kind"] != "ssr" or not n["available"]]
        self.assertEqual(unavailable[:5], [], f"unavailable SSR combinations: {len(unavailable)}")

    def test_legacy_subscription_parameters_and_defaults(self):
        def encode(value):
            return base64.urlsafe_b64encode(value.encode()).decode().rstrip("=")

        with contextlib.ExitStack() as ctx:
            root = ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp"))
            config = {"proxy-providers": {"feed": by_file("feed")}}
            engine = Engine(root, config, {})
            target = f"127.0.0.1:1:auth_chain_f:none:tls1.2_ticket_auth:{encode('synthetic')}"
            options = f"remarks={encode('Chain')}&protoparam={encode('42:key#7200')}&obfsparam={encode('cdn.test')}"
            uri = "ssr://" + encode(f"{target}/?{options}")
            (engine.folder / "feed.json").write_text(uri + "\n")
            engine.start(ctx)
            status = engine.status()
            nodes = status["groups"][0]["nodes"]
            self.assertEqual([(n["name"], n["kind"]) for n in nodes if n["available"]], [("Chain", "ssr")])
            self.assertNotIn("42:key", str(status))
            self.assertNotIn("synthetic", str(status))

    def test_simple_wire_format_is_pinned_before_dial(self):
        import zlib

        def record(payload, legacy):
            body = (7 + len(payload)).to_bytes(2, "big") + b"\x01" + payload
            crc = zlib.crc32(body) ^ (0 if legacy else 0xffffffff)
            return body + crc.to_bytes(4, "little")

        def read(server, legacy):
            header = verify.receive(server, 2)
            size = int.from_bytes(header, "big")
            self.assertTrue(7 < size < 8192)
            message = header + verify.receive(server, size - 2)
            crc = zlib.crc32(message[:-4]) ^ (0 if legacy else 0xffffffff)
            self.assertEqual(message[-4:], crc.to_bytes(4, "little"))
            self.assertIn(message[2], range(1, 17))
            return message[2 + message[2]:-4]

        for protocol, legacy in itertools.product(("verify_simple", "auth_simple"), (False, True)):
            with self.subTest(protocol=protocol, legacy=legacy), contextlib.ExitStack() as ctx:
                root = ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp"))
                listener = ctx.enter_context(socket.socket())
                listener.bind(("127.0.0.1", 0))
                listener.listen()
                listener.settimeout(5)
                node = {"name": "legacy", "type": "ssr", "server": "127.0.0.1",
                        "port": listener.getsockname()[1], "cipher": "none",
                        "password": "fixture", "protocol": protocol}
                if legacy:
                    node["protocol-param"] = "fastway-legacy"
                cfg = {"proxies": [node], "proxy-groups": [group("G", ["legacy"])], "rules": ["MATCH,G"]}
                engine = Engine(root, cfg, {})
                engine.start(ctx)
                app = ctx.enter_context(verify.socks(engine.proxy, "127.0.0.1", 443))
                app.settimeout(5)
                server = ctx.enter_context(listener.accept()[0])
                server.settimeout(5)
                dest = read(server, legacy)
                self.assertEqual(dest[12 if protocol == "auth_simple" else 0:], b"\x01\x7f\x00\x00\x01\x01\xbb")
                app.sendall(b"from client")
                request = bytearray()
                while len(request) < len(b"from client"):
                    chunk = read(server, legacy)
                    self.assertTrue(chunk)
                    request.extend(chunk)
                self.assertEqual(request, b"from client")
                intro = os.urandom(12) if legacy and protocol == "auth_simple" else b""
                server.sendall(record(intro + b"first", legacy) + record(b"second", legacy))
                self.assertEqual(verify.receive(app, 11), b"firstsecond")
                server.sendall(record(b"wrong format", not legacy))
                try:
                    self.assertEqual(app.recv(16), b"")
                except ConnectionResetError:
                    pass
                listener.settimeout(0.05)
                with self.assertRaises(socket.timeout):
                    listener.accept()
