use std::{
    io,
    net::IpAddr,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    task::{Context as TaskContext, Poll},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde_json::{Value, json};
use ssr_client_rs::{
    config::SsrClientConfig,
    crypto::{CipherType, ObfsType, ProtocolType, TargetAddr as SsrTarget},
    local::SsrClient,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::TcpStream,
    sync::{OwnedSemaphorePermit, Semaphore},
    time::{Instant, Sleep, sleep, timeout},
};
use xray_core_rs::{OutboundRouter, TcpOutbound, open_tcp_stream_with_resolver_and_dialer};
use xray_proxy::vless::{VlessCommand, VlessRequest, VlessResponseStream, encode_request_header};
use xray_routing::{Network, Target, TargetAddr};
use xray_transport::{BoxedTransportStream, DnsResolver, TransportDialer};

use crate::config::Node;

pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin + std::any::Any {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin + 'static> Stream for T {}

impl dyn Stream {
    pub fn h2_reused(&self) -> bool {
        (self as &dyn std::any::Any)
            .downcast_ref::<mtls::multiplex::Tunnel>()
            .is_some_and(|t| t.reused)
    }

    pub fn private_multiplexed(&self) -> bool {
        let stream = self as &dyn std::any::Any;
        stream.is::<mtls::multiplex::Tunnel>()
            || stream.is::<xray_transport::hysteria::HysteriaTcpStream>()
    }

    #[cfg(target_os = "linux")]
    pub fn raw_tcp(&self) -> Option<&TcpStream> {
        (self as &dyn std::any::Any).downcast_ref()
    }
}

pub type BoxStream = Box<dyn Stream>;

#[derive(Clone)]
pub struct Destination {
    pub host: String,
    pub port: u16,
    pub ip: Option<IpAddr>,
    pub(crate) canonical_host: bool,
}

impl Destination {
    pub fn new(host: &str, port: u16) -> Result<Self> {
        let original = host;
        let host = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .trim_end_matches('.');
        ensure!(
            port != 0 && !host.is_empty() && host.len() <= 253,
            "invalid destination"
        );
        let ip = host.parse().ok();
        if ip.is_none() {
            ensure!(
                host.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)),
                "invalid domain name"
            );
        }
        Ok(Self {
            host: host.to_ascii_lowercase(),
            canonical_host: original.strip_suffix('.').unwrap_or(original) == host,
            port,
            ip,
        })
    }

    fn xray_target(&self) -> Target {
        Target::new(
            self.ip
                .map(TargetAddr::Ip)
                .unwrap_or_else(|| TargetAddr::Domain(self.host.clone())),
            self.port,
            Network::Tcp,
        )
    }

    fn ssr_target(&self) -> SsrTarget {
        match self.ip {
            Some(IpAddr::V4(ip)) => SsrTarget::IPv4(ip.octets(), self.port),
            Some(IpAddr::V6(ip)) => SsrTarget::IPv6(ip.octets(), self.port),
            None => SsrTarget::Domain(self.host.as_str().into(), self.port),
        }
    }
}

mod anytls;
mod h2_connect;
mod h3_connect;
mod hysteria;
mod hysteria2;
mod mieru;
mod mtls;
mod naive;
mod quic;
mod simple_obfs;
mod snell;
mod socks4;
mod ssh;
mod tuic;
mod verified_tls;
pub(crate) use mtls::{Failure as MtlsFailure, PrivatePeers};

pub enum Connector {
    AnyTls(anytls::Client),
    H2Connect(h2_connect::Client),
    H3Connect(h3_connect::Client),
    Hysteria(hysteria::Client),
    Tuic(tuic::Client),
    PooledXray(XrayPool),
    FastwayMtls(mtls::Client),
    PrivateHy2(Box<mtls::hysteria2::Client>),
    Xray(Box<TcpOutbound>),
    Mux(Arc<MuxConnector>),
    Ssr(SsrClient, Destination),
    SimpleObfs(simple_obfs::Client, Destination),
    Mieru(mieru::Client, Destination),
    Snell(snell::Client, Destination),
    Socks4(socks4::Client, Destination),
    Ssh(ssh::Client, Destination),
    VlessTcp {
        address: Destination,
        id: uuid::Uuid,
    },
}

impl Connector {
    pub fn from_node(node: &Node) -> Result<Self> {
        let server = Destination::new(&node.server, node.port)?;
        ensure!(!node.name.is_empty(), "node name is missing");
        transport::validate_options(node)?;
        match node.kind.as_str() {
            "hysteria" => {
                ensure!(no_transport_options(node), "unexpected Hysteria options");
                return hysteria::Client::new(node).map(Self::Hysteria);
            }
            "hysteria2" => {
                ensure!(no_transport_options(node), "unexpected Hysteria 2 options");
                return Self::pooled_xray(hysteria2::definition(node)?);
            }
            "tuic" => {
                ensure!(no_transport_options(node), "unexpected TUIC options");
                return tuic::Client::new(node).map(Self::Tuic);
            }
            "ss" if node.plugin.as_deref() == Some("obfs") => {
                return Ok(Self::SimpleObfs(simple_obfs::Client::new(node)?, server));
            }
            "mieru" => return Ok(Self::Mieru(mieru::Client::new(node)?, server)),
            "socks4" | "socks4a" => return Ok(Self::Socks4(socks4::Client::new(node)?, server)),
            "ssh" => return Ok(Self::Ssh(ssh::Client::new(node)?, server)),
            "snell" => {
                ensure!(
                    raw_tcp(node) && node.alpn.is_none() && node.servername.is_none(),
                    "unsupported Snell transport"
                );
                return Ok(Self::Snell(snell::Client::new(node)?, server));
            }
            "trust-tunnel" | "naive" if node.h3 => {
                return h3_connect::Client::new(node).map(Self::H3Connect);
            }
            "masque" => return h3_connect::Client::new(node).map(Self::H3Connect),
            "h2-connect" | "trust-tunnel" | "naive" => {
                return h2_connect::Client::new(node).map(Self::H2Connect);
            }
            "anytls" => {
                ensure!(raw_tcp(node), "unsupported AnyTLS transport");
                return anytls::Client::new(node).map(Self::AnyTls);
            }
            _ => {}
        }
        if node.uses_local_identity() {
            ensure!(
                no_transport_options(node) && node.alpn.is_none(),
                "unexpected private transport options"
            );
            let connector = if node.private_hysteria2() {
                mtls::hysteria2::Client::load(node).map(|client| Self::PrivateHy2(Box::new(client)))
            } else {
                mtls::Client::load(node).map(Self::FastwayMtls)
            };
            return connector.map_err(|_| anyhow!("invalid Fastway mTLS endpoint or identity"));
        }
        // Classic Shadowsocks stream methods use SSR's origin/plain wire format.
        if node.kind == "ssr"
            || node.kind == "ss"
                && matches!(
                    node.cipher.as_deref(),
                    Some(
                        "aes-128-cfb"
                            | "aes-192-cfb"
                            | "aes-256-cfb"
                            | "aes-128-ctr"
                            | "aes-192-ctr"
                            | "aes-256-ctr"
                            | "chacha20"
                            | "chacha20-ietf"
                            | "salsa20"
                            | "rc4-md5"
                    )
                )
        {
            ensure!(
                raw_tcp(node) && !node.tls && node.reality_opts.is_none() && node.alpn.is_none(),
                "unsupported SSR transport"
            );
            let config = SsrClientConfig {
                server: node.server.clone(),
                server_port: node.port,
                password: node
                    .password
                    .clone()
                    .filter(|s| !s.is_empty())
                    .context("missing proxy password")?,
                method: CipherType::from_name(
                    node.cipher.as_deref().context("SSR cipher is missing")?,
                )?,
                protocol: ProtocolType::from_name(node.protocol.as_deref().unwrap_or("origin"))?,
                protocol_param: node.protocol_param.clone().unwrap_or_default(),
                obfs: ObfsType::from_name(node.obfs.as_deref().unwrap_or("plain"))?,
                obfs_param: node.obfs_param.clone().unwrap_or_default(),
                ..Default::default()
            };
            return Ok(Self::Ssr(SsrClient::new(config), server));
        }
        if node.kind == "vless"
            && raw_tcp(node)
            && !node.tls
            && node.reality_opts.is_none()
            && matches!(node.encryption.as_deref(), None | Some("none"))
        {
            ensure!(
                node.alpn.as_ref().is_none_or(Vec::is_empty),
                "ALPN requires TLS"
            );
            ensure!(
                node.flow.as_deref().is_none_or(str::is_empty),
                "Vision requires TLS or Reality"
            );
            return Ok(Self::VlessTcp {
                address: server,
                id: node
                    .uuid
                    .as_deref()
                    .context("VLESS UUID is missing")?
                    .parse()?,
            });
        }
        let definition = node_definition(node)?;
        if matches!(
            node.network.as_deref(),
            Some("grpc" | "xhttp" | "splithttp")
        ) || node.kind == "https"
            || node.kind == "http" && node.tls
        {
            return Self::pooled_xray(definition);
        }
        let outbound = xray_outbound(definition)?;
        Ok(Self::Xray(Box::new(outbound)))
    }

    fn pooled_xray(definition: Value) -> Result<Self> {
        let config = xray_config(definition)?;
        select_xray(config.clone())?;
        Ok(Self::PooledXray(XrayPool {
            config,
            current: Default::default(),
        }))
    }

    pub async fn connect(
        &self,
        destination: &Destination,
        dialer: &Arc<TransportDialer>,
        resolver: &dyn DnsResolver,
    ) -> Result<BoxStream> {
        let stream: BoxStream = match self {
            Self::PrivateHy2(client) => {
                return Ok(client.connect(destination, dialer, &mut false).await?);
            }
            Self::FastwayMtls(client) => {
                return Ok(client
                    .connect(destination, dialer, resolver, None, &mut false)
                    .await?);
            }
            Self::Mux(pool) => return pool.connect(destination, dialer, resolver).await,
            Self::AnyTls(client) => return client.connect(destination, dialer, resolver).await,
            Self::H2Connect(client) => return client.connect(destination, dialer, resolver).await,
            Self::H3Connect(client) => return client.connect(destination, dialer, resolver).await,
            Self::Hysteria(client) => {
                return timeout(
                    Duration::from_secs(8),
                    client.connect(destination, dialer, resolver),
                )
                .await?;
            }
            Self::Tuic(client) => {
                return timeout(
                    Duration::from_secs(8),
                    client.connect(destination, dialer, resolver),
                )
                .await?;
            }
            Self::PooledXray(pool) => {
                let session = pool.session(dialer)?;
                let inner = open_tcp_stream_with_resolver_and_dialer(
                    &session.outbound,
                    &destination.xray_target(),
                    resolver,
                    dialer,
                )
                .await?;
                Box::new(SessionStream {
                    inner,
                    _session: session,
                })
            }
            Self::Xray(outbound) => Box::new(
                open_tcp_stream_with_resolver_and_dialer(
                    outbound,
                    &destination.xray_target(),
                    resolver,
                    dialer,
                )
                .await?,
            ),
            Self::SimpleObfs(client, server) => {
                let socket = dial_direct(server, dialer, resolver).await?;
                timeout(Duration::from_secs(8), client.connect(socket, destination)).await??
            }
            Self::Mieru(client, server) => {
                let socket = dial_direct(server, dialer, resolver).await?;
                timeout(Duration::from_secs(8), client.connect(socket, destination)).await??
            }
            Self::Socks4(client, server) => {
                let request = client.request(destination)?;
                let socket = dial_direct(server, dialer, resolver).await?;
                Box::new(
                    timeout(
                        Duration::from_secs(8),
                        socks4::Client::open(socket, &request),
                    )
                    .await??,
                )
            }
            Self::Ssh(client, server) => {
                let socket = dial_direct(server, dialer, resolver).await?;
                timeout(Duration::from_secs(8), client.connect(socket, destination)).await??
            }
            Self::Snell(client, server) => {
                let socket = dial_direct(server, dialer, resolver).await?;
                timeout(Duration::from_secs(8), client.connect(socket, destination)).await??
            }
            Self::Ssr(client, server) => Box::new(
                client
                    .open_session_over(
                        dial_direct(server, dialer, resolver).await?,
                        destination.ssr_target(),
                    )
                    .await?,
            ),
            Self::VlessTcp { address, id } => {
                let mut stream = dial_direct(address, dialer, resolver).await?;
                let header = encode_request_header(&VlessRequest {
                    user_id: *id,
                    command: VlessCommand::Tcp,
                    target: destination.xray_target(),
                    flow: None,
                })?;
                stream.write_all(&header).await?;
                Box::new(VlessResponseStream::new(stream))
            }
        };
        Ok(stream)
    }
}

fn xray_outbound(definition: Value) -> Result<TcpOutbound> {
    select_xray(xray_config(definition)?)
}

fn xray_config(definition: Value) -> Result<Arc<xray_config::CoreConfig>> {
    let config = json!({"outbounds": [definition]}).to_string();
    let parsed = xray_config::parse_xray_json(&config).map_err(|error| {
        let fields = error
            .diagnostics
            .into_iter()
            .filter_map(|issue| issue.path)
            .collect::<Vec<_>>();
        anyhow!("invalid outbound configuration ({})", fields.join(", "))
    })?;
    Ok(Arc::new(parsed.config))
}

fn select_xray(config: Arc<xray_config::CoreConfig>) -> Result<TcpOutbound> {
    OutboundRouter::new(config)
        .select_tcp_outbound()
        .map_err(|_| anyhow!("could not prepare outbound"))
}

// Stateful Xray transports retain their dialer's socket policy. Replacing
// the egress must start a fresh session even when the node is unchanged.
pub(crate) struct XrayPool {
    config: Arc<xray_config::CoreConfig>,
    current: std::sync::Mutex<std::sync::Weak<XraySession>>,
}

struct XraySession {
    dialer: Arc<TransportDialer>,
    outbound: TcpOutbound,
}

impl XrayPool {
    fn session(&self, dialer: &Arc<TransportDialer>) -> Result<Arc<XraySession>> {
        let mut current = self.current.lock().unwrap();
        if let Some(session) = current.upgrade()
            && Arc::ptr_eq(&session.dialer, dialer)
        {
            return Ok(session);
        }
        let session = Arc::new(XraySession {
            dialer: dialer.clone(),
            outbound: select_xray(self.config.clone())?,
        });
        *current = Arc::downgrade(&session);
        Ok(session)
    }
}

// Dropping the Xray outbound closes all of its Hysteria streams. Keep it
// through a provider refresh and release it with the last live stream.
struct SessionStream<T, S> {
    inner: T,
    _session: S,
}

impl<T: AsyncRead + Unpin, S: Unpin> AsyncRead for SessionStream<T, S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin, S: Unpin> AsyncWrite for SessionStream<T, S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

const MUX_CHILDREN: usize = 4;
const FIRST_REPLY_LIMIT: Duration = Duration::from_secs(2);

pub(crate) struct MuxConnector {
    outbound: TcpOutbound,
    slots: Arc<Semaphore>,
    healthy: AtomicBool,
    slow_reply: Duration,
    recent_slow: AtomicU8,
}

impl MuxConnector {
    pub(crate) fn eligible(node: &Node) -> bool {
        !node.name.is_empty()
            && (node.kind == "vmess" || node.kind == "vless" && !node.tls)
            && raw_tcp(node)
            && transport::validate_options(node).is_ok()
            && matches!(node.encryption.as_deref(), None | Some("none"))
            && node.reality_opts.is_none()
            && node.flow.as_deref().is_none_or(str::is_empty)
            && node.alter_id == 0
    }

    pub(crate) fn new(node: &Node, best_plain: Duration) -> Option<Arc<Self>> {
        if !Self::eligible(node) {
            return None;
        }
        Destination::new(&node.server, node.port).ok()?;
        node.uuid.as_deref()?.parse::<uuid::Uuid>().ok()?;
        let mut definition = node_definition(node).ok()?;
        definition["mux"] = json!({"enabled": true, "xudpConcurrency": -1});
        Some(Arc::new(Self {
            outbound: xray_outbound(definition).ok()?,
            // Xray rounds TCP concurrency up to 128. Cap it here because
            // a stalled child can block every sibling on the same parent.
            slots: Arc::new(Semaphore::new(MUX_CHILDREN)),
            healthy: AtomicBool::new(true),
            slow_reply: best_plain.clamp(Duration::from_millis(600), Duration::from_millis(1200)),
            recent_slow: AtomicU8::new(0),
        }))
    }

    pub(crate) fn healthy(&self) -> bool {
        self.healthy.load(Ordering::Relaxed)
    }

    fn record_first_reply(&self, elapsed: Duration) {
        let slow = u8::from(elapsed >= self.slow_reply);
        let update = |bits: u8| ((bits << 1) | slow) & 0b1111;
        let previous = self
            .recent_slow
            .update(Ordering::Relaxed, Ordering::Relaxed, update);
        if update(previous).count_ones() >= 2 {
            self.healthy.store(false, Ordering::Relaxed);
        }
    }

    pub(crate) async fn prepare_idle(
        self: &Arc<Self>,
        destination: &Destination,
        egress: &crate::egress::Egress,
    ) -> Option<BoxStream> {
        if self.slots.available_permits() != MUX_CHILDREN {
            return None;
        }
        let open = self.connect(destination, &egress.dialer, egress.resolver.as_ref());
        timeout(Duration::from_secs(2), open).await.ok()?.ok()
    }

    pub(crate) async fn try_open(
        self: &Arc<Self>,
        destination: &Destination,
        egress: &crate::egress::Egress,
        budget: Duration,
    ) -> Option<BoxStream> {
        let open = self.connect(destination, &egress.dialer, egress.resolver.as_ref());
        match timeout(budget, open).await {
            Ok(Ok(stream)) => Some(stream),
            // A cold parent can lose one race after Xray's idle timeout.
            // No request failed, and the next connection can still use Mux.
            Err(_) => None,
            Ok(Err(e))
                if e.downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::WouldBlock) =>
            {
                None
            }
            Ok(Err(_)) => {
                self.healthy.store(false, Ordering::Relaxed);
                None
            }
        }
    }

    pub(crate) async fn connect(
        self: &Arc<Self>,
        destination: &Destination,
        dialer: &TransportDialer,
        resolver: &dyn DnsResolver,
    ) -> Result<BoxStream> {
        ensure!(self.healthy(), "mux pool retired");
        let slot = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| io::Error::new(io::ErrorKind::WouldBlock, "mux pool full"))?;
        let stream = open_tcp_stream_with_resolver_and_dialer(
            &self.outbound,
            &destination.xray_target(),
            resolver,
            dialer,
        )
        .await?;
        ensure!(self.healthy(), "mux pool retired");
        Ok(Box::new(MuxStream {
            stream,
            owner: self.clone(),
            sent: false,
            first_reply: None,
            _slot: slot,
        }))
    }
}

struct MuxStream {
    stream: BoxedTransportStream,
    // Dropping Xray's pool closes all children, even during a route refresh.
    owner: Arc<MuxConnector>,
    sent: bool,
    first_reply: Option<Pin<Box<Sleep>>>,
    _slot: OwnedSemaphorePermit,
}

impl MuxStream {
    fn watch_first_reply(&mut self, cx: &mut TaskContext<'_>) {
        self.sent = true;
        let mut timer = Box::pin(sleep(FIRST_REPLY_LIMIT));
        let _ = timer.as_mut().poll(cx);
        self.first_reply = Some(timer);
    }

    fn retire(&self) {
        if self.sent {
            self.owner.healthy.store(false, Ordering::Relaxed);
        }
    }
}

impl AsyncRead for MuxStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let before = buf.filled().len();
        let result = Pin::new(&mut self.stream).poll_read(cx, buf);
        if matches!(result, Poll::Ready(Err(_))) {
            self.retire();
        } else if let Some(timer) = &mut self.first_reply {
            let expired = timer.as_mut().poll(cx).is_ready();
            if result.is_ready() || expired {
                let elapsed = Instant::now().duration_since(timer.deadline() - FIRST_REPLY_LIMIT);
                self.first_reply = None;
                if expired || buf.filled().len() == before {
                    self.retire();
                } else {
                    self.owner.record_first_reply(elapsed);
                }
            }
        }
        result
    }
}

impl AsyncWrite for MuxStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.stream).poll_write(cx, buf);
        match result {
            Poll::Ready(Ok(n)) if n > 0 && !self.sent => self.watch_first_reply(cx),
            Poll::Ready(Err(_)) => self.retire(),
            _ => {}
        }
        result
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.stream).poll_flush(cx);
        if matches!(result, Poll::Ready(Err(_))) {
            self.retire();
        }
        result
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        // A local shutdown also ends reads on an Xray Mux child.
        self.first_reply = None;
        self.sent = false;
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

pub async fn direct(
    destination: &Destination,
    dialer: &TransportDialer,
    resolver: &dyn DnsResolver,
) -> Result<BoxStream> {
    Ok(Box::new(dial_direct(destination, dialer, resolver).await?))
}

async fn dial_direct(
    destination: &Destination,
    dialer: &TransportDialer,
    resolver: &dyn DnsResolver,
) -> Result<TcpStream> {
    let stream = timeout(Duration::from_secs(8), async {
        let candidates = match destination.ip {
            Some(ip) => vec![std::net::SocketAddr::new(ip, destination.port)],
            None => resolver
                .resolve_all(&destination.host, destination.port)
                .await?
                .socket_addrs()
                .to_vec(),
        };
        xray_transport::connect_tcp_happy_eyeballs(
            &candidates,
            dialer.socket_protector(),
            &Default::default(),
        )
        .await
    })
    .await??;
    stream.set_nodelay(true)?;
    Ok(stream)
}

mod transport;
use transport::{no_transport_options, node_definition, raw_tcp};

mod validation;

#[cfg(test)]
mod tests;
