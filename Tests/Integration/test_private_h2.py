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
    import h2.settings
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
        # Match the gateway. A 16 KiB DATA frame can span two TLS records.
        self.request.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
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
        if (limit := getattr(self.server, "stream_limit", None)) is not None:
            conn.update_settings({h2.settings.SettingCodes.MAX_CONCURRENT_STREAMS: limit})
        sock.sendall(conn.data_to_send())
        targets = {}
        while data := sock.recv(32768):
            for event in conn.receive_data(data):
                if isinstance(event, h2.events.RequestReceived):
                    fields = dict(event.headers)
                    authority = fields[":authority"]
                    pseudo = {k for k in fields if k.startswith(":")}
                    assert fields[":method"] == "CONNECT" and pseudo == {":authority", ":method"}
                    if not targets:
                        self.server.windows = (conn.remote_settings.initial_window_size,
                                               conn.outbound_flow_control_window)
                    targets[event.stream_id] = authority
                    self.server.hits.append(authority)
                    if authority == "shrink.example.test:443":
                        conn.update_settings({h2.settings.SettingCodes.MAX_CONCURRENT_STREAMS: 1})
                    elif authority == "pause.example.test:443":
                        conn.update_settings({h2.settings.SettingCodes.MAX_CONCURRENT_STREAMS: 0})
                    status = self.server.responses.get(authority, "200")
                    conn.send_headers(event.stream_id, [(":status", status)], end_stream=status != "200")
                    if authority == "drain.example.com:443":
                        frame = GoAwayFrame(0, last_stream_id=event.stream_id, error_code=0)
                        sock.sendall(conn.data_to_send() + frame.serialize())
                        conn.send_data(event.stream_id, b"drain")
                elif isinstance(event, h2.events.DataReceived):
                    conn.acknowledge_received_data(event.flow_controlled_length, event.stream_id)
                    if targets[event.stream_id] == "pause.example.test:443" and event.data == b"+":
                        conn.update_settings({h2.settings.SettingCodes.MAX_CONCURRENT_STREAMS: 2})
                    if targets[event.stream_id] == "reset.example.com:443":
                        conn.reset_stream(event.stream_id)
                    elif event.data:
                        body = getattr(self.server, "replies", {}).get(targets[event.stream_id], event.data)
                        conn.send_data(event.stream_id, body)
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

    def peer(self, *, h1=False, wrong_cert=False, stream_limit=None):
        mock = self.ctx.enter_context(server(Peer if h1 else MultiplexPeer))
        mock.protocols, mock.responses, mock.greeting = [], {}, b""
        mock.stream_limit = stream_limit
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
        targets = [f"web{i}.example.com:443" for i in range(16)]
        sockets = [self.open(target) for target in targets]
        socks = self.ctx.enter_context(verify.socks(self.engine.proxy, "plain.example.com", 80))
        for i, sock in enumerate(sockets):
            sock.sendall(bytes([i]) * 128)
        for i in reversed(range(len(sockets))):
            self.assertEqual(verify.receive(sockets[i], 128), bytes([i]) * 128)
        self.assertEqual(peer.protocols, ["h2"])
        flows = json.loads(self.engine.api("/connections")[1])["connections"]
        self.assertEqual(len(flows), len(targets) + 1)
        self.assertTrue(all(flow["metadata"]["multiplexed"] for flow in flows))
        self.assertCountEqual(peer.hits, targets + ["plain.example.com:80"])
        sockets[0].shutdown(socket.SHUT_WR)
        self.assertEqual(sockets[0].recv(1), b"")
        for i in range(32):
            payload = bytes([i]) * 16384
            socks.sendall(payload)
            self.assertEqual(verify.receive(socks, len(payload)), payload)

    def test_paired_h2_receivers_advertise_bounded_windows(self):
        expected = (1280 * 1024, 4 * 1024 * 1024)
        with self.subTest(endpoint="client"):
            peer = self.peer()
            self.open("windows.example.test:443")
            self.assertEqual(peer.windows, expected)

        with self.subTest(endpoint="gateway"):
            port = self.start_server()
            tls = context(self.pair, self.pair)
            tls.set_alpn_protocols(["h2"])
            conn = h2.connection.H2Connection()
            with verify.dial(port) as raw, tls.wrap_socket(raw, server_hostname=LOCAL) as sock:
                self.assertEqual(sock.selected_alpn_protocol(), "h2")
                conn.initiate_connection()
                sock.sendall(conn.data_to_send())
                initial = conn.outbound_flow_control_window
                while conn.outbound_flow_control_window == initial:
                    data = sock.recv(16384)
                    self.assertTrue(data)
                    conn.receive_data(data)
                windows = (conn.remote_settings.initial_window_size, conn.outbound_flow_control_window)
                self.assertEqual(windows, expected)

    def test_each_session_respects_its_own_peer_stream_limit(self):
        peer = self.peer(stream_limit=1)
        targets = [f"tab{i}.example.com:443" for i in range(4)]
        sockets = [self.open(targets[0])]
        peer.stream_limit = 3
        sockets.extend(self.open(target) for target in targets[1:])
        self.refused("full.example.com:443")
        self.assertEqual(peer.protocols, ["h2", "h2"])
        self.assertEqual(peer.hits, targets)
        for sock in sockets:
            sock.sendall(b"alive")
            self.assertEqual(verify.receive(sock, 5), b"alive")

    def test_reduced_limit_moves_only_new_tunnels_to_another_session(self):
        peer = self.peer(stream_limit=4)
        targets = ["first.example.test:443", "shrink.example.test:443", "next.example.test:443"]
        sockets = [self.open(target) for target in targets]
        self.assertEqual(peer.protocols, ["h2", "h2"])
        self.assertEqual(peer.hits, targets)
        for i, sock in enumerate(sockets):
            payload = bytes([i])
            sock.sendall(payload)
            self.assertEqual(verify.receive(sock, len(payload)), payload)
        self.assertFalse(self.backup.hits)

    def test_zero_limit_preserves_open_streams_and_accepts_a_later_increase(self):
        peer = self.peer(stream_limit=4)
        paused = "pause.example.test:443"
        first = self.open(paused)
        second = self.open(paused)
        self.refused("full.example.test:443")
        self.assertEqual(peer.hits, [paused, paused])
        second.sendall(b"held")
        self.assertEqual(verify.receive(second, 4), b"held")
        first.sendall(b"+")
        self.assertEqual(verify.receive(first, 1), b"+")
        resumed = "resumed.example.test:443"
        third = self.open(resumed)
        for sock in (first, second, third):
            sock.sendall(b"ok")
            self.assertEqual(verify.receive(sock, 2), b"ok")
        self.assertEqual(peer.hits, [paused, paused, resumed])
        self.assertEqual(peer.protocols, ["h2", "h2"])
        self.assertFalse(self.backup.hits)

    def test_full_pool_refuses_one_more_tunnel_then_reuses_a_released_slot(self):
        peer = self.peer(stream_limit=128)
        targets = [f"slot{i}.example.test:443" for i in range(192)]
        sockets = [self.open(target) for target in targets[:96]]
        self.assertEqual(peer.protocols, ["h2"])
        sockets.extend(self.open(target) for target in targets[96:])
        self.refused("extra.example.test:443")
        self.assertEqual(peer.hits, targets)
        for i, sock in enumerate(sockets):
            sock.sendall(bytes([i]))
        for i, sock in enumerate(sockets):
            self.assertEqual(verify.receive(sock, 1), bytes([i]))
        sockets[0].shutdown(socket.SHUT_WR)
        self.assertEqual(sockets[0].recv(1), b"")
        replacement = "replacement.example.test:443"
        fresh = self.open(replacement)
        fresh.sendall(b"ok")
        self.assertEqual(verify.receive(fresh, 2), b"ok")
        self.assertEqual(peer.hits, targets + [replacement])
        self.assertEqual(peer.protocols, ["h2", "h2"])
        self.assertFalse(self.backup.hits)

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
