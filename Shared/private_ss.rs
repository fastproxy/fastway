use std::io::{self, ErrorKind};

use anyhow::{Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::{Buf, BufMut, Bytes, BytesMut};
use chacha20::{ChaCha20Legacy, KeyIvInit, cipher::StreamCipher};
use salsa20::Salsa20;
use shadowsocks_crypto::{
    CipherKind,
    utils::random_iv_or_salt,
    v1::{Cipher, openssl_bytes_to_key},
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_util::{
    codec::{Decoder, Encoder, Framed},
    io::{SinkWriter, StreamReader},
};
use zeroize::Zeroizing;

pub(crate) fn password(key: &[u8; 32]) -> String {
    STANDARD.encode(key)
}

pub(crate) fn stream<S: AsyncRead + AsyncWrite + Unpin>(
    socket: S,
    key: &[u8; 32],
    ssr: bool,
) -> Result<impl AsyncRead + AsyncWrite + Unpin + use<S>> {
    let suite = if ssr {
        Suite::new("aes-256-ctr", "verify_simple")?
    } else {
        Suite::new("aes-256-gcm", "origin")?
    };
    suite.open(socket, &Zeroizing::new(password(key)))
}

pub(crate) const CLASSIC_METHODS: &[&str] = &[
    "aes-128-cfb",
    "aes-192-cfb",
    "aes-256-cfb",
    "aes-128-ctr",
    "aes-192-ctr",
    "aes-256-ctr",
    "chacha20",
    "chacha20-ietf",
    "salsa20",
    "rc4-md5",
];

#[derive(Clone, Copy)]
enum Method {
    Standard(CipherKind),
    ChaCha20Legacy,
    Salsa20,
}

#[derive(Clone, Copy)]
pub(crate) struct Suite {
    method: Method,
    verify: bool,
}

impl Suite {
    pub(crate) fn new(cipher: &str, protocol: &str) -> Result<Self> {
        let method = match cipher {
            "chacha20" => Method::ChaCha20Legacy,
            "salsa20" => Method::Salsa20,
            name => {
                ensure!(
                    CLASSIC_METHODS.contains(&name)
                        || matches!(
                            name,
                            "none"
                                | "table"
                                | "rc4"
                                | "camellia-128-cfb"
                                | "camellia-192-cfb"
                                | "camellia-256-cfb"
                                | "aes-128-gcm"
                                | "aes-256-gcm"
                                | "chacha20-ietf-poly1305"
                        ),
                    "unsupported SSR cipher"
                );
                Method::Standard(
                    name.parse()
                        .map_err(|_| anyhow::anyhow!("unsupported SSR cipher"))?,
                )
            }
        };
        let verify = match protocol {
            "origin" => false,
            "verify_simple" => true,
            _ => bail!("unsupported SSR protocol"),
        };
        ensure!(
            !verify || method.tag_len() == 0,
            "SSR framing requires a stream cipher"
        );
        Ok(Self { method, verify })
    }

    pub(crate) fn open<S: AsyncRead + AsyncWrite + Unpin>(
        self,
        socket: S,
        password: &str,
    ) -> Result<impl AsyncRead + AsyncWrite + Unpin + use<S>> {
        let mut key = Zeroizing::new(vec![0; self.key_len()]);
        openssl_bytes_to_key(password.as_bytes(), &mut key);
        let mut iv = vec![0; self.iv_len()];
        random_iv_or_salt(&mut iv);
        self.open_with_key(socket, key, &iv)
    }

    pub(crate) fn open_with_key<S: AsyncRead + AsyncWrite + Unpin>(
        self,
        socket: S,
        key: Zeroizing<Vec<u8>>,
        iv: &[u8],
    ) -> Result<impl AsyncRead + AsyncWrite + Unpin + use<S>> {
        let variable_key = matches!(
            self.method,
            Method::Standard(CipherKind::NONE | CipherKind::SS_TABLE)
        );
        ensure!(
            (key.len() == self.key_len() || (variable_key && !key.is_empty()))
                && iv.len() == self.iv_len(),
            "invalid cipher parameters"
        );
        let method = self.method;
        let mut send = method.start(&key, iv)?;
        Ok(record_stream(
            socket,
            iv,
            method.tag_len(),
            self.verify,
            move |data| send.encrypt(data),
            move |iv| {
                let mut recv = method.start(&key, iv).map_err(io::Error::other)?;
                Ok(move |data: &mut [u8]| recv.decrypt(data))
            },
        ))
    }

    pub(crate) fn key_len(self) -> usize {
        match self.method {
            Method::Standard(CipherKind::NONE | CipherKind::SS_TABLE) => 16,
            Method::Standard(kind) => kind.key_len(),
            Method::ChaCha20Legacy | Method::Salsa20 => 32,
        }
    }

    pub(crate) fn iv_len(self) -> usize {
        match self.method {
            Method::Standard(kind) if kind.is_aead() => kind.salt_len(),
            Method::Standard(kind) => kind.iv_len(),
            _ => 8,
        }
    }
}

impl Method {
    fn tag_len(self) -> usize {
        match self {
            Self::Standard(kind) if kind.is_aead() => kind.tag_len(),
            _ => 0,
        }
    }

    fn start(self, key: &[u8], iv: &[u8]) -> Result<Direction> {
        Ok(match self {
            Self::Standard(kind) => Direction::Standard(Box::new(Cipher::new(kind, key, iv))),
            Self::ChaCha20Legacy => {
                Direction::Legacy(Box::new(ChaCha20Legacy::new_from_slices(key, iv)?))
            }
            Self::Salsa20 => Direction::Legacy(Box::new(Salsa20::new_from_slices(key, iv)?)),
        })
    }
}

enum Direction {
    Standard(Box<Cipher>),
    Legacy(Box<dyn StreamCipher + Send + Unpin>),
}

impl Direction {
    fn encrypt(&mut self, data: &mut [u8]) -> io::Result<()> {
        match self {
            Self::Standard(cipher) => cipher.encrypt_packet(data),
            Self::Legacy(cipher) => cipher.try_apply_keystream(data).map_err(io::Error::other)?,
        }
        Ok(())
    }

    fn decrypt(&mut self, data: &mut [u8]) -> io::Result<()> {
        match self {
            Self::Standard(cipher) => {
                if !cipher.decrypt_packet(data) {
                    return Err(ErrorKind::InvalidData.into());
                }
            }
            Self::Legacy(cipher) => cipher.try_apply_keystream(data).map_err(io::Error::other)?,
        }
        Ok(())
    }
}

pub(crate) fn record_stream<S, Tx, Rx, Init>(
    socket: S,
    iv: &[u8],
    tag_len: usize,
    verify: bool,
    send: Tx,
    init: Init,
) -> impl AsyncRead + AsyncWrite + Unpin + use<S, Tx, Rx, Init>
where
    S: AsyncRead + AsyncWrite + Unpin,
    Tx: FnMut(&mut [u8]) -> io::Result<()> + Unpin,
    Rx: FnMut(&mut [u8]) -> io::Result<()> + Unpin,
    Init: Fn(&[u8]) -> io::Result<Rx> + Unpin,
{
    let records = Records {
        iv_len: iv.len(),
        tag_len,
        send,
        init,
        recv: None,
        payload_len: None,
        verify: verify.then(Frames::default),
        bulk: false,
    };
    let mut wire = Framed::new(socket, records);
    wire.write_buffer_mut().extend_from_slice(iv);
    SinkWriter::new(StreamReader::new(wire))
}

struct Records<Tx, Rx, Init> {
    iv_len: usize,
    tag_len: usize,
    send: Tx,
    init: Init,
    recv: Option<Rx>,
    payload_len: Option<usize>,
    verify: Option<Frames>,
    bulk: bool,
}

const MAX_PAYLOAD: usize = 0x3fff;

// A public SSR peer can send a burst of 32 KiB plus framing overhead.
// Grow on demand so a handshake does not allocate a bulk read buffer.
pub(crate) const BULK_THRESHOLD: usize = 4096;
pub(crate) const BULK_READ: usize = 64 * 1024;

impl<Tx, Rx, Init> Encoder<&[u8]> for Records<Tx, Rx, Init>
where
    Tx: FnMut(&mut [u8]) -> io::Result<()>,
{
    type Error = io::Error;

    fn encode(&mut self, src: &[u8], dst: &mut BytesMut) -> io::Result<()> {
        let tag = self.tag_len;
        if tag == 0 {
            let start = dst.len();
            if self.verify.is_some() {
                Frames::pack(src, dst);
            } else {
                dst.extend_from_slice(src);
            }
            return (self.send)(&mut dst[start..]);
        }
        for chunk in src.chunks(MAX_PAYLOAD) {
            for part in [&(chunk.len() as u16).to_be_bytes()[..], chunk] {
                let start = dst.len();
                dst.extend_from_slice(part);
                dst.resize(dst.len() + tag, 0);
                (self.send)(&mut dst[start..])?;
            }
        }
        Ok(())
    }
}

impl<Tx, Rx, Init> Decoder for Records<Tx, Rx, Init>
where
    Rx: FnMut(&mut [u8]) -> io::Result<()>,
    Init: Fn(&[u8]) -> io::Result<Rx>,
{
    type Item = Bytes;
    type Error = io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> io::Result<Option<Bytes>> {
        if src.is_empty() {
            if self.bulk && src.capacity() < BULK_READ / 2 {
                src.reserve(BULK_READ);
            }
            return Ok(None);
        }
        let recv = if let Some(recv) = &mut self.recv {
            recv
        } else {
            let len = self.iv_len;
            if src.len() < len {
                return Ok(None);
            }
            let recv = (self.init)(&src.split_to(len))?;
            self.recv.insert(recv)
        };
        let tag = self.tag_len;
        if tag == 0 {
            recv(src)?;
            let data = match &mut self.verify {
                Some(frames) => frames.unpack(&src.split())?,
                None => {
                    self.bulk |= src.len() >= BULK_THRESHOLD;
                    src.split().freeze()
                }
            };
            return Ok((!data.is_empty()).then_some(data));
        }
        // A fragmented payload must not consume the length nonce twice.
        let len = if let Some(len) = self.payload_len {
            len
        } else {
            if src.len() < 2 + tag {
                return Ok(None);
            }
            let mut header = src.split_to(2 + tag);
            recv(&mut header)?;
            let len = usize::from(header.get_u16());
            if !(1..=MAX_PAYLOAD).contains(&len) {
                return Err(ErrorKind::InvalidData.into());
            }
            self.payload_len = Some(len);
            len
        };
        if src.len() < len + tag {
            return Ok(None);
        }
        let mut data = src.split_to(len + tag);
        recv(&mut data)?;
        self.payload_len = None;
        data.truncate(len);
        Ok(Some(data.freeze()))
    }

    fn decode_eof(&mut self, src: &mut BytesMut) -> io::Result<Option<Bytes>> {
        let decoded = self.decode(src)?;
        if decoded.is_none()
            && (!src.is_empty()
                || self.payload_len.is_some()
                || self.verify.as_ref().is_some_and(|f| !f.pending.is_empty()))
        {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        Ok(decoded)
    }
}

#[derive(Default)]
struct Frames {
    pending: BytesMut,
}

impl Frames {
    fn pack(bytes: &[u8], dst: &mut BytesMut) {
        for chunk in bytes.chunks(2000) {
            let mut padding = [0; 16];
            random_iv_or_salt(&mut padding);
            let pad = usize::from(padding[0] % 16) + 1;
            padding[0] = pad as u8;
            let start = dst.len();
            dst.put_u16((chunk.len() + pad + 6) as u16);
            dst.extend_from_slice(&padding[..pad]);
            dst.extend_from_slice(chunk);
            dst.put_u32_le(crc32fast::hash(&dst[start..]));
        }
    }

    fn unpack(&mut self, bytes: &[u8]) -> io::Result<Bytes> {
        self.pending.extend_from_slice(bytes);
        let mut data = BytesMut::new();
        while let [hi, lo, pad, ..] = &self.pending[..] {
            let length = usize::from(u16::from_be_bytes([*hi, *lo]));
            let pad = usize::from(*pad);
            if !(1..=16).contains(&pad) || !(7..=2006).contains(&length.saturating_sub(pad)) {
                return Err(ErrorKind::InvalidData.into());
            }
            if length > self.pending.len() {
                break;
            }
            let frame = self.pending.split_to(length);
            let (body, crc) = frame.split_at(length - 4);
            if crc != crc32fast::hash(body).to_le_bytes() {
                return Err(ErrorKind::InvalidData.into());
            }
            data.extend_from_slice(&body[2 + pad..]);
        }
        Ok(data.freeze())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_legacy_client_requests() -> Result<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

        for (method, protocol, sample) in [
            (
                "aes-128-cfb",
                "origin",
                "BSAZ+9e80QR6LAOoHyGzlDhzYiqE15r8x9dDAvrb+3w0HI2fIpgm",
            ),
            (
                "aes-192-cfb",
                "origin",
                "e6F5tD/SaYlU/AqbfG395Hlgj2qQI9QKVjzpfDdkNsoEHFGlREsE",
            ),
            (
                "aes-256-cfb",
                "origin",
                "70qGUyWU8yfYSb1y09zzZ+r2+Ne0aJxfShOu7hueyFLdvuqrjxSN",
            ),
            (
                "aes-128-ctr",
                "origin",
                "CAjGKc81hhHePLv6khCv+fHwtdOPL7MTAT+Nce2WFM7X0lCzswkM",
            ),
            (
                "aes-192-ctr",
                "origin",
                "eh7StSkEJPnIerdtqb92rnqFVh77VcDYQGoiWNv4SX4SU7EmeDMt",
            ),
            (
                "aes-256-ctr",
                "origin",
                "l1exrtBJcj4ArZtc8nQYGKkh10+IAcFtDkrlAA37EBF9WG2x37oo",
            ),
            (
                "chacha20",
                "origin",
                "leQDdgyD/9d02qxcdKGYeWP9D8cPC3b9mKQWkfUeeQ==",
            ),
            (
                "chacha20-ietf",
                "origin",
                "vInva+kZzNULF0yJrFBOw4jZn4t2kk8p0kMyly+Us3eKnBM=",
            ),
            (
                "salsa20",
                "origin",
                "Qn3GznpJbBZ+OEt1tTzK+rq7bcT/EKrrIvaRTwuCCQ==",
            ),
            (
                "rc4-md5",
                "origin",
                "EQLRFB1WbDaqomh/mFnqNQRx/IrjrlRmD3ULuHVDuqBKltybds5a",
            ),
            (
                "aes-256-ctr",
                "verify_simple",
                "TRIrii4Hh4qHsuXW6zYQkRRGMEqXvRZfQZqpTNFot0Wh8P4zVzTaz/2b3ieapL40fr57gjOE0Gfk",
            ),
        ] {
            let (mut peer, socket) = duplex(256);
            let mut stream = Suite::new(method, protocol)?.open(socket, "fixture")?;
            peer.write_all(&STANDARD.decode(sample)?).await?;
            peer.shutdown().await?;
            let mut request = Vec::new();
            stream.read_to_end(&mut request).await?;
            assert_eq!(request, b"\x03\x0cexample.test\x01\xbbrequest", "{method}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn aead_refuses_truncated_and_corrupt_payloads() -> Result<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

        for method in ["aes-128-gcm", "aes-256-gcm", "chacha20-ietf-poly1305"] {
            let suite = Suite::new(method, "origin")?;
            let (writer, mut reader) = duplex(256);
            let mut tx = suite.open(writer, "test")?;
            tx.write_all(b"secret").await?;
            tx.shutdown().await?;
            let mut packet = Vec::new();
            reader.read_to_end(&mut packet).await?;
            let header = packet.len() - 6 - 16;
            for (end, expected) in [
                (header, ErrorKind::UnexpectedEof),
                (packet.len() - 1, ErrorKind::UnexpectedEof),
                (packet.len(), ErrorKind::InvalidData),
            ] {
                let (mut writer, reader) = duplex(256);
                let mut rx = suite.open(reader, "test")?;
                let mut bytes = packet[..end].to_vec();
                if end == packet.len() {
                    *bytes.last_mut().unwrap() ^= 1;
                }
                writer.write_all(&bytes).await?;
                writer.shutdown().await?;
                let mut plain = Vec::new();
                let err = rx.read_to_end(&mut plain).await.unwrap_err();
                assert_eq!(err.kind(), expected);
                assert!(plain.is_empty());
            }
        }
        Ok(())
    }

    #[test]
    fn verify_simple_respects_fragmentation_and_frame_bounds() {
        // Stock verify_simple stores the CRC32 in little-endian order.
        let stock = b"\x00\x0d\x01sample\xab\xdd\xb2\x9b";
        assert_eq!(Frames::default().unpack(stock).unwrap(), &b"sample"[..]);
        let mut frames = Frames::default();
        let mut frame = BytesMut::new();
        Frames::pack(b"sample", &mut frame);
        let mut decoded = Vec::new();
        for &byte in &frame {
            decoded.extend(frames.unpack(&[byte]).unwrap());
        }
        assert_eq!(decoded, b"sample");
        frame[3] ^= 1;
        assert!(Frames::default().unpack(&frame).is_err());
        for invalid in [[0, 8, 17], [0, 12, 12], [0, 12, 0], [8, 0, 1]] {
            assert!(Frames::default().unpack(&invalid).is_err());
        }
    }
}
