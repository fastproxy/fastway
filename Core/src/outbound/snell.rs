use std::{future::ready, io, sync::Arc, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use argon2::{Algorithm, Argon2, Params, Version};
use bytes::{Bytes, BytesMut};
use futures_util::{StreamExt, TryStreamExt, stream};
use ring::{
    aead::{AES_128_GCM, Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey},
    rand::{SecureRandom, SystemRandom},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use tokio_util::{
    codec::{Decoder, Encoder, FramedRead, FramedWrite},
    io::{SinkWriter, StreamReader},
};

use super::{BoxStream, Destination, Node, simple_obfs};

// https://opensnell.com/docs/protocol
// https://docs.rs/meowz-proxy/latest/meowz_proxy/snell/v3/
const MAX_DATA: usize = 0x3fff;
const TAG: usize = 16;

#[derive(Clone, Copy)]
enum Format {
    V1,
    V2And3,
    V4And5,
}

pub struct Client {
    format: Format,
    psk: Arc<str>,
    command: u8,
    obfs: Option<simple_obfs::Mode>,
}

impl Client {
    pub(super) fn new(node: &Node) -> Result<Self> {
        let format = match node.version {
            Some(1) => Format::V1,
            Some(2 | 3) => Format::V2And3,
            Some(4 | 5) => Format::V4And5,
            _ => bail!("unsupported Snell version"),
        };
        let psk = node
            .psk
            .as_ref()
            .filter(|psk| !psk.trim().is_empty() && psk.len() <= 4096)
            .context("invalid Snell PSK")?;
        ensure!(
            !node.tls
                && node.reality_opts.is_none()
                && node.obfs.is_none()
                && node.obfs_param.is_none()
                && node.reuse != Some(true),
            "unsupported Snell transport options"
        );
        let obfs = node
            .obfs_opts
            .as_deref()
            .map(|opts| simple_obfs::Mode::new(node, opts))
            .transpose()?;
        ensure!(
            !matches!(
                (&format, &obfs),
                (Format::V4And5, Some(simple_obfs::Mode::Tls { .. }))
            ),
            "unsupported Snell TLS obfuscation"
        );
        Ok(Self {
            format,
            command: if node.version == Some(2) { 5 } else { 1 },
            obfs,
            psk: Arc::from(psk.as_str()),
        })
    }

    pub(super) async fn connect(
        &self,
        socket: TcpStream,
        target: &Destination,
    ) -> Result<BoxStream> {
        let mut socket: BoxStream = match &self.obfs {
            Some(mode) => mode.wrap(socket),
            None => Box::new(socket),
        };
        let mut salt = [0; 16];
        random(&mut salt)?;
        let mut tx = Direction::new(self.format, &self.psk, &salt)?;
        let mut request = vec![1, self.command, 0, u8::try_from(target.host.len())?];
        request.extend_from_slice(target.host.as_bytes());
        request.extend_from_slice(&target.port.to_be_bytes());
        let mut wire = BytesMut::from(&salt[..]);
        tx.frame(&request, &mut wire)?;
        socket.write_all(&wire).await?;
        socket.flush().await?;

        // Peers can defer CONNECT status until the target sends its first bytes.
        let (mut input, output) = tokio::io::split(socket);
        let writer = SinkWriter::new(FramedWrite::new(output, tx));
        let psk = self.psk.clone();
        let format = self.format;
        let reply = stream::once(async move {
            tokio::time::timeout(Duration::from_secs(30), async {
                let mut reply_salt = [0; 16];
                input.read_exact(&mut reply_salt).await?;
                if salt == reply_salt {
                    return Err(invalid());
                }
                let rx = Direction::new(format, &psk, &reply_salt)?;
                let mut frames = FramedRead::new(input, Records { rx, body: None });
                let first = frames.try_next().await?.ok_or_else(invalid)?;
                if first.first() != Some(&0) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Snell CONNECT denied",
                    ));
                }
                let data = frames
                    .take_while(|record| ready(!matches!(record, Ok(data) if data.is_empty())));
                Ok(stream::iter([Ok(first.slice(1..))]).chain(data))
            })
            .await?
        })
        .try_flatten();
        let reader = StreamReader::new(Box::pin(reply));
        Ok(Box::new(tokio::io::join(reader, writer)))
    }
}

fn random(bytes: &mut [u8]) -> io::Result<()> {
    SystemRandom::new()
        .fill(bytes)
        .map_err(|_| io::Error::other("Snell RNG failure"))
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Snell record")
}

struct Direction {
    format: Format,
    key: LessSafeKey,
    counter: u64,
}

impl Direction {
    fn new(format: Format, psk: &str, salt: &[u8; 16]) -> io::Result<Self> {
        let params = Params::new(8, 3, 1, Some(32)).map_err(|_| invalid())?;
        let mut secret = [0; 32];
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(psk.as_bytes(), salt, &mut secret)
            .map_err(|_| invalid())?;
        let algorithm = match format {
            Format::V1 => &CHACHA20_POLY1305,
            _ => &AES_128_GCM,
        };
        let key =
            UnboundKey::new(algorithm, &secret[..algorithm.key_len()]).map_err(|_| invalid())?;
        Ok(Self {
            format,
            key: LessSafeKey::new(key),
            counter: 0,
        })
    }

    fn nonce(&mut self) -> io::Result<Nonce> {
        let mut bytes = [0; 12];
        bytes[..8].copy_from_slice(&self.counter.to_le_bytes());
        self.counter = self.counter.checked_add(1).ok_or_else(invalid)?;
        Ok(Nonce::assume_unique_for_key(bytes))
    }

    fn open(&mut self, bytes: &mut [u8]) -> io::Result<()> {
        let nonce = self.nonce()?;
        self.key
            .open_in_place(nonce, Aad::empty(), bytes)
            .map_err(|_| invalid())?;
        Ok(())
    }

    fn seal(&mut self, data: &[u8], dst: &mut BytesMut) -> io::Result<()> {
        let start = dst.len();
        dst.extend_from_slice(data);
        let nonce = self.nonce()?;
        let tag = self
            .key
            .seal_in_place_separate_tag(nonce, Aad::empty(), &mut dst[start..])
            .map_err(|_| invalid())?;
        dst.extend_from_slice(tag.as_ref());
        Ok(())
    }

    fn frame(&mut self, data: &[u8], dst: &mut BytesMut) -> io::Result<()> {
        let [hi, lo] = (data.len() as u16).to_be_bytes();
        let mut padding = 0;
        match self.format {
            Format::V1 | Format::V2And3 => self.seal(&[hi, lo], dst)?,
            Format::V4And5 => {
                if self.counter == 0 {
                    let mut extra = [0];
                    random(&mut extra)?;
                    padding = 256 + usize::from(extra[0]);
                }
                let [a, b] = (padding as u16).to_be_bytes();
                self.seal(&[4, 0, 0, a, b, hi, lo], dst)?;
            }
        }
        let start = dst.len();
        dst.resize(start + padding, 0);
        if padding != 0 {
            random(&mut dst[start..])?;
        }
        self.seal(data, dst)?;
        interleave(&mut dst[start..], padding);
        Ok(())
    }
}

fn interleave(buf: &mut [u8], padding: usize) {
    let (pad, payload) = buf.split_at_mut(padding);
    for (a, b) in pad.iter_mut().step_by(2).zip(payload.iter_mut().step_by(2)) {
        std::mem::swap(a, b);
    }
}

struct Records {
    rx: Direction,
    body: Option<(usize, usize)>,
}

impl Encoder<&[u8]> for Direction {
    type Error = io::Error;
    fn encode(&mut self, data: &[u8], dst: &mut BytesMut) -> io::Result<()> {
        for chunk in data.chunks(MAX_DATA) {
            self.frame(chunk, dst)?;
        }
        Ok(())
    }
}

impl Decoder for Records {
    type Item = Bytes;
    type Error = io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> io::Result<Option<Bytes>> {
        if self.body.is_none() {
            let header = match self.rx.format {
                Format::V1 | Format::V2And3 => 2,
                Format::V4And5 => 7,
            };
            if src.len() < header + TAG {
                return Ok(None);
            }
            let mut raw = src.split_to(header + TAG);
            self.rx.open(&mut raw)?;
            let (padding, size) = match raw[..header] {
                [a, b] => (0, u16::from_be_bytes([a, b])),
                [4, 0, 0, a, b, c, d] => (u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d])),
                _ => return Err(invalid()),
            };
            if size == 0 && padding == 0 {
                return Ok(Some(Bytes::new()));
            }
            if size == 0 || usize::from(size) > MAX_DATA || usize::from(padding) > MAX_DATA {
                return Err(invalid());
            }
            self.body = Some((usize::from(padding), usize::from(size)));
        }
        let (padding, size) = self.body.unwrap();
        let needed = padding + size + TAG;
        if src.len() < needed {
            src.reserve(needed - src.len());
            return Ok(None);
        }
        self.body = None;
        let mut raw = src.split_to(needed);
        interleave(&mut raw, padding);
        let mut data = raw.split_off(padding);
        self.rx.open(&mut data)?;
        data.truncate(size);
        Ok(Some(data.freeze()))
    }

    fn decode_eof(&mut self, src: &mut BytesMut) -> io::Result<Option<Bytes>> {
        match self.decode(src)? {
            None if !src.is_empty() || self.body.is_some() => Err(invalid()),
            result => Ok(result),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbound::Connector;
    use serde_json::json;
    use xray_transport::{SystemDnsResolver, TransportDialer};

    fn fixture(port: u16, version: u8) -> serde_json::Value {
        json!({
            "name":"test","server":"127.0.0.1","port":port,"type":"snell",
            "psk":"fastway-loopback-sn","version":version
        })
    }

    #[test]
    fn snell_requires_explicit_supported_settings() {
        for change in [
            json!({"psk":null}),
            json!({"psk":""}),
            json!({"version":null}),
            json!({"version":0}),
            json!({"version":6}),
            json!({"network":"ws"}),
            json!({"tls":true}),
            json!({"obfs":"tls"}),
            json!({"reuse":true}),
            json!({"obfs-opts":{"mode":"tls"}}),
        ] {
            let mut candidate = fixture(1234, 4);
            candidate
                .as_object_mut()
                .unwrap()
                .extend(change.as_object().unwrap().clone());
            let candidate = serde_json::from_value::<Node>(candidate).unwrap();
            assert!(Connector::from_node(&candidate).is_err(), "{change}");
        }
    }

    // Independently encoded with Go's crypto/cipher and x/crypto/argon2.
    // Each reply carries a success byte and the first two target bytes.
    const SALT: &[u8; 16] = b"fake-reply-salt!";
    const V3: &[u8] = &[
        84, 120, 189, 178, 166, 203, 17, 31, 116, 28, 186, 163, 117, 129, 217, 160, 55, 32, 53,
        126, 8, 94, 215, 241, 240, 132, 163, 154, 92, 247, 218, 43, 130, 57, 25, 34, 112,
    ];
    const V4: &[u8] = &[
        80, 123, 47, 134, 117, 96, 49, 48, 138, 207, 112, 113, 167, 206, 27, 59, 184, 167, 131, 56,
        3, 146, 246, 53, 1, 8, 3, 215, 0, 126, 2, 94, 4, 241, 240, 132, 163, 154, 92, 247, 218, 43,
        130, 57, 25, 34, 112,
    ];

    #[tokio::test]
    async fn snell_connect_and_multiframe_transfer() -> Result<()> {
        use tokio::net::TcpListener;

        for (version, status) in [(2, V3), (3, V3), (4, V4), (5, V4)] {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let config: Node =
                serde_json::from_value(fixture(listener.local_addr()?.port(), version))?;
            let target = Destination::new("loop.test", 443)?;
            let data = (0..50_000).map(|n| n as u8).collect::<Vec<_>>();
            let peer = async {
                let (mut socket, _) = listener.accept().await?;
                let mut salt = [0; 16];
                socket.read_exact(&mut salt).await?;
                let format = if version <= 3 {
                    Format::V2And3
                } else {
                    Format::V4And5
                };
                let psk = config.psk.as_ref().unwrap();
                let rx = Direction::new(format, psk, &salt)?;
                let mut records = FramedRead::new(socket, Records { rx, body: None });
                let request = records.try_next().await?.unwrap();
                assert_eq!(request[0], 1);
                assert_eq!(request[1], if version == 2 { 5 } else { 1 });
                assert_eq!(&request[2..], b"\x00\x09loop.test\x01\xbb");
                let initial = records.try_next().await?.unwrap();
                assert_eq!(&initial[..], b"hello");
                records.get_mut().write_all(SALT).await?;
                for piece in status.chunks(3) {
                    records.get_mut().write_all(piece).await?;
                }
                let mut received = Vec::new();
                while let Some(bytes) = records.try_next().await? {
                    received.extend_from_slice(&bytes);
                }
                assert_eq!(received, data);
                Ok::<_, anyhow::Error>(())
            };
            let client = async {
                let dialer = Arc::new(TransportDialer::system()?);
                let mut stream = Connector::from_node(&config)?
                    .connect(&target, &dialer, &SystemDnsResolver)
                    .await?;
                stream.write_all(b"hello").await?;
                stream.flush().await?;
                let mut greeting = [0; 2];
                stream.read_exact(&mut greeting).await?;
                assert_eq!(&greeting, b"OK");
                stream.write_all(&data).await?;
                stream.shutdown().await?;
                Ok::<_, anyhow::Error>(())
            };
            tokio::time::timeout(std::time::Duration::from_secs(4), async {
                tokio::try_join!(client, peer)
            })
            .await??;
        }
        Ok(())
    }

    #[tokio::test]
    async fn snell_rejects_corrupt_or_denied_connections() -> Result<()> {
        use tokio::net::TcpListener;
        let config: Node = serde_json::from_value(fixture(1234, 4))?;
        let client = Client::new(&config)?;
        let mut denied = BytesMut::new();
        Direction::new(Format::V4And5, config.psk.as_ref().unwrap(), SALT)?
            .frame(&[2, 1, 0], &mut denied)?;
        let mut oversized = BytesMut::new();
        Direction::new(Format::V4And5, config.psk.as_ref().unwrap(), SALT)?
            .seal(&[4, 0, 0, 0, 0, 0xff, 0xff], &mut oversized)?;
        let mut bad_tag = V4.to_vec();
        *bad_tag.last_mut().unwrap() ^= 1;
        let mut bad_header = V4.to_vec();
        bad_header[0] ^= 1;
        for response in [
            &denied[..],
            &oversized,
            &bad_tag,
            &bad_header,
            &V4[..23],
            V3,
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let socket = TcpStream::connect(listener.local_addr()?).await?;
            let (mut peer, _) = listener.accept().await?;
            peer.write_all(SALT).await?;
            peer.write_all(response).await?;
            peer.shutdown().await?;
            let mut stream = client
                .connect(socket, &Destination::new("loop.test", 80)?)
                .await?;
            assert!(stream.read_u8().await.is_err());
        }
        Ok(())
    }
}
