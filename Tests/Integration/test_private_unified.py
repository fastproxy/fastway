from collections import Counter
import contextlib
import json
import os
from pathlib import Path
import select
import shutil
import signal
import socket
import struct
import subprocess
import sys
import time
import unittest

from test_core import Engine, verify
from test_private_proxy import GatewayTestCase, LOCAL, SERVER
from test_private_transports import API, profile, row
from test_private_udp import MAGIC, PrivateUdpFixture, packet


class GatewayCommands(GatewayTestCase):
    def command(self, *args, success=True):
        result = subprocess.run([SERVER, *args], timeout=5, capture_output=True, text=True)
        if success:
            self.assertEqual(result.returncode, 0, result.stderr)
        else:
            self.assertNotEqual(result.returncode, 0)
        return result.stdout

    def test_discovery_needs_no_credentials(self):
        self.assertIn("--unified", self.command("--help"))
        self.assertRegex(self.command("--version"), r"^fastway-server \d+\.\d+\.\d+")
        header, *rows = self.command("--list-protocols").splitlines()
        self.assertEqual(header, "ID\tGROUP\tTRANSPORT")
        kinds, groups, _ = zip(*(row.split("\t") for row in rows))
        self.assertEqual(len(set(kinds)), 21)
        self.assertEqual(Counter(groups), {"primary": 2, "hysteria2": 1, "multi": 18})

    def test_check_validates_credentials_without_binding(self):
        with socket.socket() as busy:
            busy.bind((LOCAL, 0))
            busy.listen()
            cmd = ["--unified", "--workers", "2", "--multi-port", "1", "--check",
                   "--listen", f"{LOCAL}:{busy.getsockname()[1]}", "--credentials-dir"]
            self.assertIn("No sockets opened", self.command(*cmd, self.pair / "server"))
            self.command(*cmd, self.root / "missing", success=False)
            shutil.copyfile(self.pair / "client/client.key", self.pair / "server/server.key")
            self.command(*cmd, self.pair / "server", success=False)


def children(pid):
    return {int(child) for task in Path(f"/proc/{pid}/task").iterdir()
            for child in (task / "children").read_text().split()}


def sockets(pid):
    return {os.readlink(fd) for fd in Path(f"/proc/{pid}/fd").iterdir() if fd.is_socket()}


def loopback_sockets(protocol, state):
    for line in Path(f"/proc/net/{protocol}").read_text().splitlines()[1:]:
        fields = line.split()
        address, port = fields[1].split(":")
        if fields[3] == state and address == "0100007F":
            yield f"socket:[{fields[9]}]", int(port, 16), int(fields[2].split(":")[1], 16)


@unittest.skipUnless(sys.platform == "linux", "requires Linux port sharing and procfs")
class PrivateUnified(PrivateUdpFixture):
    def setUp(self):
        super().setUp()
        with socket.socket(type=socket.SOCK_DGRAM) as primary, socket.socket(type=socket.SOCK_DGRAM) as multi:
            self.primary = self.reserve_port(primary)
            self.multi = self.reserve_port(multi)
        self.base = [SERVER, "--listen", f"{LOCAL}:{self.primary}",
                     "--credentials-dir", self.pair / "server"]
        self.command = [*self.base, "--unified", "--multi-port", str(self.multi)]

    def launch(self, command, abstract=False):
        address = str(self.root / os.urandom(6).hex())
        notify = self.ctx.enter_context(socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM))
        notify.setsockopt(socket.SOL_SOCKET, socket.SO_PASSCRED, 1)
        notify.bind("\0" + address if abstract else address)
        process = subprocess.Popen(command, start_new_session=True, stderr=subprocess.PIPE,
                                   env=dict(os.environ, NOTIFY_SOCKET="@" + address if abstract else address))

        def stop():
            process.terminate()
            try:
                process.wait(timeout=5)
            finally:
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGKILL)
                process.wait(timeout=5)
                process.stderr.close()

        self.ctx.callback(stop)
        return process, notify

    def rejected(self, command):
        process, notify = self.launch(command)
        self.assertGreater(process.wait(timeout=5), 0)
        while select.select([notify], [], [], 0)[0]:
            self.assertNotIn(b"READY=1", notify.recv(1024).splitlines())

    def start(self, *extra, abstract=False):
        process, notify = self.launch([*self.command, *extra], abstract)
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            if process.poll() is not None:
                self.fail(f"gateway exited {process.returncode}: {process.communicate(timeout=2)[1]}")
            if select.select([notify], [], [], 0.05)[0]:
                data, ancillary, _, _ = notify.recvmsg(1024, socket.CMSG_SPACE(12))
                if b"READY=1" in data.splitlines():
                    self.assertIn((socket.SOL_SOCKET, socket.SCM_CREDENTIALS,
                                   struct.pack("iII", process.pid, os.getuid(), os.getgid())), ancillary)
                    return process
        self.fail("gateway sent no readiness notification")

    def groups(self, process, count):
        listeners = {fd: (protocol, port)
                     for protocol, state in (("tcp", "0A"), ("udp", "07"))
                     for fd, port, _ in loopback_sockets(protocol, state)
                     if port in (self.primary, self.multi)}
        self.assertEqual(len(listeners), 4 * count)
        groups = {}
        assigned = set()
        for pid in children(process.pid):
            self.assertFalse(children(pid))
            owned = sockets(pid) & listeners.keys()
            self.assertFalse(assigned & owned)
            assigned.update(owned)
            group = frozenset(listeners[fd] for fd in owned)
            groups.setdefault(group, set()).add(pid)
        self.assertEqual(assigned, listeners.keys())
        primary = frozenset({("tcp", self.primary)})
        hy2 = frozenset({("udp", self.primary)})
        multi = frozenset({("tcp", self.multi), ("udp", self.multi)})
        self.assertEqual({k: len(v) for k, v in groups.items()}, {primary: count, hy2: count, multi: count})
        return groups[primary], groups[hy2], groups[multi]

    def test_invalid_options(self):
        for flags in ("--workers 2", "--multi-port 8443", "--unified --multi", "--hysteria2 --unified",
                      "--unified --unified", "--unified --workers 1 --workers 2", "--unified --workers 0",
                      "--unified --workers 9", "--unified --workers 02", "--unified --workers +2",
                      "--unified --multi-port 0", "--unified --multi-port 65536",
                      "--unified --multi-port 8443 --multi-port 8444", f"--unified --multi-port {self.primary}"):
            with self.subTest(flags=flags):
                self.rejected([*self.base, *flags.split()])

    def test_failed_bind_and_second_supervisor(self):
        with socket.socket(type=socket.SOCK_DGRAM) as occupied:
            occupied.bind((LOCAL, self.multi))
            self.rejected(self.command)
        process = self.start()
        original = self.groups(process, 1)
        self.rejected(self.command)
        self.assertEqual(self.groups(process, 1), original)
        with self.connect(self.primary) as stream:
            self.assertNotIn("200", verify.read_header(stream))

    def test_existing_reuseport_listener_is_never_joined(self):
        for kind in (socket.SOCK_STREAM, socket.SOCK_DGRAM):
            for port in (self.primary, self.multi):
                with self.subTest(kind=kind, port=port), socket.socket(type=kind) as busy:
                    busy.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEPORT, 1)
                    busy.bind((LOCAL, port))
                    if kind == socket.SOCK_STREAM:
                        busy.listen()
                    self.rejected([*self.command, "--workers", "2"])
        self.groups(self.start("--workers", "2"), 2)

    def test_bad_credentials_never_signal_ready_or_leave_bound_listeners(self):
        key = self.pair / "server/server.key"
        original = key.read_bytes()
        shutil.copyfile(self.pair / "client/client.key", key)
        self.rejected(self.command)
        key.write_bytes(original)
        self.groups(self.start(), 1)

    def test_authentication_and_policy_on_all_transports(self):
        process = self.start("--workers", "2")
        self.groups(process, 2)
        shutil.copytree(self.pair / "client", self.root / f".fastway/identities/{LOCAL}-{self.primary}")
        config = profile(self.primary) | {"x-fastway-multi-port": self.multi, "x-fastway-preconnect": False}
        engine = Engine(self.root, config, {})
        engine.start(self.ctx)
        transports = {entry["id"] for entry in json.loads(engine.api(API)[1])["rows"]}
        self.assertEqual(len(transports), 21)
        for index, protocol in enumerate(sorted(transports), 1):
            with self.subTest(protocol=protocol):
                choice = {"mode": "manual", "protocol": protocol}
                self.assertEqual(engine.api(API, "PUT", choice)[0], 200)
                client, header = verify.connect(engine.proxy, f"{LOCAL}:443")
                client.close()
                self.assertIn("502", header)
                self.assertEqual(row(json.loads(engine.api(API)[1]), protocol)["lastFailure"], "connect")
                self.assertEqual(engine.status()["quality"]["connectFailures"], index)

    def test_quic_distribution(self):
        process = self.start("--workers", "2", abstract=True)
        _, hy2, multi = self.groups(process, 2)
        for port, workers in ((self.primary, hy2), (self.multi, multi)):
            for paused in workers:
                with self.subTest(port=port, paused=paused), contextlib.ExitStack() as stack:
                    os.kill(paused, signal.SIGSTOP)
                    stack.callback(os.kill, paused, signal.SIGCONT)
                    clients = [stack.enter_context(socket.socket(type=socket.SOCK_DGRAM)) for _ in range(32)]
                    dst, src = (b"\x08" + os.urandom(8) for _ in range(2))
                    for client in clients:
                        client.connect((LOCAL, port))
                        client.send((b"\xc0\x1a\x2a\x3a\x4a" + dst + src).ljust(1200, b"\0"))
                    ready = select.select(clients, [], [], 3)[0]
                    self.assertTrue(ready)
                    self.assertEqual(ready[0].recv(2048)[1:23], bytes(4) + src + dst)

    def primary_sessions(self, primary):
        sessions = {}
        for _ in range(32):
            stream = self.ctx.enter_context(self.connect(self.primary))
            self.assertIn("200", verify.read_header(stream))
            self.assertEqual(verify.receive(stream, len(MAGIC)), MAGIC)
            client_port = stream.getsockname()[1]
            accepted, = (fd for fd, port, peer in loopback_sockets("tcp", "01")
                         if port == self.primary and peer == client_port)
            owner, = (pid for pid in primary if accepted in sockets(pid))
            sessions[owner] = stream
            if sessions.keys() == primary:
                break
        self.assertEqual(sessions.keys(), primary)
        return sessions

    def replace(self, process, victim):
        original = children(process.pid)
        self.assertIn(victim, original)
        os.kill(victim, signal.SIGKILL)
        deadline = time.monotonic() + 4
        while time.monotonic() < deadline:
            current = children(process.pid)
            if original - current == {victim} and len(current) == len(original):
                return current
            time.sleep(0.02)
        self.fail("the supervisor did not replace the failed worker")

    def test_repeated_failures_stop_at_the_restart_limit(self):
        process = self.start()
        primary, hy2, multi = self.groups(process, 1)
        for _ in range(8):
            victim, = primary
            current = self.replace(process, victim)
            with self.connect(self.primary) as stream:
                self.assertNotIn("200", verify.read_header(stream))
            primary = current - hy2 - multi
        victim, = primary
        os.kill(victim, signal.SIGKILL)
        self.assertGreater(process.wait(timeout=5), 0)
        self.assertIn(b"Worker restart limit reached", process.stderr.read())
        for pid in current:
            self.assertFalse(Path(f"/proc/{pid}").exists())

    def test_replaces_only_crashed_worker_and_reaps_on_stop(self):
        process = self.start("--workers", "2", "--udp-ports", "443")
        primary, hy2, multi = self.groups(process, 2)
        sessions = self.primary_sessions(primary)
        victim, survivor = primary
        current = self.replace(process, victim)
        replacement, = current - {survivor} - hy2 - multi
        self.primary_sessions({replacement, survivor})
        self.assertEqual(self.groups(process, 2), ({replacement, survivor}, hy2, multi))
        stream = sessions[survivor]
        stream.sendall(MAGIC + packet(b"127.0.0.1:443"))
        self.assertEqual(verify.receive(stream, 1), b"\x01")
        process.terminate()
        self.assertEqual(process.wait(timeout=5), 0)
        for pid in current:
            self.assertFalse(Path(f"/proc/{pid}").exists(), f"worker {pid} was not reaped")


if __name__ == "__main__":
    unittest.main()
