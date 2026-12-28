//! https://github.com/enfein/mieru/blob/main/docs/protocol.md
use std::{
    io,
    num::NonZeroU32,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use bytes::BytesMut;
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{AeadInPlace, KeyInit},
};
use futures_util::stream;
use ring::pbkdf2;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio_util::{
    codec::{Encoder, FramedWrite},
    io::{SinkWriter, StreamReader},
};

pub(super) const HEADER: usize = 32;
pub(super) const TAG: usize = 16;
pub(super) const NONCE: usize = 24;
pub(super) const MAX_PAYLOAD: usize = 32 * 1024;
pub(super) const OPEN: u8 = 2;
pub(super) const OPENED: u8 = 3;
pub(super) const CLOSE: u8 = 4;
pub(super) const CLOSED: u8 = 5;
pub(super) const UP: u8 = 6;
pub(super) const DOWN: u8 = 7;

pub(super) const PAIRED_USER: &str = "fastway";

pub(super) fn secret(user: &str, password: &str) -> [u8; 32] {
    Sha256::new()
        .chain_update(password)
        .chain_update([0])
        .chain_update(user)
        .finalize()
        .into()
}

pub(super) fn hint(user: &str, nonce: &[u8; NONCE]) -> [u8; 4] {
    let hash = Sha256::new()
        .chain_update(user)
        .chain_update(&nonce[..16])
        .finalize();
    hash[..4].try_into().unwrap()
}

pub(super) fn cipher(secret: &[u8; 32], now: u64) -> XChaCha20Poly1305 {
    let epoch = ((now + 60) / 120) * 120;
    let salt = Sha256::digest(epoch.to_be_bytes());
    let mut key = [0; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(64).unwrap(),
        &salt,
        secret,
        &mut key,
    );
    XChaCha20Poly1305::new(&key.into())
}

pub(super) fn now() -> io::Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs())
}

pub(super) fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Mieru stream")
}

pub(super) struct Direction {
    pub(super) cipher: XChaCha20Poly1305,
    pub(super) nonce: [u8; NONCE],
    pub(super) id: u32,
    pub(super) seq: u32,
}

impl Direction {
    fn advance(&mut self) -> io::Result<XNonce> {
        let nonce = XNonce::from(self.nonce);
        for byte in self.nonce.iter_mut().rev() {
            *byte = byte.wrapping_add(1);
            if *byte != 0 {
                return Ok(nonce);
            }
        }
        Err(invalid())
    }

    pub(super) fn seal(&mut self, body: &[u8], wire: &mut BytesMut) -> io::Result<()> {
        let nonce = self.advance()?;
        let start = wire.len();
        wire.extend_from_slice(body);
        let tag = self
            .cipher
            .encrypt_in_place_detached(&nonce, &[], &mut wire[start..])
            .map_err(|_| invalid())?;
        wire.extend_from_slice(&tag);
        Ok(())
    }

    pub(super) fn open(&mut self, frame: &mut [u8]) -> io::Result<()> {
        let nonce = self.advance()?;
        let (body, tag) = frame.split_at_mut(frame.len() - TAG);
        self.cipher
            .decrypt_in_place_detached(&nonce, &[], body, (&*tag).into())
            .map_err(|_| invalid())
    }

    async fn next_data(
        &mut self,
        reader: &mut (impl AsyncRead + Unpin),
        expected: u8,
        private: bool,
    ) -> io::Result<Option<bytes::Bytes>> {
        for _ in 0..16 {
            let mut header = [0; HEADER + TAG];
            // Only mTLS authenticates the transport's clean EOF at a segment boundary.
            if private {
                let read = reader.read(&mut header).await?;
                if read == 0 {
                    return Ok(None);
                }
                reader.read_exact(&mut header[read..]).await?;
            } else {
                reader.read_exact(&mut header).await?;
            }
            self.open(&mut header)?;
            let u32_at = |i: usize| u32::from_be_bytes(header[i..i + 4].try_into().unwrap());
            if u32_at(2).abs_diff((now()? / 60) as u32) > 1
                || u32_at(6) != self.id
                || u32_at(10) != self.seq
            {
                return Err(invalid());
            }
            let (prefix, len, suffix) = match header[0] {
                OPENED if expected == DOWN && self.seq == 0 && header[14] == 0 => (
                    0,
                    u16::from_be_bytes([header[15], header[16]]) as usize,
                    header[17],
                ),
                kind if kind == expected && (!private || self.seq != 0) => (
                    header[21],
                    u16::from_be_bytes([header[22], header[23]]) as usize,
                    header[24],
                ),
                CLOSE | CLOSED if header[14] == 0 => return Ok(None),
                _ => return Err(invalid()),
            };
            if len > MAX_PAYLOAD || header[0] == OPENED && len > 1024 {
                return Err(invalid());
            }
            self.seq = self.seq.checked_add(1).ok_or_else(invalid)?;
            let payload = self.read_payload(reader, prefix, len, suffix).await?;
            if !payload.is_empty() {
                return Ok(Some(payload.into()));
            }
        }
        Err(invalid())
    }

    pub(super) async fn read_payload(
        &mut self,
        reader: &mut (impl AsyncRead + Unpin),
        prefix: u8,
        len: usize,
        suffix: u8,
    ) -> io::Result<Vec<u8>> {
        let mut padding = [0; 255];
        reader.read_exact(&mut padding[..prefix as usize]).await?;
        let mut payload = Vec::new();
        if len > 0 {
            payload.resize(len + TAG, 0);
            reader.read_exact(&mut payload).await?;
            self.open(&mut payload)?;
            payload.truncate(len);
        }
        reader.read_exact(&mut padding[..suffix as usize]).await?;
        Ok(payload)
    }
}

pub(super) struct Sender {
    state: Direction,
    kind: u8,
    received: Arc<AtomicU32>,
}

impl Sender {
    pub(super) fn new(state: Direction, kind: u8) -> Self {
        Self {
            state,
            kind,
            received: Arc::new(AtomicU32::new(0)),
        }
    }

    pub(super) fn segment(&mut self, kind: u8, data: &[u8], wire: &mut BytesMut) -> io::Result<()> {
        let mut header = [0; HEADER];
        header[0] = kind;
        header[2..6].copy_from_slice(&((now()? / 60) as u32).to_be_bytes());
        header[6..10].copy_from_slice(&self.state.id.to_be_bytes());
        header[10..14].copy_from_slice(&self.state.seq.to_be_bytes());
        let len = (data.len() as u16).to_be_bytes();
        if matches!(kind, OPEN | OPENED) {
            header[15..17].copy_from_slice(&len);
        } else {
            header[14..18].copy_from_slice(&self.received.load(Ordering::Relaxed).to_be_bytes());
            header[18..20].copy_from_slice(&256u16.to_be_bytes());
            header[22..24].copy_from_slice(&len);
        }
        self.state.seq = self.state.seq.checked_add(1).ok_or_else(invalid)?;
        self.state.seal(&header, wire)?;
        self.state.seal(data, wire)
    }
}

impl Encoder<&[u8]> for Sender {
    type Error = io::Error;
    fn encode(&mut self, bytes: &[u8], wire: &mut BytesMut) -> io::Result<()> {
        for data in bytes.chunks(MAX_PAYLOAD) {
            self.segment(self.kind, data, wire)?;
        }
        Ok(())
    }
}

pub(super) fn tunnel<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    stream: S,
    rx: Direction,
    tx: Sender,
    private: bool,
) -> impl AsyncRead + AsyncWrite + Unpin + Send + 'static {
    let expected = if tx.kind == UP { DOWN } else { UP };
    let received = tx.received.clone();
    received.store(rx.seq, Ordering::Relaxed);
    let (reader, writer) = tokio::io::split(stream);
    let down = stream::try_unfold((reader, rx), move |(mut reader, mut rx)| {
        let received = received.clone();
        async move {
            let Some(data) = rx.next_data(&mut reader, expected, private).await? else {
                return Ok::<_, io::Error>(None);
            };
            received.store(rx.seq, Ordering::Relaxed);
            Ok(Some((data, (reader, rx))))
        }
    });
    let reader = StreamReader::new(Box::pin(down));
    let writer = SinkWriter::new(FramedWrite::new(writer, tx));
    tokio::io::join(reader, writer)
}
