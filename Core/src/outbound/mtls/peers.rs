use std::{
    net::SocketAddrV4,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::Result;
use rustls::{SignatureScheme, client::ResolvesClientCert, sign::CertifiedKey};
use tokio::{
    sync::Semaphore,
    time::{Instant, timeout_at},
};

use super::{
    BoxStream, Client, Destination, Failure, Transport, encrypted, extended_http, hysteria2,
    legacy, load_identity, multi_quic, multi_tcp, validate_target, wireguard,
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

enum Peer {
    Tcp(Client),
    Hy2(hysteria2::Client),
    Quic(multi_quic::Client),
    WireGuard(wireguard::Client),
}

impl Peer {
    fn load(kind: Transport, node: &Node, peers: &PrivatePeers) -> Result<Self> {
        match kind.listener() {
            Listener::Primary if kind == Transport::Hy2 => {
                let ip = node.server.parse()?;
                let port = peers.hy2_port.unwrap_or(node.port);
                hysteria2::Client::new(SocketAddrV4::new(ip, port), load_identity(ip, node.port)?)
                    .map(Self::Hy2)
            }
            Listener::Primary => {
                Client::build(node, node.port, kind == Transport::H2, Some(kind)).map(Self::Tcp)
            }
            Listener::Tcp => {
                Client::build(node, peers.multi_port, false, Some(kind)).map(Self::Tcp)
            }
            Listener::WireGuard => {
                let port = peers.wireguard_port.ok_or(Failure::Unavailable)?;
                wireguard::Client::new(node, port).map(Self::WireGuard)
            }
            Listener::Quic => {
                let ip = node.server.parse()?;
                multi_quic::Client::new(
                    kind,
                    SocketAddrV4::new(ip, peers.quic_port),
                    load_identity(ip, node.port)?,
                )
                .map(Self::Quic)
            }
        }
    }
}

// The server admits eight concurrent handshakes per address. Leave two
// slots for pooled transports on the same listener.
const HANDSHAKES: usize = 6;

pub(crate) struct PrivatePeers {
    node: Option<Box<Node>>,
    multi_port: u16,
    quic_port: u16,
    hy2_port: Option<u16>,
    wireguard_port: Option<u16>,
    peers: [OnceLock<Option<Box<Peer>>>; Transport::ALL.len()],
    handshakes: Semaphore,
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
            handshakes: Semaphore::new(HANDSHAKES),
        }
    }

    fn peer(&self, kind: Transport) -> Result<&Peer, Failure> {
        let node = self.node.as_deref().ok_or(Failure::Unavailable)?;
        self.peers[kind as usize]
            .get_or_init(|| Peer::load(kind, node, self).ok().map(Box::new))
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
        let Peer::WireGuard(client) = self.peer(Transport::WireGuard)? else {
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
        if kind != Transport::WireGuard {
            validate_target(target)?;
        }
        if kind == Transport::Socks4 && target.ip.is_none() {
            return Err(Failure::Unavailable);
        }
        self.open_stream(kind, target, egress, waited).await
    }

    pub(super) async fn open_stream(
        &self,
        kind: Transport,
        target: &Destination,
        egress: &Egress,
        waited: &mut bool,
    ) -> Result<(BoxStream, bool), Failure> {
        let peer = self.peer(kind)?;
        let dialer = &egress.dialer;
        let resolver = egress.resolver.as_ref();
        match peer {
            Peer::WireGuard(client) => client.open(target, dialer).await,
            Peer::Hy2(client) => client.open(target, dialer, waited).await,
            Peer::Quic(client) => client.connect(target, dialer, waited).await,
            Peer::Tcp(client) if kind == Transport::H2 => {
                let stream = client
                    .open_stream(target, dialer, resolver, None, waited)
                    .await?;
                let reused = stream.h2_reused();
                Ok((stream, reused))
            }
            Peer::Tcp(client) => {
                let deadline =
                    Instant::now() + Duration::from_secs(if kind == Transport::H1 { 6 } else { 8 });
                // A local TLS handshake can finish before the server sees the client
                // certificate. Only the gateway's reply confirms that it released its slot.
                let _permit = timeout_at(deadline, self.handshakes.acquire())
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
