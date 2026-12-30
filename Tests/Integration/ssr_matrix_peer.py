"""Optional reference-side extensions for verify_ssr_interop.py --matrix.

The Apache SSR peers lack AEAD. This test-only adapter supplies the TCP
records from https://shadowsocks.org/doc/aead.html using PyCryptodome.
For --fastway-legacy it also implements the two Fastway-specific simple
frame formats. Address parsing and obfuscation run in the external peer.
"""
import json
from pathlib import Path
import runpy
import sys


class AeadRecords:
    def __init__(self, method, key, salt, encrypt):
        from Cryptodome.Hash import SHA1
        from Cryptodome.Protocol.KDF import HKDF

        self.method = method
        self.key = HKDF(key, len(key), salt, SHA1, context=b"ss-subkey")
        self.sending = encrypt
        self.counter = 0
        self.pending = bytearray()
        self.size = None

    def cipher(self):
        from Cryptodome.Cipher import AES, ChaCha20_Poly1305

        length = 24 if self.method.startswith("xchacha") else 12
        nonce = self.counter.to_bytes(length, "little")
        self.counter += 1
        if self.method.startswith("aes-"):
            return AES.new(self.key, AES.MODE_GCM, nonce=nonce)
        return ChaCha20_Poly1305.new(key=self.key, nonce=nonce)

    def update(self, data):
        out = bytearray()
        if self.sending:
            for start in range(0, len(data), 16383):
                block = data[start:start + 16383]
                for portion in (len(block).to_bytes(2, "big"), block):
                    message, tag = self.cipher().encrypt_and_digest(portion)
                    out.extend(message)
                    out.extend(tag)
        else:
            self.pending.extend(data)
            while True:
                size = 2 if self.size is None else self.size
                if len(self.pending) < size + 16:
                    break
                message = bytes(self.pending[:size])
                tag = bytes(self.pending[size:size + 16])
                del self.pending[:size + 16]
                portion = self.cipher().decrypt_and_verify(message, tag)
                if self.size is None:
                    self.size = int.from_bytes(portion, "big")
                    if not 1 <= self.size <= 16383:
                        raise ValueError("bad record length")
                else:
                    out.extend(portion)
                    self.size = None
        return bytes(out)

    def clean(self):
        self.pending.clear()


def earlier_fastway(plain):
    """Echo the old Fastway simple frames using the host's standard CRC-32."""
    import os
    import time
    import zlib

    class LegacySimple(plain):
        def __init__(self, method):
            super().__init__(method)
            self.buffer = bytearray()
            self.send_intro = self.receive_intro = method == "auth_simple"

        def server_pre_encrypt(self, data):
            if not data:
                return b""
            if self.send_intro:
                data = int(time.time()).to_bytes(4, "little") + os.urandom(8) + data
                self.send_intro = False
            result = bytearray()
            for i in range(0, len(data), 2000):
                chunk = data[i:i + 2000]
                body = (7 + len(chunk)).to_bytes(2, "big") + b"\x01" + chunk
                result.extend(body)
                result.extend(zlib.crc32(body).to_bytes(4, "little"))
            return bytes(result)

        def server_post_decrypt(self, data):
            self.buffer.extend(data)
            result = bytearray()
            while len(self.buffer) >= 3:
                size = int.from_bytes(self.buffer[:2], "big")
                pad = self.buffer[2]
                if not (1 <= pad <= 16 and 1 <= size - pad - 6 <= 2000):
                    raise ValueError("bad simple framing")
                if len(self.buffer) < size:
                    break
                body = self.buffer[:size - 4]
                checksum = self.buffer[size - 4:size]
                del self.buffer[:size]
                if zlib.crc32(body) != int.from_bytes(checksum, "little"):
                    raise ValueError("bad simple checksum")
                payload = body[2 + pad:]
                if self.receive_intro:
                    if len(payload) < 12:
                        raise ValueError("short simple intro")
                    payload = payload[12:]
                    self.receive_intro = False
                result.extend(payload)
            return bytes(result), False

    return LegacySimple


if __name__ == "__main__":
    modern = Path(sys.argv[1])
    sys.argv = sys.argv[2:]
    config = json.loads(Path("peer.json").read_text())
    if config["server"] != "127.0.0.1" or "--forbidden-ip" not in sys.argv:
        raise SystemExit("loopback fixture only")
    sys.path.insert(0, str(Path(sys.argv[0]).parents[1]))
    from shadowsocks import encrypt, obfs

    if config.get("protocol_param") == "fastway-legacy":
        from shadowsocks.obfsplugin.plain import plain
        if config["protocol"] not in ("verify_simple", "auth_simple"):
            raise ValueError("unexpected legacy layout")
        obfs.method_supported[config["protocol"]] = (earlier_fastway(plain),)
    mode = config["obfs"]
    if mode == "tls1.2_ticket_fastauth" and mode not in obfs.method_supported:
        # This protocol predates fastauth. Use the newer server's ticket
        # decoder without replacing the original protocol handler.
        plugin = modern / "shadowsocks/obfsplugin/obfs_tls.py"
        obfs.method_supported[mode] = runpy.run_path(str(plugin))["obfs_map"][mode]
    for name, size in [("aes-128-gcm", 16), ("aes-192-gcm", 24), ("aes-256-gcm", 32),
                       ("chacha20-ietf-poly1305", 32), ("xchacha20-ietf-poly1305", 32)]:
        encrypt.method_supported[name] = (size, size, AeadRecords)
    runpy.run_path(sys.argv[0], run_name="__main__")
