use std::{
    net::SocketAddr,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, ensure};
use quinn::rustls::{
    ClientConfig, SignatureScheme, client::ResolvesClientCert, sign::CertifiedKey,
};
use tokio::{
    sync::Mutex,
    time::{Instant, timeout_at},
};
use xray_transport::{
    TlsClientConfig, TlsConnector, TransportDialer,
    hysteria::{HysteriaClient, HysteriaConfig, HysteriaError},
};

use super::{
    BoxStream, Destination, Endpoints, Failure, Node, pacing::Pacing, quic_config, validate_target,
};

const CONNECT: Duration = Duration::from_secs(6);
const REUSE_GAP: Duration = Duration::from_secs(60);

#[cfg(test)]
mod tests;

pub(crate) struct Client {
    endpoints: Endpoints,
    tls: ClientConfig,
    current: super::datagram::Sessions<Mutex<Option<Session>>>,
    pacing: Pacing,
}

struct Session {
    network: Weak<TransportDialer>,
    state: State,
}

enum State {
    Ready {
        parent: Arc<Parent>,
        last_open: Instant,
    },
    Failed(Instant),
}

struct Parent {
    client: HysteriaClient,
    retired: AtomicBool,
}

// A configured client certificate alone doesn't require a TLS peer to request it.
#[derive(Debug)]
pub(super) struct ClientAuth {
    pub(super) identity: Arc<dyn ResolvesClientCert>,
    pub(super) selected: AtomicBool,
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

impl Client {
    pub(in crate::outbound) fn load(node: &Node) -> Result<Self> {
        let endpoints = Self::endpoint(node)?;
        Ok(Self::new(
            endpoints,
            quic_config(node, endpoints.primary.ip())?,
        ))
    }

    fn endpoint(node: &Node) -> Result<Endpoints> {
        let endpoint = Node {
            name: node.name.clone(),
            kind: "fastway-mtls".into(),
            network: Some("hysteria2".into()),
            server: node.server.clone(),
            x_fastway_alternate_ip: node.x_fastway_alternate_ip,
            port: node.port,
            udp: node.udp,
            ..Node::default()
        };
        ensure!(node == &endpoint, "unexpected private Hysteria 2 settings");
        Endpoints::new(node, node.port)
    }

    pub(super) fn new(endpoints: Endpoints, mut tls: ClientConfig) -> Self {
        tls.alpn_protocols = vec![b"h3".to_vec()];
        Self {
            endpoints,
            tls,
            current: Default::default(),
            pacing: Pacing::default(),
        }
    }

    async fn authenticate(&self, dialer: &TransportDialer) -> Result<HysteriaClient, Failure> {
        self.endpoints
            .authenticate(
                |remote| self.handshake(dialer, remote),
                super::endpoints::quic_unreachable,
            )
            .await
            .map_err(|_| Failure::Quic)
    }

    async fn handshake(
        &self,
        dialer: &TransportDialer,
        remote: SocketAddr,
    ) -> Result<HysteriaClient> {
        // HysteriaError::Connect hides certificate and routing errors alike.
        // Detect an absent route before invoking it, without sending any data.
        if self.endpoints.alternate.is_some() {
            let socket = super::endpoints::udp_socket(remote, dialer)?;
            socket.connect(remote)?;
        }
        let client_auth = Arc::new(ClientAuth {
            identity: self.tls.client_auth_cert_resolver.clone(),
            selected: AtomicBool::new(false),
        });
        let mut tls = self.tls.clone();
        tls.client_auth_cert_resolver = client_auth.clone();
        let mut connector = TlsConnector::with_pinned_client_config(Arc::new(tls));
        if let Some(protector) = dialer.socket_protector_arc() {
            connector = connector.with_socket_protector(protector);
        }
        let tls = TlsClientConfig {
            server_name: remote.ip().to_string(),
            allow_insecure: false,
            pinned_peer_cert_sha256: Vec::new(),
            verify_peer_cert_by_name: Vec::new(),
            alpn: vec!["h3".into()],
            fingerprint: None,
        };
        let mut config = HysteriaConfig::new(remote, tls, "fastway-mtls".into());
        config.quic.max_idle_timeout = Duration::from_secs(300);
        config.limits.max_tcp_streams = 64;
        config.limits.operation_timeout = CONNECT;
        let client = HysteriaClient::connect(config, &connector).await?;
        ensure!(
            client_auth.selected.load(Ordering::Acquire) && !client.udp_enabled(),
            "invalid private Hysteria 2 negotiation"
        );
        Ok(client)
    }

    async fn session(
        &self,
        target: &Destination,
        dialer: &Arc<TransportDialer>,
        started: Instant,
        waited: &mut bool,
    ) -> Result<(Arc<Parent>, bool), Failure> {
        let deadline = started + CONNECT;
        let network = Arc::downgrade(dialer);
        let mut current = timeout_at(deadline, self.current.for_target(target).lock())
            .await
            .map_err(|_| Failure::Unavailable)?;
        if let Some(session) = &mut *current
            && session.network.ptr_eq(&network)
        {
            match &mut session.state {
                State::Ready { parent, last_open }
                    if last_open.elapsed() < REUSE_GAP
                        && !parent.retired.load(Ordering::Acquire)
                        && parent.client.is_live() =>
                {
                    *last_open = Instant::now();
                    return Ok((parent.clone(), true));
                }
                State::Failed(at) if started <= *at => return Err(Failure::Quic),
                _ => {}
            }
        }
        let _permit = timeout_at(deadline, self.pacing.enter(&network, waited))
            .await
            .map_err(|_| Failure::Unavailable)?;
        let result = timeout_at(deadline, self.authenticate(dialer))
            .await
            .unwrap_or(Err(Failure::Quic))
            .map(|client| {
                Arc::new(Parent {
                    client,
                    retired: AtomicBool::new(false),
                })
            });
        self.pacing.finish(&network, result.is_err());
        *current = Some(Session {
            network,
            state: match &result {
                Ok(parent) => State::Ready {
                    parent: parent.clone(),
                    last_open: Instant::now(),
                },
                Err(_) => State::Failed(Instant::now()),
            },
        });
        result.map(|parent| (parent, false))
    }

    pub(crate) async fn connect(
        &self,
        target: &Destination,
        dialer: &Arc<TransportDialer>,
        waited: &mut bool,
    ) -> Result<BoxStream, Failure> {
        validate_target(target)?;
        self.open(target, dialer, waited)
            .await
            .map(|(stream, _)| stream)
    }

    pub(super) async fn open(
        &self,
        target: &Destination,
        dialer: &Arc<TransportDialer>,
        waited: &mut bool,
    ) -> Result<(BoxStream, bool), Failure> {
        let started = Instant::now();
        let (parent, reused) = self.session(target, dialer, started, waited).await?;
        match timeout_at(
            started + CONNECT,
            parent.client.open_tcp(&target.xray_target()),
        )
        .await
        {
            Ok(Ok(stream)) => Ok((Box::new(stream), reused)),
            Ok(Err(HysteriaError::SessionLimit | HysteriaError::Target)) => {
                Err(Failure::Unavailable)
            }
            Ok(Err(HysteriaError::TcpRejected)) => Err(Failure::Connect),
            _ => {
                parent.retired.store(true, Ordering::Release);
                Err(Failure::Connect)
            }
        }
    }
}
