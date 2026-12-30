"""Exercise one full migration through the expanded Mac app and loopback peers."""
import contextlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

from test_compatibility import executable
from test_core import Engine, Node, group, node, server, verify
from test_udp import associate, frame, udp


class PackageRoutes(unittest.TestCase):
    def test_import_script_rules_and_application_udp(self):
        core = Path(os.environ["FASTWAY_CORE_EXECUTABLE"]).resolve()
        runner = core.with_name("FastwayScript")
        with contextlib.ExitStack() as stack:
            folder = Path(stack.enter_context(tempfile.TemporaryDirectory(dir="/tmp")))
            a = stack.enter_context(server(Node, "A"))
            b = stack.enter_context(server(Node, "B"))
            # Public names and addresses below only appear in CONNECT headers.
            # The two local mock proxies never open a remote socket.
            rules = [f"PROCESS-NAME,Fixture-{idx},REJECT" for idx in range(11)]
            rules.extend(["AND,((NETWORK,udp),(IP-CIDR,127.0.0.0/8)),DIRECT,no-resolve",
                          "NETWORK,udp,REJECT", "GEOIP,CN,B,no-resolve", "GEOSITE,cn,A", "MATCH,REJECT"])
            profile = {"proxies": [node("A", a), node("B", b)], "proxy-groups": [group("G", ["A", "B"])],
                       "rules": rules}
            original = folder / "original.yaml"
            original.write_text(json.dumps(profile))
            source = subprocess.check_output([core, "--config", original, "--profile-json"], timeout=10)
            process = json.dumps(f"AND,((PROCESS-NAME,{executable().name}),(DOMAIN,corp.test)),B")
            script = f"function main(c, name){{if(name!='original.yaml')throw Error();c.rules.unshift({process});return c}}"
            changed = subprocess.check_output(
                [runner], input=b"original.yaml\0" + script.encode() + b"\0" + source, timeout=10,
                env={"JSC_useJIT": "false", "JSC_useWasm": "false"})
            engine = Engine(folder, json.loads(changed), {})
            report = subprocess.check_output(engine.command + ["--check-import", "--scripted", original], timeout=15)
            self.assertEqual(json.loads(report)["rules"], len(rules) + 1)
            engine.start(stack)
            for host, expected in [("corp.test", b"B\n"), ("223.5.5.5", b"B\n"), ("baidu.com", b"A\n")]:
                with self.subTest(host=host), verify.socks(engine.proxy, host, 443) as stream:
                    stream.sendall(b"identify\n")
                    self.assertEqual(verify.receive(stream, 2), expected)
            self.assertIn("403", engine.identify())
            client = stack.enter_context(udp())
            origin = stack.enter_context(udp())
            control, relay = associate(engine.proxy, client.getsockname())
            stack.enter_context(control)
            datagram = frame(origin.getsockname(), b"voice")
            client.sendto(datagram, relay)
            payload, remote = origin.recvfrom(128)
            self.assertEqual(payload, b"voice")
            origin.sendto(payload, remote)
            self.assertEqual(client.recvfrom(128), (datagram, relay))


if __name__ == "__main__":
    unittest.main()
