use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, ensure};
use rustls::{SignatureScheme, client::ResolvesClientCert, sign::CertifiedKey};
use tokio::{
    sync::Semaphore,
    time::{Instant, timeout_at},
};
use xray_transport::{DnsResolver, TransportDialer};

use super::{
    BoxStream, Client, Destination, Endpoints, Failure, Transport, encrypted, extended_http,
    hysteria2, legacy, multi_quic, multi_tcp, quic_config, validate_target, wireguard,
};
use crate::{
    config::{Node, Profile},
    egress::Egress,
    outbound::datagram::Datagram,
    private_transport::Listener,
};

#[derive(Debug)]
pub(super) struct ClientAuth {
    identity: Arc<dyn ResolvesClientCert>,
    selected: AtomicBool,
}

impl ClientAuth {
    pub(super) fn new(identity: Arc<dyn ResolvesClientCert>) -> Self {
        Self {
            identity,
            selected: AtomicBool::new(false),
        }
    }

    pub(super) fn selected(&self) -> bool {
        self.selected.load(Ordering::Acquire)
    }
}

impl ResolvesClientCert for ClientAuth {
    fn resolve(&self, hints: &[&[u8]], schemes: &[SignatureScheme]) -> Option<Arc<CertifiedKey>> {
        let cert = self.identity.resolve(hints, schemes)?;
        cert.key.choose_scheme(schemes)?;
        self.selected.store(true, Ordering::Release);
        Some(cert)
    }

    fn has_certs(&self) -> bool {
        self.identity.has_certs()
    }
}

pub(crate) struct Peer {
    pub(crate) kind: Transport,
    client: Backend,
}

enum Backend {
    Tcp(Client),
    Hy2(hysteria2::Client),
    Quic(multi_quic::Client),
    WireGuard(wireguard::Client),
}

impl Peer {
    pub(in crate::outbound) fn auxiliary(node: &Node, kind: Transport, port: u16) -> Result<Self> {
        let endpoint = Node {
            name: node.name.clone(),
            kind: "fastway-mtls".into(),
            network: Some(kind.id().into()),
            server: node.server.clone(),
            x_fastway_alternate_ip: node.x_fastway_alternate_ip,
            port: node.port,
            x_fastway_transport_port: Some(port),
            udp: node.udp,
            ..Node::default()
        };
        ensure!(node == &endpoint, "unexpected private path options");
        Self::load(kind, node, port)
    }

    fn load(kind: Transport, node: &Node, port: u16) -> Result<Self> {
        let client = match kind.listener() {
            Listener::Primary if kind == Transport::Hy2 => {
                let endpoints = Endpoints::new(node, port)?;
                Backend::Hy2(hysteria2::Client::new(
                    endpoints,
                    quic_config(node, endpoints.primary.ip())?,
                ))
            }
            Listener::Primary | Listener::Tcp => Backend::Tcp(Client::build(
                node,
                port,
                kind == Transport::H2,
                Some(kind),
            )?),
            Listener::WireGuard => Backend::WireGuard(wireguard::Client::new(node, port)?),
            Listener::Quic => {
                let endpoints = Endpoints::new(node, port)?;
                Backend::Quic(multi_quic::Client::new(
                    kind,
                    endpoints,
                    quic_config(node, endpoints.primary.ip())?,
                )?)
            }
        };
        Ok(Self { kind, client })
    }
}

// The server admits eight concurrent handshakes per address. Leave two
// slots for pooled transports on the same listener.
static HANDSHAKES: Semaphore = Semaphore::const_new(6);

pub(crate) struct PrivatePeers {
    node: Option<Box<Node>>,
    multi_port: u16,
    quic_port: u16,
    hy2_port: Option<u16>,
    wireguard_port: Option<u16>,
    peers: [OnceLock<Option<Box<Peer>>>; Transport::ALL.len()],
}

impl PrivatePeers {
    pub(crate) fn new(profile: &Profile) -> Self {
        Self {
            node: profile.paired_h2().cloned().map(Box::new),
            multi_port: profile.multi_port(),
            quic_port: profile.quic_port(),
            hy2_port: profile.x_fastway_hy2_port,
            wireguard_port: profile.x_fastway_wireguard_port,
            peers: Default::default(),
        }
    }

    pub(super) fn peer(&self, kind: Transport) -> Result<&Peer, Failure> {
        let node = self.node.as_deref().ok_or(Failure::Unavailable)?;
        let port = match kind.listener() {
            Listener::Primary if kind == Transport::Hy2 => self.hy2_port.unwrap_or(node.port),
            Listener::Primary => node.port,
            Listener::Tcp => self.multi_port,
            Listener::Quic => self.quic_port,
            Listener::WireGuard => self.wireguard_port.ok_or(Failure::Unavailable)?,
        };
        self.peers[kind as usize]
            .get_or_init(|| Peer::load(kind, node, port).ok().map(Box::new))
            .as_deref()
            .ok_or(Failure::Unavailable)
    }

    pub(crate) fn wireguard_port(&self) -> Option<u16> {
        // Do not publish a selectable route if this device has no usable
        // identity. Loading only reads the files; the first flow starts I/O.
        self.wireguard_port
            .filter(|_| self.peer(Transport::WireGuard).is_ok())
    }

    pub(crate) async fn datagram(
        &self,
        target: &Destination,
        egress: &Egress,
    ) -> Result<Box<dyn Datagram>> {
        let Backend::WireGuard(client) = &self.peer(Transport::WireGuard)?.client else {
            anyhow::bail!("private UDP unavailable");
        };
        client.datagram(target, &egress.dialer).await
    }

    pub(crate) async fn open(
        &self,
        kind: Transport,
        target: &Destination,
        egress: &Egress,
        waited: &mut bool,
    ) -> Result<(BoxStream, bool), Failure> {
        self.peer(kind)?
            .connect(target, &egress.dialer, egress.resolver.as_ref(), waited)
            .await
    }
}

impl Peer {
    pub(crate) async fn connect(
        &self,
        target: &Destination,
        dialer: &Arc<TransportDialer>,
        resolver: &dyn DnsResolver,
        waited: &mut bool,
    ) -> Result<(BoxStream, bool), Failure> {
        if self.kind != Transport::WireGuard {
            validate_target(target)?;
        }
        if self.kind == Transport::Socks4 && !target.ip.is_some_and(|ip| ip.is_ipv4()) {
            return Err(Failure::Unavailable);
        }
        self.open_stream(target, dialer, resolver, waited).await
    }

    pub(super) async fn open_stream(
        &self,
        target: &Destination,
        dialer: &Arc<TransportDialer>,
        resolver: &dyn DnsResolver,
        waited: &mut bool,
    ) -> Result<(BoxStream, bool), Failure> {
        let kind = self.kind;
        match &self.client {
            Backend::WireGuard(client) => client.open(target, dialer).await,
            Backend::Hy2(client) => client.open(target, dialer, waited).await,
            Backend::Quic(client) => client.connect(target, dialer, waited).await,
            Backend::Tcp(client) if kind == Transport::H2 => {
                let stream = client
                    .open_stream(target, dialer, resolver, None, waited)
                    .await?;
                let reused = stream.h2_reused();
                Ok((stream, reused))
            }
            Backend::Tcp(client) => {
                let deadline =
                    Instant::now() + Duration::from_secs(if kind == Transport::H1 { 6 } else { 8 });
                // A local TLS handshake can finish before the server sees the client
                // certificate. Only the gateway's reply confirms that it released its slot.
                let _permit = timeout_at(deadline, HANDSHAKES.acquire())
                    .await
                    .map_err(|_| Failure::Unavailable)?
                    .map_err(|_| Failure::Unavailable)?;
                let tls = client
                    .authenticate(dialer, resolver, None, deadline, waited)
                    .await?;
                if kind == Transport::H1 {
                    return super::http1(tls, target, deadline)
                        .await
                        .map(|stream| (stream, false));
                }
                let open = async {
                    use Transport::*;
                    match kind {
                        AnyTls | Vless | Trojan | Socks5 | Socks4a | Socks4 => {
                            multi_tcp::connect(kind, tls, target).await
                        }
                        Shadowsocks | Ssr | VMess => encrypted::connect(kind, tls, target).await,
                        Naive | TrustTunnel => extended_http::connect(kind, tls, target).await,
                        Snell | Mieru => legacy::connect(kind, tls, target).await,
                        Ssh => crate::outbound::ssh::paired(tls, target).await,
                        H2 | H1 | Hy2 | H3 | Tuic | Tuic4 | Hysteria | WireGuard => {
                            anyhow::bail!("wrong listener")
                        }
                    }
                };
                let stream = timeout_at(deadline, open)
                    .await
                    .map_err(|_| Failure::Connect)?
                    .map_err(|_| Failure::Connect)?;
                Ok((stream, false))
            }
        }
    }
}
