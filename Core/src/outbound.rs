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
    pub fn private_h2(&self) -> bool {
        (self as &dyn std::any::Any).is::<mtls::multiplex::Tunnel>()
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

mod mtls;
pub(crate) use mtls::Failure as MtlsFailure;

pub enum Connector {
    FastwayMtls(mtls::Client),
    Xray(Box<TcpOutbound>),
    Mux(Arc<MuxConnector>),
    Ssr(SsrClient, Destination),
    VlessTcp {
        address: Destination,
        id: uuid::Uuid,
    },
}

impl Connector {
    pub fn from_node(node: &Node) -> Result<Self> {
        Destination::new(&node.server, node.port)?;
        ensure!(!node.name.is_empty(), "node name is missing");
        if node.uses_local_identity() {
            return mtls::Client::load(node)
                .map(Self::FastwayMtls)
                .map_err(|_| anyhow!("invalid Fastway mTLS endpoint or identity"));
        }
        if node.kind == "ssr" {
            let config = SsrClientConfig {
                server: node.server.clone(),
                server_port: node.port,
                password: node.password.clone().context("SSR password is missing")?,
                method: CipherType::from_name(
                    node.cipher.as_deref().context("SSR cipher is missing")?,
                )?,
                protocol: ProtocolType::from_name(node.protocol.as_deref().unwrap_or("origin"))?,
                protocol_param: node.protocol_param.clone().unwrap_or_default(),
                obfs: ObfsType::from_name(node.obfs.as_deref().unwrap_or("plain"))?,
                obfs_param: node.obfs_param.clone().unwrap_or_default(),
                ..Default::default()
            };
            return Ok(Self::Ssr(
                SsrClient::new(config),
                Destination::new(&node.server, node.port)?,
            ));
        }
        ensure!(
            matches!(node.network.as_deref(), None | Some("tcp" | "raw")),
            "unsupported node transport"
        );
        if node.kind == "vless" && !node.tls && node.reality_opts.is_none() {
            ensure!(
                node.flow.as_deref().is_none_or(str::is_empty),
                "Vision requires TLS or Reality"
            );
            return Ok(Self::VlessTcp {
                address: Destination::new(&node.server, node.port)?,
                id: node
                    .uuid
                    .as_deref()
                    .context("VLESS UUID is missing")?
                    .parse()?,
            });
        }
        let outbound = xray_outbound(node_definition(node)?)?;
        Ok(Self::Xray(Box::new(outbound)))
    }

    pub async fn connect(
        &self,
        destination: &Destination,
        dialer: &Arc<TransportDialer>,
        resolver: &dyn DnsResolver,
    ) -> Result<BoxStream> {
        let stream: BoxStream = match self {
            Self::FastwayMtls(client) => {
                return Ok(client
                    .connect(destination, dialer, resolver, None, &mut false)
                    .await?);
            }
            Self::Mux(pool) => return pool.connect(destination, dialer, resolver).await,
            Self::Xray(outbound) => Box::new(
                open_tcp_stream_with_resolver_and_dialer(
                    outbound,
                    &destination.xray_target(),
                    resolver,
                    dialer,
                )
                .await?,
            ),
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
    let json = json!({"outbounds": [definition]});
    let parsed = xray_config::parse_xray_json(&json.to_string()).map_err(|error| {
        let fields = error
            .diagnostics
            .into_iter()
            .filter_map(|issue| issue.path)
            .collect::<Vec<_>>();
        anyhow!("invalid outbound configuration ({})", fields.join(", "))
    })?;
    let router = OutboundRouter::new(Arc::new(parsed.config));
    router
        .select_tcp_outbound()
        .map_err(|_| anyhow!("could not prepare outbound"))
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
            && matches!(node.network.as_deref(), None | Some("tcp" | "raw"))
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

fn node_definition(node: &Node) -> Result<Value> {
    let address = &node.server;
    let port = node.port;
    let (protocol, settings) = match node.kind.as_str() {
        "vless" => {
            let id = node.uuid.as_deref().context("VLESS UUID is missing")?;
            (
                "vless",
                json!({"vnext": [{"address": address, "port": port, "users": [{
                    "id": id, "encryption": "none", "flow": node.flow.as_deref().unwrap_or_default()
                }]}]}),
            )
        }
        "vmess" => {
            ensure!(node.alter_id == 0, "legacy VMess is unsupported");
            let id = node.uuid.as_deref().context("VMess UUID is missing")?;
            (
                "vmess",
                json!({"vnext": [{"address": address, "port": port, "users": [{
                    "id": id, "alterId": 0, "security": node.cipher.as_deref().unwrap_or("auto")
                }]}]}),
            )
        }
        "ss" => {
            let password = node
                .password
                .as_deref()
                .context("Shadowsocks password is missing")?;
            let cipher = node
                .cipher
                .as_deref()
                .context("Shadowsocks cipher is missing")?;
            (
                "shadowsocks",
                json!({"servers": [{"address": address, "port": port, "password": password, "method": cipher}]}),
            )
        }
        "trojan" => {
            let password = node
                .password
                .as_deref()
                .context("Trojan password is missing")?;
            (
                "trojan",
                json!({"servers": [{"address": address, "port": port, "password": password}]}),
            )
        }
        "http" | "socks5" => {
            ensure!(
                node.password.is_none(),
                "authenticated upstream is unsupported"
            );
            let protocol = if node.kind == "socks5" {
                "socks"
            } else {
                "http"
            };
            (
                protocol,
                json!({"servers": [{"address": address, "port": port}]}),
            )
        }
        _ => bail!("unsupported node protocol"),
    };
    let server_name = node.servername.as_deref().unwrap_or(address);
    let stream = if let Some(reality) = &node.reality_opts {
        json!({"network": "raw", "security": "reality", "realitySettings": {
            "serverName": server_name, "publicKey": reality.public_key, "shortId": reality.short_id,
            "fingerprint": node.client_fingerprint.as_deref().unwrap_or("chrome")
        }})
    } else if node.tls || protocol == "trojan" {
        json!({"network": "raw", "security": "tls", "tlsSettings": {"serverName": server_name}})
    } else {
        json!({"network": "raw", "security": "none"})
    };
    Ok(json!({"tag": "node", "protocol": protocol, "settings": settings, "streamSettings": stream}))
}

mod validation;

#[cfg(test)]
mod tests;
