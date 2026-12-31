use std::{
    net::{SocketAddrV4, UdpSocket},
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, bail, ensure};
use bytes::BufMut;
use quinn::{
    Connection, Endpoint, RecvStream, SendStream, TokioRuntime, TransportConfig,
    crypto::rustls::{HandshakeData, QuicClientConfig},
    rustls::{self, ClientConfig, RootCertStore, client::Resumption, crypto::ring},
};
use tokio::{
    sync::{Mutex, Semaphore},
    time::{Instant, timeout_at},
};
use xray_transport::{TransportDialer, protect_std_udp_socket};

use super::{BoxStream, Destination, Failure, Identity, hysteria2::ClientAuth, pacing::Pacing};
use crate::{
    outbound::{Node, SessionStream, h2_connect::ConnectRequest, h3_connect, quic, tuic},
    private_transport::{Listener, Transport},
};

mod connect_udp;
#[path = "../../../../Shared/masque.rs"]
mod masque;
#[path = "../../../../Shared/private_quic.rs"]
mod wire;

const CONNECT: Duration = Duration::from_secs(8);
const UPLINK_DATAGRAM_BUFFER: usize = 8 * 1024;
const REUSE_GAP: Duration = Duration::from_secs(60);
// Leave 15 seconds of headroom before the gateway retires an idle parent.
const H3_IDLE: Duration = Duration::from_secs(75);

pub(super) struct Client {
    kind: Transport,
    remote: SocketAddrV4,
    tls: ClientConfig,
    sessions: super::datagram::Sessions<Pool>,
    pacing: Pacing,
    native_udp: Option<Box<Pool>>,
}

#[derive(Clone, Copy)]
enum Carrier {
    Stream,
    NativeUdp,
}

struct Pool {
    carrier: Carrier,
    current: Mutex<Option<Cached>>,
    slots: Arc<Semaphore>,
}

impl Default for Pool {
    fn default() -> Self {
        Self {
            carrier: Carrier::Stream,
            current: Mutex::default(),
            slots: Arc::new(Semaphore::new(wire::STREAMS as usize)),
        }
    }
}

struct Cached {
    network: Weak<TransportDialer>,
    at: Instant,
    parent: Option<Arc<Parent>>,
}

struct Parent {
    connection: Connection,
    protocol: Protocol,
}

enum Protocol {
    Http3(Arc<h3_connect::Session>, ConnectRequest),
    ConnectUdp(connect_udp::Session),
    Tuic(u8),
    Hysteria { _control: (SendStream, RecvStream) },
}

impl Client {
    pub(super) fn new(
        kind: Transport,
        remote: SocketAddrV4,
        Identity { ca, cert, key }: Identity,
    ) -> Result<Self> {
        ensure!(kind.listener() == Listener::Quic, "expected private QUIC");
        let mut roots = RootCertStore::empty();
        roots.add(ca)?;
        let mut tls = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_root_certificates(roots)
            .with_client_auth_cert(vec![cert], key.into())?;
        tls.alpn_protocols = vec![kind.alpn().to_vec()];
        tls.resumption = Resumption::disabled();
        tls.enable_early_data = false;
        Ok(Self {
            kind,
            remote,
            tls,
            sessions: Default::default(),
            pacing: Pacing::default(),
            native_udp: None,
        })
    }

    pub(super) fn masque(remote: SocketAddrV4, identity: Identity) -> Result<Self> {
        Ok(Self {
            native_udp: Some(Box::new(Pool {
                carrier: Carrier::NativeUdp,
                ..Pool::default()
            })),
            ..Self::new(Transport::H3, remote, identity)?
        })
    }

    async fn authenticate(&self, dialer: &TransportDialer, carrier: Carrier) -> Result<Parent> {
        let client_auth = Arc::new(ClientAuth {
            identity: self.tls.client_auth_cert_resolver.clone(),
            selected: AtomicBool::new(false),
        });
        let mut tls = self.tls.clone();
        tls.client_auth_cert_resolver = client_auth.clone();
        let mut transport = TransportConfig::default();
        transport
            .max_concurrent_bidi_streams(0u32.into())
            .max_concurrent_uni_streams(
                if self.kind == Transport::H3 {
                    4u32
                } else {
                    0u32
                }
                .into(),
            )
            .stream_receive_window((1024u32 * 1024).into())
            .receive_window(wire::SESSION_WINDOW.into())
            .send_window(wire::SESSION_WINDOW.into())
            .max_idle_timeout(Some(Duration::from_secs(300).try_into()?))
            .datagram_receive_buffer_size(Some(4096))
            .datagram_send_buffer_size(4096);
        if self.native_udp.is_some() {
            transport.allow_spin(false);
        }
        if matches!(carrier, Carrier::NativeUdp) {
            transport
                .initial_mtu(1252)
                .congestion_controller_factory(Arc::new(quinn::congestion::BbrConfig::default()))
                .datagram_receive_buffer_size(Some(masque::RECEIVE_BUFFER))
                .datagram_send_buffer_size(UPLINK_DATAGRAM_BUFFER);
        }
        let mut config = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
        config.transport_config(Arc::new(transport));
        let socket = UdpSocket::bind("0.0.0.0:0")?;
        protect_std_udp_socket(&socket, dialer.socket_protector())?;
        let endpoint = Endpoint::new(Default::default(), None, socket, Arc::new(TokioRuntime))?;
        let connection = endpoint
            .connect_with(config, self.remote.into(), &self.remote.ip().to_string())?
            .await?;
        ensure!(
            client_auth.selected.load(Ordering::Acquire)
                && connection
                    .handshake_data()
                    .and_then(|h| h.downcast::<HandshakeData>().ok())
                    .is_some_and(|h| h.protocol.as_deref() == Some(self.kind.alpn())),
            "private QUIC negotiation failed"
        );
        let protocol = match self.kind {
            Transport::H3 if matches!(carrier, Carrier::NativeUdp) => {
                Protocol::ConnectUdp(connect_udp::Session::new(connection.clone()).await?)
            }
            Transport::H3 => Protocol::Http3(
                h3_connect::Session::new(connection.clone()).await?,
                ConnectRequest::new(&Node::default())?,
            ),
            Transport::Tuic | Transport::Tuic4 => {
                let auth = wire::tuic_auth(self.kind, &connection)?;
                let mut send = connection.open_uni().await?;
                send.write_all(&auth).await?;
                send.finish()?;
                Protocol::Tuic(auth[0])
            }
            Transport::Hysteria => {
                let (mut send, mut recv) = connection.open_bi().await?;
                send.write_all(&wire::hysteria_hello(None)).await?;
                expect_reply(&mut recv, &wire::hysteria_hello(Some(true))).await?;
                Protocol::Hysteria {
                    _control: (send, recv),
                }
            }
            _ => bail!("unsupported private QUIC protocol"),
        };
        Ok(Parent {
            connection,
            protocol,
        })
    }

    async fn session(
        &self,
        pool: &Pool,
        dialer: &Arc<TransportDialer>,
        waited: &mut bool,
        started: Instant,
    ) -> Result<(Arc<Parent>, bool), Failure> {
        let deadline = started + CONNECT;
        let network = Arc::downgrade(dialer);
        let mut current = timeout_at(deadline, pool.current.lock())
            .await
            .map_err(|_| Failure::Unavailable)?;
        if let Some(cache) = current.as_mut()
            && cache.network.ptr_eq(&network)
        {
            match &cache.parent {
                Some(parent) if parent.reusable(cache.at) => {
                    cache.at = Instant::now();
                    return Ok((parent.clone(), true));
                }
                None if started <= cache.at => return Err(Failure::Quic),
                _ => {}
            }
        }
        let _permit = timeout_at(deadline, self.pacing.enter(&network, waited))
            .await
            .map_err(|_| Failure::Unavailable)?;
        static HANDSHAKES: Semaphore = Semaphore::const_new(6);
        let _handshake = timeout_at(deadline, HANDSHAKES.acquire())
            .await
            .map_err(|_| Failure::Unavailable)?
            .map_err(|_| Failure::Unavailable)?;
        let parent = timeout_at(deadline, self.authenticate(dialer, pool.carrier))
            .await
            .ok()
            .and_then(Result::ok)
            .map(Arc::new);
        self.pacing.finish(&network, parent.is_none());
        *current = Some(Cached {
            network,
            at: Instant::now(),
            parent: parent.clone(),
        });
        Ok((parent.ok_or(Failure::Quic)?, false))
    }

    pub(super) async fn connect(
        &self,
        target: &Destination,
        dialer: &Arc<TransportDialer>,
        waited: &mut bool,
    ) -> Result<(BoxStream, bool), Failure> {
        let pool = self.sessions.for_target(target);
        let permit = pool
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| Failure::Unavailable)?;
        let started = Instant::now();
        let (parent, reused) = self.session(pool, dialer, waited, started).await?;
        let stream = timeout_at(started + CONNECT, parent.open(self.kind, target))
            .await
            .map_err(|_| {
                if let Protocol::Http3(session, _) = &parent.protocol {
                    session.retire();
                }
                Failure::Connect
            })?
            .map_err(|_| Failure::Connect)?;
        Ok((
            Box::new(SessionStream {
                inner: stream,
                _session: (parent, permit),
            }),
            reused,
        ))
    }
}

impl Parent {
    fn reusable(&self, last_open: Instant) -> bool {
        self.connection.close_reason().is_none()
            && match &self.protocol {
                Protocol::Http3(session, _) => session.reusable(H3_IDLE),
                Protocol::ConnectUdp(session) => session.active() && last_open.elapsed() < H3_IDLE,
                _ => last_open.elapsed() < REUSE_GAP,
            }
    }

    async fn open(&self, kind: Transport, target: &Destination) -> Result<BoxStream> {
        let header = match &self.protocol {
            Protocol::Http3(session, policy) => {
                return session.open(policy, policy.encode(target)?).await;
            }
            Protocol::ConnectUdp(_) => bail!("datagram-only HTTP/3 session"),
            Protocol::Tuic(version) => tuic::connect_header(*version, target),
            Protocol::Hysteria { .. } => {
                let mut header = Vec::with_capacity(5 + target.host.len());
                header.put_u8(0);
                header.put_u16(target.host.len() as u16);
                header.extend_from_slice(target.host.as_bytes());
                header.put_u16(target.port);
                header
            }
        };
        let (mut send, mut recv) = self.connection.open_bi().await?;
        send.write_all(&header).await?;
        expect_reply(&mut recv, wire::reply(kind, true)).await?;
        Ok(Box::new(quic::Tunnel::new(send, recv)))
    }
}

async fn expect_reply(recv: &mut RecvStream, expected: &[u8]) -> Result<()> {
    let mut response = vec![0; expected.len()];
    recv.read_exact(&mut response).await?;
    ensure!(response == expected, "private QUIC request denied");
    Ok(())
}

#[cfg(test)]
mod tests;
