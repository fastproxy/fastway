"""End-to-end tests with independent HTTP/2 peers. No remote destinations."""
import concurrent.futures
import hashlib
import json
import shutil
import socket
import socketserver
import ssl
import threading
import time
import unittest

try:
    import h2.config
    import h2.connection
    import h2.events
    from hyperframe.frame import GoAwayFrame
    import h2.exceptions
except ImportError:
    h2 = None

from test_core import Engine, group, node, server, verify
from test_private_proxy import GatewayTestCase, LOCAL, Peer, context, issue


class StandbyPeer(socketserver.BaseRequestHandler):
    def handle(self):
        self.server.hits.append(True)


class MultiplexPeer(socketserver.BaseRequestHandler):
    def handle(self):
        self.request.settimeout(8)
        try:
            with self.server.tls.wrap_socket(self.request, server_side=True) as sock:
                self.server.protocols.append(sock.selected_alpn_protocol())
                if sock.selected_alpn_protocol() != "h2":
                    return
                self.serve(sock)
        except (OSError, h2.exceptions.StreamClosedError):
            pass

    def serve(self, sock):
        config = h2.config.H2Configuration(client_side=False, header_encoding="ascii",
                                           validate_inbound_headers=False)
        conn = h2.connection.H2Connection(config=config)
        conn.initiate_connection()
        sock.sendall(conn.data_to_send())
        targets = {}
        while data := sock.recv(32768):
            for event in conn.receive_data(data):
                if isinstance(event, h2.events.RequestReceived):
                    fields = dict(event.headers)
                    authority = fields[":authority"]
                    pseudo = {k for k in fields if k.startswith(":")}
                    assert fields[":method"] == "CONNECT" and pseudo == {":authority", ":method"}
                    targets[event.stream_id] = authority
                    self.server.hits.append(authority)
                    status = self.server.responses.get(authority, "200")
                    conn.send_headers(event.stream_id, [(":status", status)], end_stream=status != "200")
                    if authority == "drain.example.com:443":
                        frame = GoAwayFrame(0, last_stream_id=event.stream_id, error_code=0)
                        sock.sendall(conn.data_to_send() + frame.serialize())
                        conn.send_data(event.stream_id, b"drain")
                elif isinstance(event, h2.events.DataReceived):
                    conn.acknowledge_received_data(event.flow_controlled_length, event.stream_id)
                    if targets[event.stream_id] == "reset.example.com:443":
                        conn.reset_stream(event.stream_id)
                    elif event.data:
                        conn.send_data(event.stream_id, event.data)
                elif isinstance(event, h2.events.StreamEnded):
                    conn.end_stream(event.stream_id)
                elif isinstance(event, h2.events.ConnectionTerminated):
                    return
            sock.sendall(conn.data_to_send())


@unittest.skipUnless(ssl.HAS_TLSv1_3 and h2, "requires TLS 1.3 and Python h2")
class PrivateH2(GatewayTestCase):
    def setUp(self):
        super().setUp()
        self.backup = self.ctx.enter_context(server(StandbyPeer))

    def start(self, port):
        shutil.copytree(self.pair / "client", self.root / f".fastway/identities/{LOCAL}-{port}")
        cache = self.root / ".fastway" / ("b" * 64 + ".yaml")
        until = int(time.time()) + 120
        body = json.dumps({"proxies": [node("standby", self.backup)]})
        cache.write_text('# Fastway-Usage: {"Upload":0,"Download":0,"Total":100,"Expire":%d}\n%s' % (until, body))
        cache.chmod(0o600)
        profile = {
            "proxies": [{"name": "Private", "type": "fastway-mtls",
                         "server": LOCAL, "port": port, "network": "h2"}],
            "proxy-groups": [group("AUTO", ["Private"])], "rules": ["MATCH,AUTO"],
            "x-fastway-standby": {"cache": cache.stem, "until": until, "indices": [0],
                                  "sha256": hashlib.sha256(cache.read_bytes()).hexdigest()},
        }
        self.engine = Engine(self.root, profile, {})
        self.engine.start(self.ctx)
        self.assertEqual(self.engine.status()["standby"]["state"], "ready")

    def peer(self, *, h1=False, wrong_cert=False):
        mock = self.ctx.enter_context(server(Peer if h1 else MultiplexPeer))
        mock.protocols, mock.responses, mock.greeting = [], {}, b""
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.minimum_version = ssl.TLSVersion.TLSv1_3
        tls.verify_mode = ssl.CERT_REQUIRED
        tls.load_verify_locations(self.pair / "server/client-ca.crt")
        pair = issue(self.root / "untrusted") if wrong_cert else self.pair
        tls.load_cert_chain(pair / "server/server.crt", pair / "server/server.key")
        tls.set_alpn_protocols(["http/1.1" if h1 else "h2"])
        mock.tls = tls
        self.start(mock.port)
        return mock

    def open(self, authority):
        sock, response = verify.connect(self.engine.proxy, authority)
        self.ctx.callback(sock.close)
        self.assertIn("200 OK", response)
        return sock

    def refused(self, authority):
        sock, response = verify.connect(self.engine.proxy, authority)
        sock.close()
        self.assertIn("502", response)
        self.assertFalse(self.backup.hits)
        self.assertEqual(self.engine.status()["standby"]["activeCount"], 0)

    def test_multiple_destinations_share_authenticated_sessions_with_independent_eof(self):
        peer = self.peer()
        sockets = [self.open(f"web{i}.example.com:443") for i in range(6)]
        socks = self.ctx.enter_context(verify.socks(self.engine.proxy, "plain.example.com", 80))
        for i, sock in enumerate(sockets):
            sock.sendall(bytes([i]) * 128)
        for i in reversed(range(len(sockets))):
            self.assertEqual(verify.receive(sockets[i], 128), bytes([i]) * 128)
        self.assertLessEqual(len(peer.protocols), 2)
        self.assertEqual(set(peer.protocols), {"h2"})
        flows = json.loads(self.engine.api("/connections")[1])["connections"]
        self.assertEqual(len(flows), 7)
        self.assertTrue(all(flow["metadata"]["multiplexed"] for flow in flows))
        self.assertCountEqual(peer.hits, [f"web{i}.example.com:443" for i in range(6)]
                              + ["plain.example.com:80"])
        sockets[0].shutdown(socket.SHUT_WR)
        self.assertEqual(sockets[0].recv(1), b"")
        for i in range(32):
            payload = bytes([i]) * 16384
            socks.sendall(payload)
            self.assertEqual(verify.receive(socks, len(payload)), payload)

    def test_cold_burst_grows_to_two_bounded_sessions_and_keeps_each_tunnel(self):
        peer = self.peer()
        targets = [f"tab{i}.example.com:443" for i in range(128)]
        with concurrent.futures.ThreadPoolExecutor(max_workers=24) as workers:
            pairs = list(workers.map(lambda t: verify.connect(self.engine.proxy, t), targets))
        for sock, response in pairs:
            self.ctx.callback(sock.close)
            self.assertIn("200 OK", response)
        self.assertEqual(peer.protocols, ["h2", "h2"])
        self.assertCountEqual(peer.hits, targets)
        for i, (sock, _) in enumerate(pairs):
            sock.sendall(bytes([i]))
        for i, (sock, _) in enumerate(pairs):
            self.assertEqual(verify.receive(sock, 1), bytes([i]))
        self.assertFalse(self.backup.hits)

    def test_older_gateway_handles_parallel_authenticated_requests(self):
        peer = self.peer(h1=True)
        def request(i):
            sock, response = verify.connect(self.engine.proxy, f"old{i}.example.com:443")
            with sock:
                self.assertIn("200 OK", response)
                sock.sendall(b"test")
                self.assertEqual(verify.receive(sock, 4), b"test")
        with concurrent.futures.ThreadPoolExecutor(max_workers=6) as workers:
            list(workers.map(request, range(12)))
        self.assertEqual(len(peer.hits), 12)
        self.assertFalse(self.backup.hits)

    def test_bulk_stream_and_small_requests_share_the_same_connection(self):
        peer = self.peer()
        bulk = self.open("video.example.com:443")
        active, completed = threading.Event(), threading.Event()

        def transfer():
            count = 0
            while count < 256 or not completed.is_set():
                if count == 2048:
                    self.fail("small requests made no progress")
                chunk = bytes([count % 256]) * 16384
                bulk.sendall(chunk)
                self.assertEqual(verify.receive(bulk, len(chunk)), chunk)
                count += 1
                if count == 4:
                    active.set()
            return count

        with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
            download = pool.submit(transfer)
            try:
                self.assertTrue(active.wait(5))
                for i in range(12):
                    with self.open(f"page{i}.example.com:443") as sock:
                        sock.sendall(b"page")
                        self.assertEqual(verify.receive(sock, 4), b"page")
            finally:
                completed.set()
            self.assertGreaterEqual(download.result(timeout=10), 256)
        self.assertEqual(peer.protocols, ["h2"])
        self.assertEqual(len(peer.hits), 13)
        self.assertFalse(self.backup.hits)

    def test_authenticated_rejections_never_reach_standby(self):
        peer = self.peer()
        for code in ("400", "403", "502"):
            addr = f"denied{code}.example.com:443"
            peer.responses[addr] = code
            self.refused(addr)
        self.assertEqual(peer.hits, list(peer.responses))
        quality = self.engine.status()["quality"]
        self.assertEqual(quality["connectFailures"], 3)
        self.assertEqual(quality["failures"], 3)
        self.assertEqual(quality["backoffWaits"], 0)

    def test_server_certificate_failure_never_reaches_standby(self):
        self.peer(wrong_cert=True)
        self.refused("origin.example.com:443")
        self.assertEqual(self.engine.status()["quality"]["tlsFailures"], 1)

    def test_goaway_retires_a_parent_while_existing_streams_finish(self):
        peer = self.peer()
        old = self.open("drain.example.com:443")
        self.assertEqual(verify.receive(old, 5), b"drain")
        fresh = self.open("next.example.com:443")
        for sock in (old, fresh):
            sock.sendall(b"after")
            self.assertEqual(verify.receive(sock, 5), b"after")
        self.assertEqual(peer.protocols, ["h2", "h2"])
        self.assertEqual(peer.hits, ["drain.example.com:443", "next.example.com:443"])
        self.assertFalse(self.backup.hits)

    def test_reset_does_not_replay_or_end_another_stream(self):
        peer = self.peer()
        alive = self.open("alive.example.com:443")
        failing = self.open("reset.example.com:443")
        failing.sendall(b"once")
        try:
            self.assertEqual(failing.recv(1), b"")
        except ConnectionResetError:
            pass
        alive.sendall(b"more")
        self.assertEqual(verify.receive(alive, 4), b"more")
        self.assertEqual(peer.hits, ["alive.example.com:443", "reset.example.com:443"])
        self.assertFalse(self.backup.hits)

    def test_http1_negotiation_with_an_older_private_gateway(self):
        peer = self.peer(h1=True)
        sock = self.open("legacy.example.com:443")
        flows = json.loads(self.engine.api("/connections")[1])["connections"]
        self.assertFalse(flows[0]["metadata"]["multiplexed"])
        sock.sendall(b"ping")
        self.assertEqual(verify.receive(sock, 4), b"ping")
        self.assertEqual(len(peer.hits), 1)

    def test_gateway_applies_destination_policy_to_every_stream(self):
        port = self.start_server()
        tls = context(self.pair, self.pair)
        tls.set_alpn_protocols(["h2", "http/1.1"])
        config = h2.config.H2Configuration(client_side=True, header_encoding="ascii",
                                           validate_outbound_headers=False)
        conn = h2.connection.H2Connection(config=config)
        with verify.dial(port) as raw, tls.wrap_socket(raw, server_hostname=LOCAL) as stream:
            self.assertEqual(stream.selected_alpn_protocol(), "h2")
            conn.initiate_connection()
            for addr in ("192.0.2.1:443", "127.0.0.1:80", "example.test:22"):
                n = conn.get_next_available_stream_id()
                conn.send_headers(n, [(":method", "CONNECT"), (":authority", addr)])
                stream.sendall(conn.data_to_send())
                status = None
                while not status:
                    data = stream.recv(16384)
                    self.assertTrue(data)
                    for event in conn.receive_data(data):
                        if isinstance(event, h2.events.ResponseReceived) and event.stream_id == n:
                            status = dict(event.headers)[":status"]
                self.assertIn(status, ("400", "403"))
        self.start(port)
        self.refused("192.0.2.2:443")


if __name__ == "__main__":
    unittest.main()
