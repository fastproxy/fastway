from contextlib import contextmanager
import hmac
import socket
import socketserver
import sys
import threading
import time
import uuid

LOCAL = "127.0.0.1"
IPV4 = b"\x01" + socket.inet_aton(LOCAL)
MAGIC = b"sp.packet-addr.v2fly.arpa"
# No addons, UDP command, packetaddr's reserved domain on port 443.
COMMAND = b"\x00\x02\x01\xbb\x02" + bytes([len(MAGIC)]) + MAGIC
MAX_PAYLOAD = 8192


def receive(stream, size, *, idle=False):
    deadline = time.monotonic() + 2
    data = bytearray()
    while len(data) < size:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("fixture frame timeout")
        stream.settimeout(remaining)
        try:
            chunk = stream.recv(size - len(data))
        except (socket.timeout, ConnectionResetError):
            if idle and not data:
                return None
            raise
        if not chunk:
            if idle and not data:
                return None
            raise ValueError("incomplete fixture frame")
        data.extend(chunk)
    return bytes(data)


class PacketHandler(socketserver.BaseRequestHandler):
    def handle(self):
        stream = self.request
        expected = b"\x00" + self.server.identity.bytes + COMMAND
        if not hmac.compare_digest(receive(stream, len(expected)), expected):
            raise ValueError("invalid fixture handshake")
        stream.sendall(b"\x00\x00")
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as packets:
            packets.settimeout(2)
            packets.bind((LOCAL, 0))
            for index in range(64):
                if index and self.server.stopping.is_set():
                    return
                prefix = receive(stream, 2, idle=index > 0)
                if prefix is None:
                    return
                size = int.from_bytes(prefix, "big")
                if not 7 <= size <= MAX_PAYLOAD + 7:
                    raise ValueError("invalid fixture frame size")
                packet = receive(stream, size)
                port = int.from_bytes(packet[5:7], "big")
                if packet[:5] != IPV4 or port < 1024:
                    raise ValueError("fixture requires an unprivileged IPv4 loopback target")
                target = (LOCAL, port)
                packets.connect(target)
                source = packets.getsockname()
                with self.server.lock:
                    self.server.pending[source] = target
                try:
                    packets.send(packet[7:])
                    reply, address = packets.recvfrom(MAX_PAYLOAD + 1)
                    if address != target or len(reply) > MAX_PAYLOAD:
                        raise ValueError("unexpected fixture reply")
                finally:
                    with self.server.lock:
                        self.server.pending.pop(source)
                with self.server.lock:
                    self.server.completed += 1
                response = packet[:7] + reply
                stream.settimeout(2)
                stream.sendall(len(response).to_bytes(2, "big") + response)


class LoopbackServer(socketserver.ThreadingTCPServer):
    def __init__(self):
        super().__init__((LOCAL, 0), PacketHandler)
        self.identity = uuid.uuid4()
        self.slots = threading.BoundedSemaphore(32)
        self.pending = {}
        self.lock = threading.Lock()
        self.completed = 0
        self.stopping = threading.Event()
        self.error = None

    def verify_request(self, request, client_address):
        if client_address[0] == LOCAL and self.slots.acquire(blocking=False):
            return True
        self.error = RuntimeError("fixture rejected connection")
        return False

    def process_request_thread(self, request, client_address):
        try:
            super().process_request_thread(request, client_address)
        finally:
            self.slots.release()

    def handle_error(self, request, client_address):
        self.error = sys.exc_info()[1].with_traceback(None)

    def check_request(self, source, target):
        with self.lock:
            if self.pending.get(source) != target:
                raise AssertionError("request bypassed IPv4 fixture")

    def proxy(self):
        return {"name": "IPv4Fixture", "type": "vless", "server": LOCAL,
                "port": self.server_address[1], "uuid": str(self.identity),
                "udp": True, "packet-encoding": "packetaddr"}


@contextmanager
def ipv4_fixture():
    with LoopbackServer() as server:
        worker = threading.Thread(target=server.serve_forever, args=(.02,))
        worker.start()
        try:
            yield server
        finally:
            server.stopping.set()
            server.shutdown()
            worker.join()
    # ThreadingTCPServer joins all accepted handlers in server_close().
    if server.error:
        raise AssertionError("Mihomo loopback UDP fixture failed") from server.error
