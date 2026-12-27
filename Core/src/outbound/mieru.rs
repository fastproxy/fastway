//! Mieru v3, one SOCKS CONNECT session per TCP stream.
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

use anyhow::{Context, Result, ensure};
use bytes::{BufMut, BytesMut};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{AeadInPlace, KeyInit},
};
use futures_util::stream;
use rand::Rng;
use ring::pbkdf2;
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use tokio_util::{
    codec::{Encoder, FramedWrite},
    io::{SinkWriter, StreamReader},
};

use super::{BoxStream, Destination, Node, no_transport_options, verified_tls};

const HEADER: usize = 32;
const TAG: usize = 16;
const NONCE: usize = 24;
const MAX_PAYLOAD: usize = 32 * 1024;
const OPEN: u8 = 2;
const OPENED: u8 = 3;
const CLOSE: u8 = 4;
const CLOSED: u8 = 5;
const UP: u8 = 6;
const DOWN: u8 = 7;

pub(crate) struct Client {
    user: String,
    secret: [u8; 32],
    tls: Option<verified_tls::Client>,
}

impl Client {
    pub(super) fn new(node: &Node) -> Result<Self> {
        ensure!(
            no_transport_options(node)
                && node
                    .network
                    .as_deref()
                    .is_none_or(|s| s.eq_ignore_ascii_case("tcp"))
                && node
                    .multiplexing
                    .as_deref()
                    .is_none_or(|s| matches!(s, "MULTIPLEXING_OFF" | "MULTIPLEXING_LOW"))
                && node.version.is_none_or(|v| v == 3)
                && node.reality_opts.is_none()
                && node.client_fingerprint.is_none()
                && node.uuid.is_none()
                && node.cipher.is_none()
                && node
                    .extra
                    .keys()
                    .all(|k| matches!(k.as_str(), "udp" | "tfo" | "udp-over-tcp")),
            "unsupported Mieru transport"
        );
        let user = node.username.as_ref().context("missing Mieru username")?;
        let password = node.password.as_ref().context("missing Mieru password")?;
        ensure!(
            [user, password]
                .iter()
                .all(|s| (1..=64).contains(&s.len()) && !s.contains('\0')),
            "invalid Mieru credentials"
        );
        let tls = if node.tls {
            Some(verified_tls::Client::new(node, verified_tls::roots())?)
        } else {
            ensure!(
                node.servername.is_none() && node.alpn.is_none() && !node.tls13,
                "Mieru TLS options without TLS"
            );
            None
        };
        let secret = Sha256::new()
            .chain_update(password)
            .chain_update([0])
            .chain_update(user)
            .finalize()
            .into();
        Ok(Self {
            user: user.clone(),
            secret,
            tls,
        })
    }

    fn cipher(&self, now: u64) -> XChaCha20Poly1305 {
        let epoch = ((now + 60) / 120) * 120;
        let salt = Sha256::digest(epoch.to_be_bytes());
        let mut key = [0; 32];
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            NonZeroU32::new(64).unwrap(),
            &salt,
            &self.secret,
            &mut key,
        );
        XChaCha20Poly1305::new(&key.into())
    }

    pub(super) async fn connect(
        &self,
        socket: TcpStream,
        target: &Destination,
    ) -> Result<BoxStream> {
        let mut stream: BoxStream = match &self.tls {
            Some(tls) => Box::new(tls.connect(socket).await?),
            None => Box::new(socket),
        };
        let id = rand::rng().random_range(1..=u32::MAX);
        let cipher = self.cipher(now()?);
        let mut nonce: [u8; NONCE] = rand::random();
        let hint = Sha256::new()
            .chain_update(&self.user)
            .chain_update(&nonce[..16])
            .finalize();
        nonce[20..].copy_from_slice(&hint[..4]);
        let received = Arc::new(AtomicU32::new(0));
        let mut tx = Upload {
            state: Direction {
                cipher: cipher.clone(),
                nonce,
                id,
                seq: 0,
            },
            received: received.clone(),
        };
        let target = target.ssr_target();
        let mut request = vec![5, 1, 0, target.atyp()];
        request.extend_from_slice(&target.addr_bytes());
        request.put_u16(target.port());
        let mut wire = BytesMut::from(&nonce[..]);
        tx.segment(OPEN, &request, &mut wire)?;
        stream.write_all(&wire).await?;
        stream.flush().await?;
        let mut reply_nonce = [0; NONCE];
        stream.read_exact(&mut reply_nonce).await?;
        ensure!(nonce != reply_nonce, "unexpected Mieru nonce");
        let rx = Direction {
            cipher,
            nonce: reply_nonce,
            id,
            seq: 0,
        };
        let (reader, writer) = tokio::io::split(stream);
        let down = stream::try_unfold((reader, rx), move |(mut reader, mut rx)| {
            let received = received.clone();
            async move {
                let Some(data) = rx.next_data(&mut reader).await? else {
                    return Ok::<_, io::Error>(None);
                };
                received.store(rx.seq, Ordering::Relaxed);
                Ok(Some((data, (reader, rx))))
            }
        });
        let mut reader = StreamReader::new(Box::pin(down));
        read_response(&mut reader).await?;
        let writer = SinkWriter::new(FramedWrite::new(writer, tx));
        Ok(Box::new(tokio::io::join(reader, writer)))
    }
}

fn now() -> io::Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs())
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Mieru stream")
}

async fn read_response(reader: &mut (impl AsyncRead + Unpin)) -> Result<()> {
    let mut head = [0; 4];
    reader.read_exact(&mut head).await?;
    ensure!(head[..3] == [5, 0, 0], "Mieru CONNECT denied");
    let len = match head[3] {
        1 => 4,
        3 => reader.read_u8().await? as usize,
        4 => 16,
        _ => return Err(invalid().into()),
    };
    ensure!(len > 0, "empty Mieru response address");
    reader.read_exact(&mut [0; 257][..len + 2]).await?;
    Ok(())
}

struct Direction {
    cipher: XChaCha20Poly1305,
    nonce: [u8; NONCE],
    id: u32,
    seq: u32,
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

    fn seal(&mut self, body: &[u8], wire: &mut BytesMut) -> io::Result<()> {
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

    fn open(&mut self, frame: &mut [u8]) -> io::Result<()> {
        let nonce = self.advance()?;
        let (body, tag) = frame.split_at_mut(frame.len() - TAG);
        self.cipher
            .decrypt_in_place_detached(&nonce, &[], body, (&*tag).into())
            .map_err(|_| invalid())
    }

    async fn next_data(
        &mut self,
        reader: &mut (impl AsyncRead + Unpin),
    ) -> io::Result<Option<bytes::Bytes>> {
        for _ in 0..16 {
            let mut header = [0; HEADER + TAG];
            reader.read_exact(&mut header).await?;
            self.open(&mut header)?;
            let u32_at = |i: usize| u32::from_be_bytes(header[i..i + 4].try_into().unwrap());
            if u32_at(2).abs_diff((now()? / 60) as u32) > 1
                || u32_at(6) != self.id
                || u32_at(10) != self.seq
            {
                return Err(invalid());
            }
            let (prefix, len, suffix) = match header[0] {
                OPENED if self.seq == 0 && header[14] == 0 => (
                    0,
                    u16::from_be_bytes([header[15], header[16]]) as usize,
                    header[17],
                ),
                DOWN => (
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
            if !payload.is_empty() {
                return Ok(Some(payload.into()));
            }
        }
        Err(invalid())
    }
}

struct Upload {
    state: Direction,
    received: Arc<AtomicU32>,
}

impl Upload {
    fn segment(&mut self, kind: u8, data: &[u8], wire: &mut BytesMut) -> io::Result<()> {
        let mut header = [0; HEADER];
        header[0] = kind;
        header[2..6].copy_from_slice(&((now()? / 60) as u32).to_be_bytes());
        header[6..10].copy_from_slice(&self.state.id.to_be_bytes());
        header[10..14].copy_from_slice(&self.state.seq.to_be_bytes());
        let len = (data.len() as u16).to_be_bytes();
        if kind == OPEN {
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

impl Encoder<&[u8]> for Upload {
    type Error = io::Error;
    fn encode(&mut self, bytes: &[u8], wire: &mut BytesMut) -> io::Result<()> {
        for data in bytes.chunks(MAX_PAYLOAD) {
            self.segment(UP, data, wire)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbound::Connector;
    use serde_json::json;
    use std::time::Duration;
    use tokio::{net::TcpListener, time::timeout};

    fn fixture() -> serde_json::Value {
        json!({"name": "local", "type": "mieru", "server": "127.0.0.1", "port": 443,
            "username": "user", "password": "pass", "transport": "TCP"})
    }

    #[test]
    fn requires_credentials_and_supported_transport() {
        for (key, value) in [
            ("transport", json!("UDP")),
            ("username", json!("")),
            ("password", json!(null)),
            ("password", json!("p".repeat(65))),
            ("version", json!(2)),
            ("tls13", json!(true)),
            ("sni", json!("test.invalid")),
            ("skip-cert-verify", json!(true)),
            ("port-range", json!("100-110")),
            ("multiplexing", json!("MULTIPLEXING_HIGH")),
        ] {
            let mut config = fixture();
            config[key] = value;
            assert!(
                Connector::from_node(&serde_json::from_value(config).unwrap()).is_err(),
                "{key}"
            );
        }
    }

    #[tokio::test]
    async fn accepts_only_the_authenticated_session_and_successful_connect() -> Result<()> {
        for (success, tamper, deny) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let client = Client::new(&serde_json::from_value(fixture())?)?;
            let target = Destination::new("echo.test", 443)?;
            let dial = async {
                let socket = TcpStream::connect(listener.local_addr()?).await?;
                let result = client.connect(socket, &target).await;
                assert_eq!(result.is_ok(), success);
                if success {
                    let mut hello = [0; 5];
                    result?.read_exact(&mut hello).await?;
                    assert_eq!(&hello, b"hello");
                }
                Ok::<_, anyhow::Error>(())
            };
            let server = async {
                let (mut socket, _) = listener.accept().await?;
                let mut nonce = [0; NONCE];
                socket.read_exact(&mut nonce).await?;
                let mut header = [0; HEADER + TAG];
                socket.read_exact(&mut header).await?;
                let mut rx = Direction {
                    cipher: client.cipher(now()?),
                    nonce,
                    id: 0,
                    seq: 0,
                };
                rx.open(&mut header)?;
                assert_eq!(header[0], OPEN);
                let len = u16::from_be_bytes([header[15], header[16]]) as usize;
                let mut request = vec![0; len + TAG];
                socket.read_exact(&mut request).await?;
                rx.open(&mut request)?;
                assert_eq!(&request[..len], b"\x05\x01\x00\x03\x09echo.test\x01\xbb");
                let mut response = b"\x05\x00\x00\x01\x7f\x00\x00\x01\x01\xbbhello".to_vec();
                if deny {
                    response[1] = 2;
                }
                header[0] = OPENED;
                header[15..17].copy_from_slice(&(response.len() as u16).to_be_bytes());
                header[17] = 2;
                rx.nonce = rand::random();
                let mut out = BytesMut::from(&rx.nonce[..]);
                rx.seal(&header[..HEADER], &mut out)?;
                rx.seal(&response, &mut out)?;
                if tamper {
                    *out.last_mut().unwrap() ^= 1;
                }
                out.put_u16(0);
                socket.write_all(&out).await?;
                Ok::<_, anyhow::Error>(())
            };
            timeout(Duration::from_secs(3), async {
                tokio::try_join!(dial, server)
            })
            .await??;
        }
        Ok(())
    }
}
