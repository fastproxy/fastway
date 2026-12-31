import contextlib
import http.server
import json
import os
from pathlib import Path
import secrets
import shutil
import socket
import ssl
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import xml.etree.ElementTree as ET

from test_core import Engine, Node, group, node, server, verify
from test_private_proxy import issue, OPENSSL
from test_udp import associate, frame, udp

OPENCONNECT = os.environ.get("FASTWAY_OPENCONNECT_EXECUTABLE") or shutil.which("openconnect")
LOCAL_TOOL = Path.home() / "Library/Application Support/Fastway/Tools/openconnect"
LOOPBACK = "lo0" if sys.platform == "darwin" else "lo"
requires_openconnect = unittest.skipUnless(
    OPENCONNECT or (sys.platform == "darwin" and LOCAL_TOOL.is_file() and os.access(LOCAL_TOOL, os.X_OK)),
    "OpenConnect not installed",
)
CLIENT = socket.inet_aton("10.55.0.2")
TARGET = socket.inet_aton("10.55.0.8")
DNS = socket.inet_aton("10.55.0.53")


def checksum(data):
    if len(data) % 2:
        data += b"\0"
    total = sum(n for (n,) in struct.iter_unpack("!H", data))
    while total > 65535:
        total = (total >> 16) + (total & 65535)
    return 65535 - total


def reply(packet, hits):
    src, dst = packet[12:16], packet[16:20]
    transport = packet[4 * (packet[0] & 15):]
    sport, dport = struct.unpack("!HH", transport[:4])
    if src != CLIENT:
        return
    if packet[9] == 17 and dst == DNS and dport == 53:
        query = transport[8:]
        question = b"\x04wiki\x04corp\x04test\0\0\x01\0\x01"
        if not query[12:].startswith(question):
            return
        hits.append("DNS")
        answer = (query[:2] + struct.pack("!5H", 0x8180, 1, 1, 0, 0) + question
                  + struct.pack("!HHHIH", 0xc00c, 1, 1, 30, 4) + TARGET)
        out = struct.pack("!4H", 53, sport, len(answer) + 8, 0) + answer
    elif packet[9] == 17 and dst == TARGET and dport == 8443:
        hits.append(transport[8:])
        out = struct.pack("!4H", dport, sport, len(transport), 0) + transport[8:]
    elif packet[9] == 6 and dst == TARGET and dport == 443:
        seq, ack = struct.unpack("!II", transport[4:12])
        data = transport[4 * (transport[12] >> 4):]
        if transport[13] & 2:
            ack, flags, advance = 12345, 0x12, 1
        elif data:
            hits.append(data)
            flags, advance = 0x18, len(data)
        else:
            return
        out = struct.pack("!HHIIBBHHH", dport, sport, ack, (seq + advance) & 0xffffffff,
                          0x50, flags, 8192, 0, 0) + data
        check = checksum(dst + src + struct.pack("!HH", 6, len(out)) + out)
        out = out[:16] + struct.pack("!H", check) + out[18:]
    else:
        return
    head = struct.pack("!BBHHHBBH", 0x45, 0, 20 + len(out), 0, 0, 64, packet[9], 0) + dst + src
    return head[:10] + struct.pack("!H", checksum(head)) + head[12:] + out


class Gateway(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def handle(self):
        self.connection.settimeout(10)
        try:
            with self.server.tls.wrap_socket(self.connection, server_side=True) as stream:
                with stream.makefile("rb") as reader, stream.makefile("wb", buffering=0) as writer:
                    self.connection, self.rfile, self.wfile = stream, reader, writer
                    super().handle()
        except (OSError, EOFError):
            pass
        finally:
            if getattr(self, "watch_close", False):
                self.server.finish.set()

    def log_message(self, *args):
        pass

    def do_POST(self):
        xml = ET.fromstring(self.rfile.read(int(self.headers["Content-Length"])))
        if self.server.pause_login:
            self.close_connection = self.watch_close = True
            self.server.started.set()
            self.rfile.read(1)
            return
        if xml.get("type") == "init" and self.server.password is not None:
            body = (b'<config-auth client="vpn" type="auth-request"><auth id="main"><form>'
                    b'<input type="text" name="username" label="Username:"/>'
                    b'<input type="password" name="password" label="Password:"/>'
                    b'</form></auth></config-auth>')
        elif self.server.password is None or (xml.findtext("auth/username") == "tester" and
                                              xml.findtext("auth/password") == self.server.password):
            self.server.hits.append("certificate" if self.server.password is None else "account")
            body = (b'<config-auth client="vpn" type="complete"><session-token>' + self.server.token
                    + b'</session-token><auth id="success"/></config-auth>')
        else:
            self.send_error(403)
            return
        self.send_response(200)
        if self.server.close_after_auth:
            self.send_header("Connection", "close")
            self.close_connection = True
        self.send_header("Content-Type", "text/xml")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_CONNECT(self):
        self.close_connection = True
        if self.server.token.decode() not in self.headers.get("Cookie", ""):
            self.send_error(403)
            return
        self.server.hits.append("CSTP")
        self.server.base_mtu = self.headers.get("X-CSTP-Base-MTU")
        self.server.offered_dtls = any(name.lower().startswith("x-dtls") for name in self.headers)
        dns = b"X-CSTP-DNS: 10.55.0.53\r\n" if self.server.dns else b""
        rekey = b""
        if self.server.rekeyed:
            if self.server.hits.count("CSTP") == 1:
                rekey = b"X-CSTP-Rekey-Time: 2\r\nX-CSTP-Rekey-Method: new-tunnel\r\n"
            else:
                rekey = b"X-CSTP-Rekey-Time: 0\r\n"
        self.wfile.write(b"HTTP/1.1 200 CONNECTED\r\nX-CSTP-Version: 1\r\n"
                         b"X-CSTP-Address: 10.55.0.2\r\nX-CSTP-Netmask: 255.255.255.0\r\n"
                         b"X-CSTP-MTU: 1400\r\n" + dns + rekey + b"\r\n")
        if self.server.rekeyed and self.server.hits.count("CSTP") == 2:
            self.server.rekeyed.set()
        self.server.tunnel = self.connection
        self.watch_close = True
        self.server.started.set()
        while True:
            header = self.rfile.read(8)
            if len(header) != 8 or header[:4] != b"STF\x01" or header[6] != 0:
                return
            packet = self.rfile.read(int.from_bytes(header[4:6], "big"))
            response = reply(packet, self.server.hits)
            if response:
                self.wfile.write(b"STF\x01" + struct.pack("!HH", len(response), 0) + response)


class CompanyVPN(unittest.TestCase):
    def setUp(self):
        self.ctx = contextlib.ExitStack()
        self.addCleanup(self.ctx.close)
        self.root = Path(self.ctx.enter_context(tempfile.TemporaryDirectory(dir="/tmp")))
        self.node = self.ctx.enter_context(server(Node, "ordinary"))
        profile = {"proxies": [node("A", self.node)], "proxy-groups": [group("G", ["A"])],
                   "rules": ["DOMAIN,denied.corp.test,REJECT", "MATCH,G"]}
        self.engine = Engine(self.root, profile, {})

    def start(self, executable=OPENCONNECT, *, tun=None):
        routes = ["corp.test", "10.55.0.0/24", "127.0.0.1/32"]
        environment = {"FASTWAY_COMPANY_ROUTES": json.dumps(routes)}
        if tun:
            environment.update(FASTWAY_TUN_EGRESS=tun, FASTWAY_TUN_DNS="127.0.0.1")
        if executable:
            environment["FASTWAY_OPENCONNECT_EXECUTABLE"] = executable
        self.proc = self.engine.start(self.ctx, environment=environment)
        self.revision = 0
        self.wait_for("disconnected")

    def egress(self, interface, dns="127.0.0.1"):
        network = {"interface": interface, "servers": [dns]} if interface else None
        return verify.local_http(self.engine.control, "/egress", "PUT" if network else "DELETE",
                                 token=self.engine.token, body=network)[0]

    def wait_for(self, expected):
        end = time.monotonic() + 8
        while time.monotonic() < end:
            status = self.engine.status()
            if status["companyVPNRevision"] == self.revision and status["companyVPN"] == expected:
                return
            time.sleep(0.03)
        self.fail(f"expected {expected}, got {status['companyVPN']} at revision {status['companyVPNRevision']}")

    def command(self, command, **fields):
        self.proc.stdin.write(json.dumps(dict(fields, command=command)).encode() + b"\n")
        self.proc.stdin.flush()
        self.revision += 1

    def blocked(self, name):
        conn, response = verify.connect(self.engine.proxy, name + ":443")
        with conn:
            self.assertNotIn("200 OK", response)

    def test_saved_routes_are_guarded_while_offline(self):
        self.start(str(self.root / "missing"))
        self.command("connect")
        self.wait_for("invalid")
        self.blocked("wiki.corp.test")
        self.blocked("10.55.0.8")
        ca = self.root / "ca.pem"
        client = self.root / "client.p12"
        ca.touch()
        client.touch()
        self.command("connect", gateway="https://127.0.0.1", username="", group="",
                     ca=str(ca), certificate=str(client), keyPassword="", password="")
        self.wait_for("missing")
        self.blocked("wiki.corp.test")
        self.assertEqual(self.engine.identify(), "ordinary")

    def gateway(self):
        pair = issue(self.root / "credentials")
        password = secrets.token_hex(10)
        certificate = self.root / "client identity.p12"
        subprocess.run([OPENSSL, "pkcs12", "-export", "-inkey", pair / "client/client.key",
                        "-in", pair / "client/client.crt", "-out", certificate, "-passout", "stdin"],
                       input=password.encode() + b"\n", capture_output=True, check=True, timeout=10)
        peer = self.ctx.enter_context(server(Gateway))
        peer.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        peer.tls.load_cert_chain(pair / "server/server.crt", pair / "server/server.key")
        peer.tls.verify_mode = ssl.CERT_REQUIRED
        peer.tls.load_verify_locations(pair / "server/client-ca.crt")
        peer.dns = True
        peer.pause_login = False
        peer.close_after_auth = False
        peer.rekeyed = None
        peer.password = secrets.token_hex(12)
        peer.token = secrets.token_hex(32).encode()
        login = dict(gateway=f"https://127.0.0.1:{peer.port}", username="tester", group="",
                     ca=str(pair / "client/server-ca.crt"), certificate=str(certificate),
                     keyPassword=password, password=peer.password)
        return peer, login

    @requires_openconnect
    def test_cold_tun_login_protects_the_gateway_and_preserves_other_routes(self):
        self.start(tun=LOOPBACK)
        peer, login = self.gateway()
        peer.close_after_auth = True
        self.blocked("wiki.corp.test")
        self.blocked("127.0.0.1")
        self.command("connect", **login)
        self.wait_for("connected")
        self.assertEqual(peer.base_mtu, "1406")
        self.assertFalse(peer.offered_dtls)
        self.blocked("denied.corp.test")
        with verify.socks(self.engine.proxy, "wiki.corp.test", 443) as conn:
            conn.sendall(b"internal")
            self.assertEqual(verify.receive(conn, 8), b"internal")
            self.assertEqual(self.engine.identify(), "ordinary")
            self.assertEqual(peer.hits, ["account", "CSTP", "DNS", b"internal"])
            self.assertEqual(self.engine.api("/proxies/G", "PUT", {"name": "A"})[0], 204)
            control, address = associate(self.engine.proxy)
            with control, udp() as client:
                packet = frame(("10.55.0.8", 8443), b"tunneled udp")
                client.sendto(packet, address)
                self.assertEqual(client.recv(256), packet)
                self.assertEqual(peer.hits[-1], b"tunneled udp")
            self.assertNotEqual(self.egress(None), 204)
            self.wait_for("connected")
            self.command("disconnect")
            self.wait_for("disconnected")
            self.assertEqual(conn.recv(1), b"")
        self.assertTrue(peer.finish.wait(3))
        self.blocked("wiki.corp.test")
        self.assertEqual(self.engine.identify(), "ordinary")
        self.assertEqual(self.egress(None), 204)

    @requires_openconnect
    def test_tun_gateway_can_renew_its_tunnel_without_replaying_the_login(self):
        self.start(tun=LOOPBACK)
        peer, login = self.gateway()
        peer.rekeyed = threading.Event()
        self.command("connect", **login)
        self.wait_for("connected")
        with verify.socks(self.engine.proxy, "10.55.0.8", 443) as conn:
            conn.sendall(b"one")
            self.assertEqual(verify.receive(conn, 3), b"one")
            self.assertTrue(peer.rekeyed.wait(6))
            self.wait_for("connected")
            conn.sendall(b"two")
            self.assertEqual(verify.receive(conn, 3), b"two")
            self.assertEqual(self.engine.identify(), "ordinary")
        self.assertEqual(peer.hits, ["account", "CSTP", b"one", "CSTP", b"two"])
        peer.shutdown()
        peer.server_close()
        peer.tunnel.shutdown(socket.SHUT_RDWR)
        self.wait_for("failed")
        self.blocked("10.55.0.8")
        self.assertEqual(self.engine.identify(), "ordinary")

    @requires_openconnect
    def test_tun_requires_bound_egress_and_invalidates_vpn_on_network_change(self):
        self.start()
        peer, login = self.gateway()
        self.assertEqual(self.egress("missing-iface"), 204)
        self.command("connect", **login)
        self.wait_for("failed")
        self.assertEqual(peer.hits, [])
        self.blocked("wiki.corp.test")
        self.assertEqual(self.egress(LOOPBACK), 204)
        self.command("connect", **login)
        self.wait_for("connected")
        with verify.socks(self.engine.proxy, "10.55.0.8", 443) as conn:
            self.assertEqual(self.egress(LOOPBACK, "127.0.0.2"), 204)
            self.wait_for("networkChanged")
            self.assertEqual(conn.recv(1), b"")
        self.assertTrue(peer.finish.wait(3))
        self.blocked("10.55.0.8")
        self.assertEqual(peer.hits, ["account", "CSTP"])
        self.assertEqual(self.engine.identify(), "ordinary")
        self.command("connect", **login)
        self.wait_for("connected")
        self.assertEqual(peer.hits, ["account", "CSTP"] * 2)

    @requires_openconnect
    def test_tun_network_change_aborts_pending_login_without_replay(self):
        self.start(tun=LOOPBACK)
        peer, login = self.gateway()
        peer.pause_login = True
        self.command("connect", **login)
        self.assertTrue(peer.started.wait(5))
        self.assertEqual(self.egress(LOOPBACK, "127.0.0.2"), 204)
        self.wait_for("networkChanged")
        self.assertTrue(peer.finish.wait(3))
        self.assertEqual(peer.hits, [])
        self.blocked("10.55.0.8")
        self.assertEqual(self.engine.identify(), "ordinary")

    @requires_openconnect
    def test_certificate_only_login_uses_the_selected_pem(self):
        self.start()
        peer, login = self.gateway()
        peer.password = None
        ca = self.root / "测试 CA.pem"
        shutil.copyfile(login["ca"], ca)
        login.update(username="", password="", ca=str(ca))
        self.command("connect", **login)
        self.wait_for("connected")
        with verify.socks(self.engine.proxy, "Wiki.Corp.Test.", 443) as conn:
            conn.sendall(b"test")
            self.assertEqual(verify.receive(conn, 4), b"test")
        self.assertEqual(peer.hits, ["certificate", "CSTP", "DNS", b"test"])
        self.command("disconnect")
        self.wait_for("disconnected")

    @requires_openconnect
    def test_encrypted_p12_and_simultaneous_proxy(self):
        self.start()
        peer, login = self.gateway()
        self.command("connect", **login)
        self.wait_for("connected")
        self.assertEqual(peer.hits, ["account", "CSTP"])
        self.assertEqual(self.egress(LOOPBACK), 400)
        self.wait_for("connected")
        self.blocked("denied.corp.test")
        with verify.socks(self.engine.proxy, "wiki.corp.test", 443) as conn:
            self.assertEqual(self.engine.identify(), "ordinary")
            conn.sendall(b"test")
            self.assertEqual(verify.receive(conn, 4), b"test")
            self.assertEqual(peer.hits, ["account", "CSTP", "DNS", b"test"])
            control, address = associate(self.engine.proxy)
            with control, udp() as client:
                packet = frame(("10.55.0.8", 8443), b"datagram")
                client.sendto(packet, address)
                self.assertEqual(client.recv(256), packet)
                self.assertEqual(peer.hits[-1], b"datagram")
            self.command("disconnect")
            self.wait_for("disconnected")
            self.assertEqual(conn.recv(1), b"")
        self.blocked("wiki.corp.test")
        self.assertEqual(self.engine.identify(), "ordinary")

    @requires_openconnect
    def test_cancel_login_and_stop_connected_core_close_the_gateway(self):
        self.start()
        peer, login = self.gateway()
        peer.pause_login = True
        self.command("connect", **login)
        self.wait_for("connecting")
        self.assertTrue(peer.started.wait(4))
        self.blocked("wiki.corp.test")
        self.assertEqual(self.engine.identify(), "ordinary")
        self.command("disconnect")
        self.wait_for("disconnected")
        self.assertTrue(peer.finish.wait(3))
        self.assertEqual(peer.hits, [])
        peer.finish.clear()
        peer.pause_login = False
        self.command("connect", **login)
        self.wait_for("connected")
        self.proc.stdin.close()
        self.assertEqual(self.proc.wait(timeout=5), 0)
        self.assertTrue(peer.finish.wait(3))

    @requires_openconnect
    def test_certificate_errors_and_gateway_loss_do_not_fall_back(self):
        self.start()
        peer, login = self.gateway()
        for wrong in [dict(keyPassword=secrets.token_hex(8)),
                      dict(ca=str(self.root / "credentials/pair/server/client-ca.crt"))]:
            self.command("connect", **(login | wrong))
            self.wait_for("failed")
            self.blocked("wiki.corp.test")
            self.assertEqual(peer.hits, [])
        self.command("connect", **login)
        self.wait_for("connected")
        self.assertTrue(peer.started.wait(2))
        peer.shutdown()
        peer.server_close()
        peer.tunnel.shutdown(socket.SHUT_RDWR)
        self.wait_for("failed")
        self.blocked("wiki.corp.test")
        self.blocked("10.55.0.8")
        self.assertEqual(self.engine.identify(), "ordinary")

    @requires_openconnect
    def test_missing_vpn_dns_is_visible_and_only_ip_targets_work(self):
        self.start()
        peer, login = self.gateway()
        peer.dns = False
        self.command("connect", **login)
        self.wait_for("connectedNoDNS")
        self.blocked("wiki.corp.test")
        with verify.socks(self.engine.proxy, "10.55.0.8", 443) as conn:
            conn.sendall(b"test")
            self.assertEqual(verify.receive(conn, 4), b"test")
        self.assertEqual(peer.hits, ["account", "CSTP", b"test"])
        self.command("disconnect")
        self.wait_for("disconnected")
