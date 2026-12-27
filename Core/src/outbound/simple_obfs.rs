use std::{io, net::IpAddr, time::Duration};

use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::{Buf, BufMut, Bytes, BytesMut};
use futures_util::{StreamExt, TryStreamExt, stream};
use rand::Rng;
use tokio::{io::AsyncWriteExt, net::TcpStream, time::timeout};
use tokio_util::{
    codec::{Decoder, Encoder, FramedRead, FramedWrite},
    io::{SinkWriter, StreamReader},
};
use xray_proxy::shadowsocks::{ClientStream, Method};

use super::{BoxStream, Destination, Node};

// simple-obfs carries an encrypted stream in HTTP or TLS-shaped records.
// https://github.com/shadowsocks/simple-obfs
const RECORD: usize = 16 * 1024;
const HTTP_LIMIT: usize = 8192;

pub struct Client {
    method: Method,
    mode: Mode,
}

#[derive(Clone)]
pub(super) enum Mode {
    Http { host: String, uri: String },
    Tls { host: String },
}

impl Client {
    pub(super) fn new(node: &Node) -> Result<Self> {
        let opts = node
            .plugin_opts
            .as_deref()
            .context("missing simple-obfs options")?;
        let mode = Mode::new(node, opts)?;
        let method = Method::new(
            node.cipher
                .as_deref()
                .context("missing Shadowsocks cipher")?,
            node.password
                .as_deref()
                .context("missing Shadowsocks password")?,
        )
        .map_err(|_| anyhow!("invalid Shadowsocks cipher or credentials"))?;
        Ok(Self { method, mode })
    }

    pub(super) async fn connect(
        &self,
        socket: TcpStream,
        destination: &Destination,
    ) -> Result<BoxStream> {
        let mut stream = ClientStream::new(
            self.mode.wrap(socket),
            &self.method,
            &destination.xray_target(),
        )?;
        stream.flush().await?;
        Ok(Box::new(stream))
    }
}

impl Mode {
    pub(super) fn new(node: &Node, opts: &crate::config::PluginOptions) -> Result<Self> {
        ensure!(
            matches!(node.network.as_deref(), None | Some("tcp" | "raw"))
                && !node.tls
                && node.servername.is_none()
                && node.reality_opts.is_none()
                && node.alpn.is_none()
                && node.client_fingerprint.is_none()
                && node.http_opts.is_none()
                && node.ws_opts.is_none()
                && node.grpc_opts.is_none()
                && node.xhttp_opts.is_none()
                && node.httpupgrade_opts.is_none()
                && node.flow.is_none()
                && node.protocol.is_none()
                && node.protocol_param.is_none()
                && node.obfs_param.is_none()
                && !node
                    .extra
                    .keys()
                    .any(|k| matches!(k.as_str(), "mux" | "obfs-host" | "obfs-uri"))
                && !opts.tls
                && !opts.skip_cert_verify
                && !opts.mux
                && opts.headers.is_empty()
                && opts.path.is_none()
                && opts.unsupported.is_empty(),
            "conflicting simple-obfs settings"
        );
        let name = opts.host.as_deref().unwrap_or(&node.server);
        let mut host = Destination::new(name, node.port)?;
        ensure!(
            name.eq_ignore_ascii_case(&host.host)
                || matches!(host.ip, Some(IpAddr::V6(_))) && name == format!("[{}]", host.host),
            "invalid simple-obfs host"
        );
        ensure!(
            rustls::pki_types::ServerName::try_from(host.host.as_str()).is_ok(),
            "invalid simple-obfs host"
        );
        let mode = match opts.mode.as_deref() {
            Some("http") => {
                let uri = opts.uri.as_deref().unwrap_or("/");
                ensure!(
                    uri.starts_with('/')
                        && uri.len() <= 2048
                        && uri.bytes().all(|b| b.is_ascii_graphic() && b != b'#')
                        && uri.parse::<http::uri::PathAndQuery>().is_ok(),
                    "invalid simple-obfs URI"
                );
                if matches!(host.ip, Some(IpAddr::V6(_))) {
                    host.host = format!("[{}]", host.host);
                }
                if node.port != 80 {
                    host.host.push_str(&format!(":{}", node.port));
                }
                Mode::Http {
                    host: host.host,
                    uri: uri.to_owned(),
                }
            }
            Some("tls") if opts.uri.is_none() => Mode::Tls { host: host.host },
            _ => bail!("invalid simple-obfs mode or URI"),
        };
        Ok(mode)
    }

    pub(super) fn wrap(&self, socket: TcpStream) -> BoxStream {
        let (reader, writer) = socket.into_split();
        let reply = match self {
            Mode::Http { .. } => Reply::Http,
            Mode::Tls { .. } => Reply::Hello,
        };
        let mut records = FramedRead::new(reader, reply);
        let payload = stream::once(async move {
            let first = timeout(Duration::from_secs(30), records.try_next())
                .await??
                .ok_or_else(invalid)?;
            Ok::<_, io::Error>(stream::iter([Ok(first)]).chain(records))
        })
        .try_flatten();
        let reader = StreamReader::new(Box::pin(payload));
        let writer = SinkWriter::new(FramedWrite::new(
            writer,
            Request {
                mode: self.clone(),
                first: true,
            },
        ));
        Box::new(tokio::io::join(reader, writer))
    }
}

struct Request {
    mode: Mode,
    first: bool,
}

impl Encoder<&[u8]> for Request {
    type Error = io::Error;
    fn encode(&mut self, data: &[u8], dst: &mut BytesMut) -> io::Result<()> {
        for chunk in data.chunks(RECORD) {
            match &self.mode {
                Mode::Http { host, uri } => {
                    if self.first {
                        let key = STANDARD.encode(rand::random::<[u8; 16]>());
                        let header = format!(
                            "GET {uri} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nContent-Length: {}\r\n\r\n",
                            chunk.len()
                        );
                        dst.extend_from_slice(header.as_bytes());
                    }
                    dst.extend_from_slice(chunk);
                }
                Mode::Tls { host } if self.first => hello(dst, host, chunk),
                Mode::Tls { .. } => {
                    dst.extend_from_slice(&[23, 3, 3]);
                    dst.put_u16(chunk.len() as u16);
                    dst.extend_from_slice(chunk);
                }
            }
            self.first = false;
        }
        Ok(())
    }
}

// The server looks for the ticket at a fixed offset following 28 suite IDs.
// The ticket contains the encrypted Shadowsocks request.
fn hello(dst: &mut BytesMut, host: &str, ticket: &[u8]) {
    let start = dst.len();
    dst.extend_from_slice(&[22, 3, 1, 0, 0, 1, 0, 0, 0, 3, 3]);
    let mut random = [0u8; 65];
    rand::rng().fill(&mut random[..]);
    random[32] = 32;
    dst.extend_from_slice(&random);
    dst.put_u16(56);
    for id in [
        0xc02f, 0xc030, 0xc02b, 0xc02c, 0xcca8, 0xcca9, 0xccaa, 0x009e, 0x009f, 0x009c, 0x009d,
        0xc023, 0xc024, 0xc027, 0xc028, 0xc009, 0xc00a, 0xc013, 0xc014, 0x0067, 0x006b, 0x0033,
        0x0039, 0x003c, 0x003d, 0x002f, 0x0035, 0x00ff,
    ] {
        dst.put_u16(id);
    }
    dst.extend_from_slice(&[1, 0]);
    let ext = dst.len();
    dst.put_u16(0);
    dst.put_u16(35);
    dst.put_u16(ticket.len() as u16);
    dst.extend_from_slice(ticket);
    dst.put_u16(0);
    let n = host.len() as u16;
    dst.put_u16(n + 5);
    dst.put_u16(n + 3);
    dst.put_u8(0);
    dst.put_u16(n);
    dst.extend_from_slice(host.as_bytes());
    for (kind, content) in [
        (10, &[0, 6, 0, 29, 0, 23, 0, 24][..]),
        (11, &[1, 0]),
        (13, &[0, 10, 4, 3, 8, 4, 8, 5, 4, 1, 5, 1]),
        (23, &[]),
        (21, &[0; 24]),
    ] {
        dst.put_u16(kind);
        dst.put_u16(content.len() as u16);
        dst.extend_from_slice(content);
    }
    for (offset, length) in [
        (start + 3, dst.len() - start - 5),
        (start + 7, dst.len() - start - 9),
        (ext, dst.len() - ext - 2),
    ] {
        dst[offset..offset + 2].copy_from_slice(&(length as u16).to_be_bytes());
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid simple-obfs response")
}

enum Reply {
    Http,
    Raw,
    Hello,
    FirstRecord,
    Data,
}

impl Decoder for Reply {
    type Item = Bytes;
    type Error = io::Error;
    fn decode(&mut self, src: &mut BytesMut) -> io::Result<Option<Bytes>> {
        match self {
            Self::Http => {
                let mut headers = [httparse::EMPTY_HEADER; 32];
                let mut response = httparse::Response::new(&mut headers);
                let status = response
                    .parse(&src[..src.len().min(HTTP_LIMIT)])
                    .map_err(|_| invalid())?;
                let httparse::Status::Complete(length) = status else {
                    return if src.len() >= HTTP_LIMIT {
                        Err(invalid())
                    } else {
                        Ok(None)
                    };
                };
                if response.code != Some(101)
                    || response.version != Some(1)
                    || !response.headers.iter().any(|h| {
                        h.name.eq_ignore_ascii_case("upgrade")
                            && h.value.eq_ignore_ascii_case(b"websocket")
                    })
                {
                    return Err(invalid());
                }
                src.advance(length);
                *self = Self::Raw;
            }
            Self::Hello => {
                if src.len() < 102 {
                    return Ok(None);
                }
                if !matches!(src[..6], [22, 3, 1 | 3, 0, 91, 2])
                    || src[96..102] != [20, 3, 3, 0, 1, 1]
                {
                    return Err(invalid());
                }
                src.advance(102);
                *self = Self::FirstRecord;
            }
            _ => {}
        }
        if matches!(self, Self::Raw) {
            return Ok((!src.is_empty()).then(|| src.split().freeze()));
        }
        if src.len() < 5 {
            return Ok(None);
        }
        let kind = if matches!(self, Self::FirstRecord) {
            22
        } else {
            23
        };
        let length = usize::from(u16::from_be_bytes([src[3], src[4]]));
        if src[..3] != [kind, 3, 3] || !(1..=RECORD + 2048).contains(&length) {
            return Err(invalid());
        }
        if src.len() < 5 + length {
            return Ok(None);
        }
        src.advance(5);
        *self = Self::Data;
        Ok(Some(src.split_to(length).freeze()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbound::Connector;
    use serde_json::json;
    use std::sync::Arc;
    use tokio::io::AsyncReadExt;
    use xray_transport::{SystemDnsResolver, TransportDialer};

    fn fixture(port: u16, mode: &str) -> serde_json::Value {
        json!({
            "name":"obfs","type":"ss","server":"127.0.0.1","port":port,
            "password":"loopback-only","cipher":"aes-128-gcm",
            "plugin":"obfs","plugin-opts":{"host":"proxy.test","mode":mode}
        })
    }

    #[test]
    fn rejects_conflicting_or_unsafe_options() {
        for change in [
            json!({"tls":true}),
            json!({"servername":"a.test"}),
            json!({"network":"ws"}),
            json!({"plugin-opts":{"mode":"tls","mux":true}}),
            json!({"plugin-opts":{"mode":"tls","uri":"/"}}),
            json!({"plugin-opts":{"mode":"http","tls":true}}),
            json!({"plugin-opts":{"mode":"http","skip-cert-verify":true}}),
            json!({"plugin-opts":{"mode":"http","host":"foo.test\r\nBad: value"}}),
            json!({"plugin-opts":{"mode":"http","uri":"/\r\nBad: value"}}),
            json!({"plugin-opts":{"mode":"http","uri":"http://other.test/"}}),
            json!({"plugin-opts":{"mode":"http","unknown":true}}),
            json!({"plugin-opts":{"mode":"other"}}),
        ] {
            let mut value = fixture(443, "tls");
            value
                .as_object_mut()
                .unwrap()
                .extend(change.as_object().unwrap().clone());
            let node: Node = serde_json::from_value(value).unwrap();
            assert!(Connector::from_node(&node).is_err(), "{change}");
        }
    }

    // go-shadowsocks2 v0.1.5 AES-128-GCM response for the synthetic fixture.
    const PONG: &[u8] = &[
        213, 54, 132, 100, 105, 250, 137, 207, 17, 247, 238, 88, 229, 23, 4, 35, 218, 136, 170, 33,
        244, 89, 39, 238, 3, 244, 97, 170, 35, 249, 169, 147, 92, 179, 214, 58, 232, 203, 43, 248,
        218, 159, 84, 2, 245, 1, 18, 96, 62, 131, 114, 181, 15, 182,
    ];

    #[tokio::test]
    async fn plugin_preserves_encrypted_payloads_and_split_replies() -> Result<()> {
        for mode in ["http", "tls"] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let port = listener.local_addr()?.port();
            let mut value = fixture(port, mode);
            if mode == "http" {
                value["plugin-opts"]["uri"] = json!("/tunnel?q=abc");
            }
            let node: Node = serde_json::from_value(value)?;
            let target = Destination::new("loop.test", 443)?;
            let dialer = Arc::new(TransportDialer::system()?);
            let mut client = Connector::from_node(&node)?
                .connect(&target, &dialer, &SystemDnsResolver)
                .await?;
            let (mut peer, _) = listener.accept().await?;
            client.write_all(b"PING").await?;
            client.shutdown().await?;
            let mut request = Vec::new();
            peer.read_to_end(&mut request).await?;
            for clear in [b"loop.test".as_slice(), b"loopback-only", b"PING"] {
                assert!(!request.windows(clear.len()).any(|w| w == clear));
            }
            let mut response = Vec::new();
            if mode == "http" {
                let prefix = format!("GET /tunnel?q=abc HTTP/1.1\r\nHost: proxy.test:{port}\r\n");
                assert!(request.starts_with(prefix.as_bytes()));
                response.extend_from_slice(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n");
            } else {
                assert_eq!(&request[..3], &[22, 3, 1]);
                let after_hello = 5 + usize::from(u16::from_be_bytes([request[3], request[4]]));
                assert_eq!(&request[138..140], &[0, 35]);
                assert!(
                    request[..after_hello]
                        .windows(10)
                        .any(|w| w == b"proxy.test")
                );
                assert_eq!(&request[after_hello..][..3], &[23, 3, 3]);
                response.extend_from_slice(&[22, 3, 1, 0, 91, 2]);
                response.resize(96, 0);
                response.extend_from_slice(&[20, 3, 3, 0, 1, 1, 22, 3, 3, 0, 10]);
                response.extend_from_slice(&PONG[..10]);
                response.extend_from_slice(&[23, 3, 3, 0, 44]);
            }
            response.extend_from_slice(if mode == "tls" { &PONG[10..] } else { PONG });
            for piece in response.chunks(3) {
                peer.write_all(piece).await?;
            }
            peer.shutdown().await?;
            let mut bytes = [0; 4];
            client.read_exact(&mut bytes).await?;
            assert_eq!(&bytes, b"PONG");
        }
        Ok(())
    }

    #[test]
    fn rejects_invalid_or_unbounded_responses() {
        assert!(
            Reply::Http
                .decode(&mut BytesMut::from(&b"HTTP/1.1 200 OK\r\n\r\n"[..]))
                .is_err()
        );
        assert!(
            Reply::Http
                .decode(&mut BytesMut::from(&vec![b'A'; HTTP_LIMIT][..]))
                .is_err()
        );
        assert!(Reply::Hello.decode(&mut BytesMut::zeroed(102)).is_err());
        assert!(
            Reply::Data
                .decode(&mut BytesMut::from(&[23, 3, 3, 255, 255][..]))
                .is_err()
        );
    }
}
