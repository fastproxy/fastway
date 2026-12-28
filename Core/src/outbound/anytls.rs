//! https://github.com/anytls/anytls-go/blob/main/docs/protocol.md

use std::{
    collections::VecDeque,
    future::poll_fn,
    io::{self, ErrorKind},
    ops::RangeInclusive,
    pin::Pin,
    sync::{Arc, LazyLock, RwLock},
    task::{Context, Poll, ready},
    time::Duration,
};

use anyhow::{Context as _, Result, ensure};
use bytes::{Buf, BufMut, BytesMut};
use futures_util::Stream;
use md5::Md5;
use rand::Rng;
use rustls::RootCertStore;
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::client::TlsStream;
use tokio_util::codec::{FramedRead, LengthDelimitedCodec};
use xray_transport::{DnsResolver, TransportDialer};

use super::{BoxStream, Destination, Node, dial_direct, verified_tls};

const WASTE: u8 = 0;
const SYN: u8 = 1;
const PSH: u8 = 2;
const FIN: u8 = 3;
const SETTINGS: u8 = 4;
const ALERT: u8 = 5;
const UPDATE_PADDING: u8 = 6;
const SYNACK: u8 = 7;
const HEART_REQUEST: u8 = 8;
const HEART_RESPONSE: u8 = 9;
const SERVER_SETTINGS: u8 = 10;
const STREAM: u32 = 1;
const HEADER: usize = 7;

pub(crate) struct Client {
    address: Destination,
    tls: verified_tls::Client,
    password_hash: [u8; 32],
    padding: Arc<RwLock<Arc<Padding>>>,
}

impl Client {
    pub(super) fn new(node: &Node) -> Result<Self> {
        Self::with_roots(node, verified_tls::roots())
    }

    fn with_roots(node: &Node, roots: Arc<RootCertStore>) -> Result<Self> {
        ensure!(
            !node.skip_cert_verify,
            "AnyTLS requires certificate verification"
        );
        ensure!(
            node.reality_opts.is_none() && node.flow.as_deref().is_none_or(str::is_empty),
            "unsupported AnyTLS security settings"
        );
        let password = node
            .password
            .as_deref()
            .filter(|s| !s.is_empty())
            .context("AnyTLS password is missing")?;
        let address = Destination::new(&node.server, node.port)?;
        Ok(Self {
            address,
            tls: verified_tls::Client::new(node, roots)?,
            password_hash: Sha256::digest(password.as_bytes()).into(),
            padding: Arc::new(RwLock::new(DEFAULT_PADDING.clone())),
        })
    }

    pub(super) async fn connect(
        &self,
        destination: &Destination,
        dialer: &TransportDialer,
        resolver: &dyn DnsResolver,
    ) -> Result<BoxStream> {
        let socket = dial_direct(&self.address, dialer, resolver).await?;
        timeout(Duration::from_secs(8), async {
            open(
                self.tls.connect(socket).await?,
                destination,
                self.password_hash,
                Mode::Standard(self.padding.clone()),
            )
            .await
        })
        .await?
    }
}

pub(super) async fn open_private(
    tls: TlsStream<TcpStream>,
    destination: &Destination,
    password_hash: [u8; 32],
) -> Result<BoxStream> {
    open(tls, destination, password_hash, Mode::Private).await
}

enum Mode {
    Standard(Arc<RwLock<Arc<Padding>>>),
    Private,
}

async fn open(
    mut tls: TlsStream<TcpStream>,
    destination: &Destination,
    password_hash: [u8; 32],
    mode: Mode,
) -> Result<BoxStream> {
    let (padding, phase) = match &mode {
        Mode::Standard(next) => (next.read().unwrap().clone(), Phase::Opening),
        Mode::Private => (DEFAULT_PADDING.clone(), Phase::ConfirmV2),
    };
    let size = padding.auth_size();
    let mut auth = Vec::with_capacity(34 + size);
    auth.extend_from_slice(&password_hash);
    auth.put_u16(size as u16);
    auth.resize(34 + size, 0);
    tls.write_all(&auth).await?;

    let target = destination.ssr_target();
    let mut addr = vec![target.atyp()];
    addr.extend_from_slice(&target.addr_bytes());
    addr.put_u16(target.port());
    let mut first = BytesMut::new();
    frame(&mut first, SETTINGS, 0, padding.settings.as_bytes());
    frame(&mut first, SYN, STREAM, &[]);
    frame(&mut first, PSH, STREAM, &addr);
    let mut session = Session {
        tls: LengthDelimitedCodec::builder()
            .length_field_offset(5)
            .length_field_length(2)
            .length_adjustment(HEADER as isize)
            .num_skip(0)
            .new_read(tls),
        padding,
        mode,
        packet: 1,
        output: VecDeque::new(),
        input: BytesMut::new(),
        phase,
        heartbeat: false,
    };
    session.queue(first);
    session.flush().await?;
    poll_fn(|cx| session.poll_receive(cx)).await?;
    Ok(Box::new(session) as BoxStream)
}

fn frame(out: &mut BytesMut, cmd: u8, stream: u32, payload: &[u8]) {
    out.put_u8(cmd);
    out.put_u32(stream);
    out.put_u16(payload.len() as u16);
    out.extend_from_slice(payload);
}

static DEFAULT_PADDING: LazyLock<Arc<Padding>> = LazyLock::new(|| {
    Arc::new(
        Padding::parse(
            b"stop=8
0=30-30
1=100-400
2=400-500,c,500-1000,c,500-1000,c,500-1000,c,500-1000
3=9-9,500-1000
4=500-1000
5=500-1000
6=500-1000
7=500-1000",
        )
        .unwrap(),
    )
});

struct Padding {
    settings: String,
    packets: Vec<Vec<Option<RangeInclusive<usize>>>>,
}

impl Padding {
    fn parse(raw: &[u8]) -> Option<Self> {
        if raw.len() > 4096 {
            return None;
        }
        let mut lines = std::str::from_utf8(raw).ok()?.lines();
        let count: usize = lines.next()?.strip_prefix("stop=")?.parse().ok()?;
        if count > 32 {
            return None;
        }
        let mut packets = vec![Vec::new(); count];
        for line in lines {
            let (index, specification) = line.split_once('=')?;
            let index = index.parse::<usize>().ok()?;
            let packet = packets.get_mut(index)?;
            if !packet.is_empty() {
                return None;
            }
            let mut total = 0;
            for part in specification.split(',') {
                if packet.len() == 16 {
                    return None;
                }
                if part == "c" {
                    packet.push(None);
                    continue;
                }
                let (lo, hi) = part.split_once('-')?;
                let lo = lo.parse::<usize>().ok()?;
                let hi = hi.parse::<usize>().ok()?;
                if lo == 0 || hi < lo || hi > 8192 - total {
                    return None;
                }
                total += hi;
                packet.push(Some(lo..=hi));
            }
            if index == 0 && (packet.len() != 1 || total > 1024) {
                return None;
            }
        }
        let settings = format!(
            "v=2\nclient=fastway-core/{}\npadding-md5={:x}",
            env!("CARGO_PKG_VERSION"),
            Md5::digest(raw)
        );
        Some(Self { settings, packets })
    }

    fn auth_size(&self) -> usize {
        self.packets
            .first()
            .and_then(|p| p.first())
            .and_then(Option::as_ref)
            .map_or(0, |range| rand::rng().random_range(range.clone()))
    }
}

#[derive(PartialEq)]
enum Phase {
    ConfirmV2,
    Opening,
    Open,
    WriteClosed,
    ReadClosed,
    Closed,
}

impl Phase {
    fn can_receive(&self) -> bool {
        matches!(self, Self::Open | Self::WriteClosed)
    }

    fn can_send(&self) -> bool {
        matches!(self, Self::Open | Self::ReadClosed)
    }
}

struct Session {
    tls: FramedRead<TlsStream<TcpStream>, LengthDelimitedCodec>,
    padding: Arc<Padding>,
    mode: Mode,
    packet: usize,
    output: VecDeque<BytesMut>,
    input: BytesMut,
    phase: Phase,
    heartbeat: bool,
}

impl Session {
    fn queue(&mut self, mut bytes: BytesMut) {
        if let Some(parts) = self.padding.packets.get(self.packet) {
            self.packet += 1;
            for part in parts {
                let Some(range) = part else {
                    if bytes.is_empty() {
                        break;
                    }
                    continue;
                };
                let size = rand::rng().random_range(range.clone());
                if bytes.len() + HEADER <= size {
                    let n = size - bytes.len() - HEADER;
                    bytes.put_u8(WASTE);
                    bytes.put_u32(0);
                    bytes.put_u16(n as u16);
                    bytes.resize(size, 0);
                }
                if !bytes.is_empty() {
                    self.output.push_back(bytes.split_to(size.min(bytes.len())));
                }
            }
        }
        if !bytes.is_empty() {
            self.output.push_back(bytes);
        }
    }

    fn queue_frame(&mut self, cmd: u8, id: u32, data: &[u8]) {
        let mut bytes = BytesMut::with_capacity(HEADER + data.len());
        frame(&mut bytes, cmd, id, data);
        self.queue(bytes);
    }

    fn poll_receive(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        const FRAMES_PER_POLL: usize = 32;
        for _ in 0..FRAMES_PER_POLL {
            if self.heartbeat {
                ready!(Pin::new(&mut *self).poll_flush(cx))?;
                self.heartbeat = false;
            }
            let mut bytes =
                ready!(Pin::new(&mut self.tls).poll_next(cx)).ok_or(ErrorKind::UnexpectedEof)??;
            let cmd = bytes.get_u8();
            let id = bytes.get_u32();
            bytes.advance(2);
            match (cmd, id) {
                (SERVER_SETTINGS, 0) if self.phase == Phase::ConfirmV2 => {
                    if bytes.as_ref() != b"v=2" {
                        return Poll::Ready(Err(ErrorKind::InvalidData.into()));
                    }
                    self.phase = Phase::Opening;
                }
                (WASTE, _) | (SERVER_SETTINGS, 0) => {}
                (UPDATE_PADDING, 0) => {
                    if let Mode::Standard(next) = &self.mode
                        && let Some(padding) = Padding::parse(&bytes)
                    {
                        *next.write().unwrap() = Arc::new(padding);
                    }
                }
                (HEART_REQUEST, _) if bytes.is_empty() => {
                    self.queue_frame(HEART_RESPONSE, id, &[]);
                    self.heartbeat = true;
                }
                (HEART_RESPONSE, _) if bytes.is_empty() => {}
                (SYNACK, STREAM) if self.phase == Phase::Opening && bytes.is_empty() => {
                    self.phase = Phase::Open;
                    return Poll::Ready(Ok(()));
                }
                (PSH, STREAM) if self.phase.can_receive() => {
                    if !bytes.is_empty() {
                        self.input = bytes;
                        return Poll::Ready(Ok(()));
                    }
                }
                (FIN, STREAM) if self.phase.can_receive() && bytes.is_empty() => {
                    self.phase = match (&self.mode, &self.phase) {
                        (Mode::Private, Phase::Open) => Phase::ReadClosed,
                        _ => Phase::Closed,
                    };
                    return Poll::Ready(Ok(()));
                }
                (ALERT, _) | (SYNACK, STREAM) => {
                    return Poll::Ready(Err(ErrorKind::ConnectionRefused.into()));
                }
                _ => return Poll::Ready(Err(ErrorKind::InvalidData.into())),
            }
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

impl AsyncRead for Session {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() != 0 && self.input.is_empty() && self.phase.can_receive() {
            ready!(self.poll_receive(cx))?;
        }
        let n = buf.remaining().min(self.input.len());
        buf.put_slice(&self.input.split_to(n));
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Session {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        if !self.phase.can_send() {
            return Poll::Ready(Err(ErrorKind::BrokenPipe.into()));
        }
        if data.is_empty() {
            return Poll::Ready(Ok(0));
        }
        ready!(self.as_mut().poll_flush(cx))?;
        let n = data.len().min(16 * 1024 - HEADER);
        self.queue_frame(PSH, STREAM, &data[..n]);
        let _ = self.as_mut().poll_flush(cx)?;
        Poll::Ready(Ok(n))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let mut tls = Pin::new(this.tls.get_mut());
        while let Some(bytes) = this.output.front_mut() {
            let n = ready!(tls.as_mut().poll_write(cx, bytes))?;
            if n == 0 {
                return Poll::Ready(Err(ErrorKind::WriteZero.into()));
            }
            bytes.advance(n);
            if bytes.is_empty() {
                this.output.pop_front();
            }
        }
        tls.poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.phase.can_send() {
            self.phase = match (&self.mode, &self.phase) {
                (Mode::Private, Phase::Open) => Phase::WriteClosed,
                _ => Phase::Closed,
            };
            self.queue_frame(FIN, STREAM, &[]);
        }
        ready!(self.as_mut().poll_flush(cx))?;
        Pin::new(self.tls.get_mut()).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbound::Connector;
    use rustls::{ServerConfig, crypto::ring, pki_types::PrivatePkcs8KeyDer};
    use serde_json::json;
    use tokio::{io::AsyncReadExt, net::TcpListener};
    use tokio_rustls::{TlsAcceptor, server};
    use xray_transport::SystemDnsResolver;

    fn fixture(port: u16) -> serde_json::Value {
        json!({
            "name": "test", "type": "anytls", "server": "127.0.0.1", "port": port,
            "password": "test password", "sni": "proxy.test", "alpn": ["h2", "http/1.1"]
        })
    }

    #[test]
    fn rejects_invalid_or_insecure_nodes() {
        let node = serde_json::from_value(fixture(443)).unwrap();
        assert!(matches!(
            Connector::from_node(&node),
            Ok(Connector::AnyTls(_))
        ));
        for (field, value) in [
            ("password", json!(null)),
            ("password", json!("")),
            ("network", json!("ws")),
            ("skip-cert-verify", json!(true)),
            ("sni", json!("invalid name")),
            ("alpn", json!([""])),
            ("alpn", json!(["x".repeat(256)])),
            ("reality-opts", json!({"public-key":"test"})),
        ] {
            let mut node = fixture(443);
            node[field] = value;
            assert!(
                Connector::from_node(&serde_json::from_value(node).unwrap()).is_err(),
                "{field}"
            );
        }
    }

    fn test_tls() -> Result<(TlsAcceptor, Arc<RootCertStore>)> {
        let key = rcgen::generate_simple_self_signed(vec!["proxy.test".into()])?;
        let mut roots = RootCertStore::empty();
        roots.add(key.cert.der().clone())?;
        let mut server = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(
                vec![key.cert.der().clone()],
                PrivatePkcs8KeyDer::from(key.signing_key.serialize_der()).into(),
            )?;
        server.alpn_protocols = vec![b"h2".to_vec()];
        Ok((TlsAcceptor::from(Arc::new(server)), Arc::new(roots)))
    }

    async fn next_frame(tls: &mut server::TlsStream<TcpStream>) -> Result<(u8, u32, Vec<u8>)> {
        loop {
            let command = tls.read_u8().await?;
            let id = tls.read_u32().await?;
            let mut data = vec![0; tls.read_u16().await? as usize];
            tls.read_exact(&mut data).await?;
            if command != 0 {
                return Ok((command, id, data));
            }
        }
    }

    async fn handshake(
        listener: &TcpListener,
        acceptor: &TlsAcceptor,
        padding: u16,
    ) -> Result<server::TlsStream<TcpStream>> {
        let mut tls = acceptor.accept(listener.accept().await?.0).await?;
        assert_eq!(tls.get_ref().1.server_name(), Some("proxy.test"));
        assert_eq!(tls.get_ref().1.alpn_protocol(), Some(b"h2".as_slice()));
        let mut digest = [0; 32];
        tls.read_exact(&mut digest).await?;
        assert_eq!(&digest[..], &Sha256::digest(b"test password")[..]);
        assert_eq!(tls.read_u16().await?, padding);
        tls.read_exact(&mut vec![0; usize::from(padding)]).await?;
        let (cmd, id, settings) = next_frame(&mut tls).await?;
        assert_eq!((cmd, id), (4, 0));
        let settings = String::from_utf8(settings)?;
        assert!(settings.lines().any(|s| s == "v=2"));
        assert!(
            settings
                .lines()
                .any(|s| s.starts_with("client=fastway-core/"))
        );
        assert!(settings.lines().any(|s| s.starts_with("padding-md5=")));
        assert_eq!(next_frame(&mut tls).await?, (1, 1, vec![]));
        assert_eq!(
            next_frame(&mut tls).await?,
            (2, 1, b"\x03\x0btarget.test\x01\xbb".to_vec())
        );
        Ok(tls)
    }

    async fn connect(connector: &Connector) -> Result<BoxStream> {
        connector
            .connect(
                &Destination::new("target.test", 443)?,
                &Arc::new(TransportDialer::system()?),
                &SystemDnsResolver,
            )
            .await
    }

    #[tokio::test]
    async fn verified_tls_authenticates_and_relays_both_directions() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let node: Node = serde_json::from_value(fixture(listener.local_addr()?.port()))?;
        let (acceptor, roots) = test_tls()?;
        let client = Connector::AnyTls(Client::with_roots(&node, roots)?);
        let upload = vec![0xa5; 120_000];
        let download = vec![0x5a; 65_535];
        let peer = async {
            let mut tls = handshake(&listener, &acceptor, 30).await?;
            tls.write_all(b"\x0a\0\0\0\0\0\x03v=2\x08\0\0\0\x05\0\0")
                .await?;
            assert_eq!(next_frame(&mut tls).await?, (9, 5, vec![]));
            tls.write_all(b"\x07\0").await?;
            tls.write_all(b"\0\0\x01\0\0").await?;
            let mut received = vec![];
            while received.len() < upload.len() {
                let (cmd, id, bytes) = next_frame(&mut tls).await?;
                assert_eq!((cmd, id), (2, 1));
                received.extend(bytes);
            }
            assert_eq!(received, upload);
            tls.write_all(b"\0\0\0\0\0\0\x03pad\x02\0\0\0\x01\xff\xff")
                .await?;
            tls.write_all(&download).await?;
            tls.write_all(b"\x03\0\0\0\x01\0\0").await?;
            Ok::<_, anyhow::Error>(())
        };
        let user = async {
            let mut stream = connect(&client).await?;
            stream.write_all(&upload).await?;
            stream.flush().await?;
            let mut response = vec![];
            stream.read_to_end(&mut response).await?;
            assert_eq!(response, download);
            assert!(stream.write_all(b"after FIN").await.is_err());
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(5), async {
            tokio::try_join!(peer, user)
        })
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn honors_padding_updates_and_rejects_denials_before_sending_data() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let node: Node = serde_json::from_value(fixture(listener.local_addr()?.port()))?;
        let (acceptor, roots) = test_tls()?;
        let client = Connector::AnyTls(Client::with_roots(&node, roots)?);
        let peer = async {
            let mut tls = handshake(&listener, &acceptor, 30).await?;
            tls.write_all(b"\x06\0\0\0\0\0\x0cstop=1\n0=5-5\x07\0\0\0\x01\0\x03bad")
                .await?;
            let mut tls = handshake(&listener, &acceptor, 5).await?;
            tls.write_all(b"\x05\0\0\0\0\0\x03bad").await?;
            Ok::<_, anyhow::Error>(())
        };
        let user = async {
            for _ in 0..2 {
                let err = connect(&client).await.err().expect("rejected handshake");
                assert_eq!(
                    err.downcast_ref::<io::Error>().unwrap().kind(),
                    ErrorKind::ConnectionRefused
                );
            }
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(5), async {
            tokio::try_join!(peer, user)
        })
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn untrusted_tls_fails_before_authentication() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let node: Node = serde_json::from_value(fixture(listener.local_addr()?.port()))?;
        let (acceptor, _) = test_tls()?;
        let connector = Connector::from_node(&node)?;
        let peer = async {
            assert!(acceptor.accept(listener.accept().await?.0).await.is_err());
            Ok::<_, anyhow::Error>(())
        };
        let (result, peer_result) = tokio::join!(connect(&connector), peer);
        peer_result?;
        assert!(result.is_err());
        Ok(())
    }
}
