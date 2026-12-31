"""Pinned privacy profiles. Every socket in this suite stays on loopback."""
import contextlib
import copy
import json
import select
import shutil
import socket
import subprocess
import sys
import time
import unittest

from test_core import Engine, by_file, group, server, verify
from test_private_proxy import LOCAL, SERVER, issue
from test_private_transports import API, COMPARE
from test_private_udp import PrivateUdpFixture
from test_private_wireguard import ephemeral_key
from test_udp import associate, frame, udp


def profile(network, port):
    return {"proxies": [{"name": "Paired", "type": "fastway-mtls", "network": network,
                         "port": port, "server": LOCAL, "udp": True}]}


class PrivatePrivacy(PrivateUdpFixture):
    def install(self, port, *, wg=False):
        path = self.root / ".fastway/identities" / f"{LOCAL}-{port}"
        shutil.copytree(self.pair / "client", path, dirs_exist_ok=True)
        if wg:
            (path / "wireguard.key").write_text(ephemeral_key(public=False) + "\n")
            (path / "wireguard.json").write_text(json.dumps({
                "address": "10.207.72.2", "public-key": ephemeral_key(public=True),
                "dns": "192.0.1.53",
            }))
            for name in ("wireguard.key", "wireguard.json"):
                (path / name).chmod(0o600)
        return path

    def pin(self, pair=None):
        return shutil.copy((pair or self.pair) / "client/client.crt",
                           self.pair / "server/privacy-client.crt")

    def test_local_profiles_require_separate_identities_and_reject_fallback(self):
        h3, wg = (profile(mode, 9443) for mode in ("fwp-h3", "fwp-wg"))
        self.assertNotEqual(Engine(self.root, h3, {}).check(), 0)
        self.install(9443)
        self.assertEqual(Engine(self.root, h3, {}).check(), 0)
        self.assertNotEqual(Engine(self.root, wg, {}).check(), 0)
        path = self.install(9443, wg=True)
        for config in [wg, h3]:
            self.assertEqual(Engine(self.root, config, {}).check(), 0)
            proxy = config["proxies"][0]
            standby = {"cache": "a" * 64, "sha256": "b" * 64, "indices": [0],
                       "until": int(time.time()) + 120}
            for alternate in [
                {"x-fastway-standby": standby},
                {"x-fastway-wireguard-port": 51821},
                {"x-fastway-preconnect": True},
                {"x-fastway-mux": True},
                {"proxies": [dict(proxy, **{"skip-cert-verify": True})]},
                {"proxies": [dict(proxy, password="test")]},
                {"proxies": [proxy, dict(proxy, name="second", network="h2")]},
                {"proxy-groups": [group("Mix", ["Paired", "DIRECT"])]},
                {"proxy-groups": [group("Mix", ["Paired"], kind="url-test")]},
                {"rules": ["IP-CIDR,127.0.0.0/8,DIRECT", "MATCH,Paired"]},
            ]:
                with self.subTest(mode=proxy["network"], field=next(iter(alternate))):
                    self.assertNotEqual(Engine(self.root, config | alternate, {}).check(), 0)
            provider = Engine(self.root, {"proxy-providers": {"feed": by_file("feed")}},
                              {"feed": [proxy]})
            self.assertNotEqual(provider.check(), 0)
        metadata = path / "wireguard.json"
        peer = json.loads(metadata.read_text())
        for dns in (None, "127.0.0.1", "10.1.0.1", "example.invalid"):
            metadata.write_text(json.dumps(peer | {"dns": dns}))
            self.assertNotEqual(Engine(self.root, wg, {}).check(), 0)
        metadata.write_text(json.dumps(peer))
        (path / "client.key").chmod(0o644)
        for config in [wg, h3]:
            self.assertNotEqual(Engine(self.root, config, {}).check(), 0)

    def test_preview_aliases_are_pinned_and_report_canonical_networks(self):
        self.install(9443, wg=True)
        for alias, network in (("privacy-wg", "fwp-wg"), ("privacy-h3", "fwp-h3")):
            with self.subTest(alias=alias), contextlib.ExitStack() as stack:
                config = profile(alias, 9443)
                engine = Engine(self.root, config, {})
                engine.start(stack)
                self.assertEqual(engine.status()["groups"][0]["nodes"][0]["network"], network)
                self.assertNotEqual(engine.api(API, "PUT", {"mode": "manual", "protocol": "wireguard"})[0], 200)
                self.assertEqual(engine.reload(profile(network, 9443)), 204)
                self.assertEqual(engine.reload(profile("raw", 9443)), 400)

    def test_unknown_and_mixed_privacy_networks_are_rejected(self):
        self.install(9443, wg=True)
        for network in ("fwp-raw", "fwp", "fwp-WG", "privacy-unknown", "fwp-wg,fwp-h3"):
            with self.subTest(network=network):
                self.assertNotEqual(Engine(self.root, profile(network, 9443), {}).check(), 0)
        for wg, h3 in (("fwp-wg", "fwp-h3"), ("privacy-wg", "fwp-h3"), ("fwp-wg", "privacy-h3")):
            config = profile(wg, 9443)
            config["proxies"].append(dict(config["proxies"][0], name="second", network=h3))
            with self.subTest(wg=wg, h3=h3):
                self.assertNotEqual(Engine(self.root, config, {}).check(), 0)

    def test_preview_explains_dns_rules_and_explicit_direct_routes(self):
        self.install(9443)
        config = profile("fwp-h3", 9443)

        def preview(settings, valid):
            engine = Engine(self.root, config | settings, {})
            result = subprocess.run(engine.command + ["--check-import"], capture_output=True, timeout=5)
            self.assertEqual(result.returncode == 0, valid)
            self.assertNotIn(b"hidden.test", result.stdout + result.stderr)
            return json.loads(result.stdout)

        report = preview({"rules": ["DOMAIN,hidden.test,Paired", "IP-CIDR,10.0.0.0/8,DIRECT"]}, False)
        self.assertIn("no-resolve", report["error"])
        self.assertIn("2", report["error"])
        report = preview({"rules": ["DOMAIN,hidden.test,DIRECT", "MATCH,Paired"]}, True)
        self.assertIn("DIRECT", "".join(report["warnings"]))
        report = preview({"mode": "direct"}, True)
        self.assertIn("全局直连", "".join(report["warnings"]))
        report = preview({"x-fastway-optimized": True, "rules": ["MATCH,AUTO"]}, True)
        self.assertIn("DIRECT", "".join(report["warnings"]))

    def test_routes_stay_explicit_and_no_connection_details_are_published(self):
        self.install(9443, wg=True)
        for network in ("fwp-h3", "fwp-wg"):
            with self.subTest(network=network), contextlib.ExitStack() as stack:
                config = profile(network, 9443)
                config["rules"] = ["DOMAIN,blocked.test,REJECT",
                                   "IP-CIDR,127.0.0.0/8,DIRECT,no-resolve", "MATCH,Paired"]
                engine = Engine(self.root, config, {})
                engine.start(stack)
                status = engine.status()
                self.assertEqual(status["groups"][0]["kind"], "select")
                node = status["groups"][0]["nodes"][0]
                self.assertEqual(node["network"], network)
                self.assertTrue(node["udp"])
                self.assertNotEqual(engine.api(API, "PUT", {"mode": "manual", "protocol": "wireguard"})[0], 200)
                self.assertNotEqual(engine.api(COMPARE, "POST", {"protocols": ["wireguard"]})[0], 200)
                changed = copy.deepcopy(config)
                changed["proxies"][0]["network"] = "h2"
                self.assertEqual(engine.reload(changed), 400)
                with server(verify.Echo) as echo, verify.socks(engine.proxy, LOCAL, echo.port) as sock:
                    sock.sendall(b"data")
                    self.assertEqual(verify.receive(sock, 4), b"data")
                    self.assertGreater(engine.status()["activeCount"], 0)
                    code, data = engine.api("/connections")
                    self.assertEqual(code, 200)
                    self.assertEqual(json.loads(data)["connections"], [])
                sock, response = verify.connect(engine.proxy, "blocked.test:443")
                sock.close()
                self.assertRegex(response, r"^HTTP/1\.1 403 ")

    def test_no_bare_udp_when_control_is_down_and_no_direct_retry(self):
        for network in ("fwp-wg", "privacy-wg"):
            with self.subTest(network=network), contextlib.ExitStack() as stack:
                self.check_no_bare_udp(network, stack)

    def check_no_bare_udp(self, network, stack):
        with udp() as outside, udp() as destination, udp() as client:
            port = outside.getsockname()[1]
            self.install(port, wg=True)
            engine = Engine(self.root, profile(network, port), {})
            engine.start(stack)
            control, relay = associate(engine.proxy)
            with control:
                client.sendto(frame(("voice.example.org", 443), b"blocked"), relay)
                client.sendto(frame(destination.getsockname(), b"private"), relay)
                self.assertFalse(select.select([outside, destination, client], [], [], 0.45)[0])
            with socket.socket() as direct:
                direct.bind((LOCAL, 0))
                direct.listen()
                sock, header = verify.connect(engine.proxy, f"{LOCAL}:{direct.getsockname()[1]}")
                sock.close()
                self.assertRegex(header, r"^HTTP/1\.1 502 ")
                self.assertFalse(select.select([direct, outside], [], [], 0.25)[0])

    def test_private_control_does_not_announce_the_protocol_before_authentication(self):
        with socket.socket(type=socket.SOCK_DGRAM) as outside, socket.socket() as listener, udp() as client:
            port = self.reserve_port(outside)
            listener.bind((LOCAL, port))
            listener.listen()
            listener.settimeout(3)
            self.install(port, wg=True)
            engine = Engine(self.root, profile("fwp-wg", port), {})
            engine.start(self.ctx)
            control, relay = associate(engine.proxy)
            with control:
                client.sendto(frame(("voice.example.org", 443), b"private"), relay)
                with listener.accept()[0] as tls:
                    tls.settimeout(2)
                    header = verify.receive(tls, 5)
                    self.assertEqual(header[0], 22)
                    hello = verify.receive(tls, int.from_bytes(header[3:], "big"))
                    self.assertEqual(hello[0], 1)
                    self.assertEqual(int.from_bytes(hello[1:4], "big"), len(hello) - 4)
                    self.assertFalse(b"fastway" in hello.lower())
                    self.assertFalse(b"http/1.1" in hello)
                    self.assertFalse(select.select([outside, client], [], [], 0.1)[0])

    def test_disabled_udp_never_opens_quic(self):
        for disabled_group in (True, False):
            with contextlib.ExitStack() as stack, udp() as outside, udp() as sender:
                port = outside.getsockname()[1]
                self.install(port)
                config = profile("fwp-h3", port)
                if disabled_group:
                    config["proxy-groups"] = [group("NoUDP", ["Paired"]) | {"disable-udp": True}]
                else:
                    del config["proxies"][0]["udp"]
                engine = Engine(self.root, config, {})
                engine.start(stack)
                ctl, relay = associate(engine.proxy)
                with ctl:
                    sender.sendto(frame(("voice.example.org", 443), b"blocked"), relay)
                    self.assertFalse(select.select([outside, sender], [], [], 0.25)[0])

    def test_privacy_issuer_adds_only_the_public_device_pin(self):
        self.assertFalse((self.pair / "server/privacy-client.crt").exists())
        self.pair = issue(self.root / "paired", privacy=True)
        device = self.pair / "server/privacy-client.crt"
        self.assertEqual(device.stat().st_mode & 0o777, 0o600)
        self.assertEqual(device.read_bytes(), (self.pair / "client/client.crt").read_bytes())
        self.assertCountEqual([p.name for p in device.parent.iterdir()],
                              ["server.key", "server.crt", "client-ca.crt", "privacy-client.crt"])
        self.gateway("--fwp-h3")

    def test_backend_rejects_unroutable_resolvers_and_overbroad_port_lists(self):
        def accepted(resolver, ports):
            result = subprocess.run(
                ["bash", "-eu", "-c", 'source "$0"; read_privacy_policy "$1" "$2"',
                 "deploy/wireguard-mac/privacy.sh", resolver, ports],
                capture_output=True, timeout=3,
            )
            return result.returncode == 0

        for host in ["192.0.1.53", "100.63.0.1", "100.128.0.1", "172.32.0.1", "223.0.0.1"]:
            self.assertTrue(accepted(host, "80,443,3478-3481,65535"), host)
            self.assertTrue(accepted("dot:" + host, "80,443,3478-3481,65535"), host)
        for host in ["", "192.0.01.53", "256.0.0.0", "localhost", "127.0.0.1", "10.1.2.3",
                     "169.254.169.254", "168.63.129.16", "172.31.255.255", "100.64.0.1",
                     "100.127.0.1", "192.168.1.2", "192.0.2.53", "224.0.0.1", "255.255.255.255"]:
            self.assertFalse(accepted(host, "443"), host)
            self.assertFalse(accepted("dot:" + host, "443"), host)
        for host in ["DOT:192.0.1.53", "dot:dot:192.0.1.53", "dot:192.0.1.53:853", "tls:192.0.1.53"]:
            self.assertFalse(accepted(host, "443"), host)
        for ports in ["", "0", "53", "80-443", "1023", "65536", "3478-3477", "443,",
                      "0443", "1024-5120", "1-65535", ",".join(map(str, range(1024, 1089)))]:
            self.assertFalse(accepted("192.0.1.53", ports), ports)
            self.assertFalse(accepted("dot:192.0.1.53", ports), ports)
        self.assertTrue(accepted("192.0.1.53", "1024-5119"))

    def test_backend_blocks_plaintext_and_other_dot_resolvers_before_general_traffic(self):
        def rules(resolver, ports="443,3478-3481", ok=True):
            script = """
                source "$0"
                peer=10.207.72.2/32
                ipt() { printf '%s\\n' "$*"; }
                read_privacy_policy 192.0.1.54 443
                read_privacy_policy "$1" "$2" || :
                allow_private_traffic
            """
            result = subprocess.run(
                ["bash", "-eu", "-c", script, "deploy/wireguard-mac/privacy.sh", resolver, ports],
                text=True, capture_output=True, timeout=3,
            )
            self.assertEqual(result.returncode == 0, ok)
            return result.stdout.splitlines()

        prefix = "-A FWMAC -i fwmac -o eth0 -s 10.207.72.2/32 -p "
        accept = " -m addrtype --dst-type UNICAST -m conntrack --ctstate NEW,ESTABLISHED --ctdir ORIGINAL -j ACCEPT"
        general = [prefix + rule + accept for rule in (
            "tcp --dport 1:65535", "udp --dport 443", "udp --dport 3478:3481",
        )]
        self.assertEqual(rules("192.0.1.53"), [
            prefix + "tcp -d 192.0.1.53 --dport 53" + accept,
            prefix + "udp -d 192.0.1.53 --dport 53" + accept,
            prefix + "tcp --dport 53 -j DROP",
        ] + general)
        self.assertEqual(rules("dot:192.0.1.53"), [
            prefix + "tcp --dport 53 -j DROP",
            prefix + "udp --dport 53 -j DROP",
            prefix + "tcp -d 192.0.1.53 --dport 853" + accept,
            prefix + "tcp --dport 853 -j DROP",
        ] + general)
        self.assertEqual(rules("dot:invalid", ok=False), [])
        self.assertEqual(rules("dot:192.0.1.53", "443,53", ok=False), [])

    @unittest.skipUnless(sys.platform == "darwin", "the device key tool uses macOS CryptoKit")
    def test_wireguard_pairing_requires_explicit_resolver_and_never_replaces_keys(self):
        tool = self.root / "wg-identity"
        subprocess.run(["swiftc", "scripts/wireguard-identity.swift", "-o", tool],
                       capture_output=True, check=True, timeout=90)

        def run(*args, ok=True):
            command = subprocess.run([tool, *args], capture_output=True, timeout=5)
            self.assertEqual(command.returncode == 0, ok)
            return command.stdout.strip()

        directory = self.install(9433).resolve()
        other = self.install(9434).resolve()
        first = run("generate", directory)
        second = run("generate", other)
        self.assertTrue(len(first) == 44 and len(second) == 44 and first != second)
        run("generate", directory, ok=False)
        self.assertTrue(run("public", directory) == first)
        pin = ("pin-privacy", directory, second)
        for bad in ["", "0.1.2.3", "192.168.0.1", "127.0.0.1", "192.0.2.2",
                    "203.0.113.6", "198.18.1.2", "8.008.8.8", "resolver.invalid", "ff02::1"]:
            run(*pin, bad, ok=False)
        run("pin-privacy", directory, first, "192.0.1.53", ok=False)
        run(*pin, "192.0.1.53")
        run(*pin, "192.0.1.54", ok=False)
        run("pin", directory, second, ok=False)
        run("pin", other, first)
        self.assertEqual(json.loads((directory / "wireguard.json").read_bytes())["dns"], "192.0.1.53")
        self.assertNotIn("dns", json.loads((other / "wireguard.json").read_bytes()))
        self.assertEqual(Engine(self.root, profile("fwp-wg", 9433), {}).check(), 0)
        self.assertNotEqual(Engine(self.root, profile("fwp-wg", 9434), {}).check(), 0)
        directory.chmod(0o755)
        run("public", directory, ok=False)

        resolver, name = "192.0.1.53", "dns.example.org"
        for port, trust in [(9435, "public"), (9436, "private")]:
            path = self.install(port).resolve()
            local_key = run("generate", path)
            dot = ("pin-dot", path, second)
            run("pin-dot", path, local_key, resolver, name, trust, ok=False)
            run(*dot, resolver, ok=False)
            run(*dot, resolver, name, ok=False)
            run(*dot, resolver, name, trust, "53", ok=False)
            run(*dot, resolver, name, "auto", ok=False)
            for ip in ["192.0.01.53", "10.0.0.1", "dns.test", "127.0.0.1", "::1"]:
                run(*dot, ip, name, trust, ok=False)
            for bad in ["", "dns", "1.1.1.1", "*.example.org", "dns.org.", "dns..org", "-dns.org",
                        "dns-.org", "dns_test.org", "dns.123", "dns.LoCaL", "dns.internal",
                        "dns.org:853", "dns.测试", "x" * 64 + ".org", ".".join(["x" * 63] * 4)]:
                run(*dot, resolver, bad, trust, ok=False)
            ca = path / "dns-ca.crt"
            ca.symlink_to("server-ca.crt")
            if trust == "private":
                run(*dot, resolver, name, trust, ok=False)
                ca.unlink()
                run(*dot, resolver, name, trust, ok=False)
                ca.mkdir()
                run(*dot, resolver, name, trust, ok=False)
                ca.rmdir()
                ca.write_bytes(b"x" * 65537)
                run(*dot, resolver, name, trust, ok=False)
                shutil.copyfile(path / "server-ca.crt", ca)
                ca.chmod(0o666)
                run(*dot, resolver, name, trust, ok=False)
                ca.chmod(0o644)
            metadata = path / "wireguard.json"
            self.assertFalse(metadata.exists())
            run(*dot, resolver, name, trust)
            run("pin-privacy", path, second, resolver, ok=False)
            run(*dot, resolver, name, trust, ok=False)
            self.assertEqual(json.loads(metadata.read_bytes()), {
                "address": "10.207.72.2", "public-key": second.decode(),
                "dns": {"ip": resolver, "tls-name": name, "trust": trust},
            })
            self.assertEqual(run("public", path), local_key)
            self.assertEqual(Engine(self.root, profile("fwp-wg", port), {}).check(), 0)

    def test_dedicated_gateways_require_a_safe_device_pin(self):
        with udp() as outside:
            listen = f"{LOCAL}:{outside.getsockname()[1]}"
            pin = self.pair / "server/privacy-client.crt"
            for kind in ("missing", "unsafe", "symlink", "duplicate"):
                if kind == "unsafe":
                    self.pin()
                    pin.chmod(0o666)
                elif kind == "symlink":
                    pin.unlink()
                    pin.symlink_to(self.pair / "client/client.crt")
                elif kind == "duplicate":
                    pin.unlink()
                    self.pin()
                    pin.write_bytes(pin.read_bytes() * 2)
                for flags in (["--fwp-wg", "51821"], ["--fwp-h3"]):
                    result = subprocess.run([SERVER, "--listen", listen, "--credentials-dir",
                                             self.pair / "server", *flags], capture_output=True, timeout=3)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn(b"Cannot load paired device", result.stderr)

    def test_http3_authenticated_denial_rejects_tcp_fallback(self):
        self.pin()
        with socket.socket() as tcp:
            tcp.bind((LOCAL, 0))
            tcp.listen()
            port = tcp.getsockname()[1]
            self.gateway("--fwp-h3", "--udp-ports", "443", port=port)
            self.install(port)
            engine = Engine(self.root, profile("fwp-h3", port), {})
            engine.start(self.ctx)
            sock, response = verify.connect(engine.proxy, f"{LOCAL}:443")
            sock.close()
            self.assertRegex(response, r"^HTTP/1\.1 502 ")
            quality = engine.status()["quality"]
            self.assertEqual((quality["connectFailures"], quality["quicFailures"]), (1, 0))
            self.assertFalse(select.select([tcp], [], [], 0.2)[0])

    def test_http3_wrong_server_ip_never_opens_tcp(self):
        self.pair = issue(self.root / "wrong", "192.0.2.44")
        self.pin()
        with socket.socket() as tcp:
            tcp.bind((LOCAL, 0))
            tcp.listen()
            port = tcp.getsockname()[1]
            self.gateway("--fwp-h3", port=port)
            self.install(port)
            engine = Engine(self.root, profile("fwp-h3", port), {})
            engine.start(self.ctx)
            sock, response = verify.connect(engine.proxy, f"{LOCAL}:443")
            sock.close()
            self.assertRegex(response, r"^HTTP/1\.1 502 ")
            self.assertEqual(engine.status()["quality"]["quicFailures"], 1)
            self.assertFalse(select.select([tcp], [], [], 0.2)[0])


if __name__ == "__main__":
    unittest.main()
