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
    legacy, load_identity, multi_quic, multi_tcp, validate_target,
};
use crate::{
    config::{Node, Profile},
    egress::Egress,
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
}

impl Peer {
    fn load(kind: Transport, node: &Node, port: u16) -> Result<Self> {
        match kind.listener() {
            Listener::Primary if kind == Transport::Hy2 => {
                let canonical = Node {
                    name: node.name.clone(),
                    kind: node.kind.clone(),
                    server: node.server.clone(),
                    port: node.port,
                    network: Some("hysteria2".into()),
                    ..Node::default()
                };
                hysteria2::Client::load(&canonical).map(Self::Hy2)
            }
            Listener::Primary => {
                Client::build(node, node.port, kind == Transport::H2, Some(kind)).map(Self::Tcp)
            }
            Listener::Tcp => Client::build(node, port, false, Some(kind)).map(Self::Tcp),
            Listener::Quic => {
                let ip = node.server.parse()?;
                multi_quic::Client::new(
                    kind,
                    SocketAddrV4::new(ip, port),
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
    port: u16,
    peers: [OnceLock<Option<Box<Peer>>>; Transport::ALL.len()],
    handshakes: Semaphore,
}

impl PrivatePeers {
    pub(crate) fn new(profile: &Profile) -> Self {
        Self {
            node: profile.paired_h2().cloned().map(Box::new),
            port: profile.x_fastway_multi_port.unwrap_or(8443),
            peers: Default::default(),
            handshakes: Semaphore::new(HANDSHAKES),
        }
    }

    pub(crate) async fn open(
        &self,
        kind: Transport,
        target: &Destination,
        egress: &Egress,
        waited: &mut bool,
    ) -> Result<(BoxStream, bool), Failure> {
        validate_target(target)?;
        if kind == Transport::Socks4 && target.ip.is_none() {
            return Err(Failure::Unavailable);
        }
        let node = self.node.as_deref().ok_or(Failure::Unavailable)?;
        let peer = self.peers[kind as usize]
            .get_or_init(|| Peer::load(kind, node, self.port).ok().map(Box::new))
            .as_deref()
            .ok_or(Failure::Unavailable)?;
        let dialer = &egress.dialer;
        let resolver = egress.resolver.as_ref();
        match peer {
            Peer::Hy2(client) => client.open(target, dialer, waited).await,
            Peer::Quic(client) => client.connect(target, dialer, waited).await,
            Peer::Tcp(client) if kind == Transport::H2 => {
                let stream = client
                    .connect(target, dialer, resolver, None, waited)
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
                        H2 | H1 | Hy2 | H3 | Tuic | Tuic4 | Hysteria => {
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
