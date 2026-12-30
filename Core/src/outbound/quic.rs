use std::{
    io,
    net::{SocketAddr, UdpSocket},
    pin::Pin,
    sync::{Arc, LazyLock},
    task::{Context as TaskContext, Poll, ready},
    time::Duration,
};

use anyhow::{Result, ensure};
use futures_util::future::BoxFuture;
use quinn::rustls::{self as tls, RootCertStore, crypto::ring, pki_types::ServerName};
use quinn::{
    ClientConfig, Connection, Endpoint, RecvStream, SendStream, TokioRuntime, TransportConfig,
    crypto::rustls::QuicClientConfig,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    time::{Instant, Interval, MissedTickBehavior, interval_at, timeout},
};
use xray_transport::{DnsResolver, TransportDialer, protect_std_udp_socket};

use super::{Destination, Node};

const IDLE_CHECK: Duration = Duration::from_secs(10);
const MAX_IDLE: Duration = Duration::from_secs(300);

pub(super) fn roots() -> Arc<RootCertStore> {
    static ROOTS: LazyLock<Arc<RootCertStore>> = LazyLock::new(|| {
        Arc::new(RootCertStore::from_iter(
            webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
        ))
    });
    ROOTS.clone()
}

pub(super) fn transport() -> TransportConfig {
    let mut config = TransportConfig::default();
    config
        .datagram_receive_buffer_size(Some(4096))
        .datagram_send_buffer_size(4096);
    config
}

pub(super) struct Server {
    address: Destination,
    server_name: String,
    config: ClientConfig,
}

impl Server {
    pub(super) fn new(
        node: &Node,
        roots: Arc<RootCertStore>,
        default_alpn: &[u8],
        mut transport: TransportConfig,
    ) -> Result<Self> {
        ensure!(
            !node.skip_cert_verify,
            "QUIC requires certificate verification"
        );
        let address = Destination::new(&node.server, node.port)?;
        let server_name = node.servername.as_ref().unwrap_or(&address.host).clone();
        ServerName::try_from(server_name.as_str())?;
        let mut tls = tls::ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_protocol_versions(&[&tls::version::TLS13])?
            .with_root_certificates(roots)
            .with_no_client_auth();
        tls.enable_sni = !node.disable_sni;
        tls.alpn_protocols = match &node.alpn {
            None => vec![default_alpn.to_vec()],
            Some(protocols) => {
                ensure!(
                    (1..=16).contains(&protocols.len())
                        && protocols.iter().all(|s| (1..=255).contains(&s.len())),
                    "invalid QUIC ALPN"
                );
                protocols.iter().map(|s| s.as_bytes().to_vec()).collect()
            }
        };
        let http3 = matches!(node.kind.as_str(), "masque" | "trust-tunnel" | "naive");
        transport
            .max_concurrent_bidi_streams(0u32.into())
            .max_concurrent_uni_streams(if http3 { 8u32 } else { 0u32 }.into())
            .send_window(2 * 1024 * 1024);
        let mut config = ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
        config.transport_config(Arc::new(transport));
        Ok(Self {
            address,
            server_name,
            config,
        })
    }

    pub(super) async fn connect(
        &self,
        dialer: &TransportDialer,
        resolver: &dyn DnsResolver,
    ) -> Result<Connection> {
        let remote = match self.address.ip {
            Some(ip) => SocketAddr::new(ip, self.address.port),
            None => {
                resolver
                    .resolve(&self.address.host, self.address.port)
                    .await?
            }
        };
        let socket = UdpSocket::bind(if remote.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        })?;
        protect_std_udp_socket(&socket, dialer.socket_protector())?;
        let endpoint = Endpoint::new(Default::default(), None, socket, Arc::new(TokioRuntime))?;
        Ok(endpoint
            .connect_with(self.config.clone(), remote, &self.server_name)?
            .await?)
    }
}

pub(super) struct Tunnel {
    send: Uplink,
    recv: RecvStream,
    idle: Interval,
    heartbeat: Option<BoxFuture<'static, ()>>,
    upload: Option<UploadLimit>,
    last_activity: Instant,
}

struct UploadLimit {
    refill: Interval,
    allowance: usize,
    remaining: usize,
}

enum Uplink {
    Open(SendStream),
    Finishing(BoxFuture<'static, io::Result<()>>),
    Closed,
}

impl Tunnel {
    pub(super) fn new(send: SendStream, recv: RecvStream) -> Self {
        let now = Instant::now();
        let mut idle = interval_at(now + IDLE_CHECK, IDLE_CHECK);
        idle.set_missed_tick_behavior(MissedTickBehavior::Delay);
        Self {
            send: Uplink::Open(send),
            recv,
            idle,
            heartbeat: None,
            upload: None,
            last_activity: now,
        }
    }

    pub(super) fn with_heartbeat(
        mut self,
        future: impl Future<Output = ()> + Send + 'static,
    ) -> Self {
        self.heartbeat = Some(Box::pin(future));
        self
    }

    pub(super) fn limit_upload(mut self, bytes_per_second: u64) -> Self {
        const BURSTS_PER_SECOND: u64 = 100;
        let allowance = (bytes_per_second / BURSTS_PER_SECOND).max(1) as usize;
        let period = Duration::from_secs_f64(allowance as f64 / bytes_per_second as f64);
        let mut refill = tokio::time::interval(period);
        refill.set_missed_tick_behavior(MissedTickBehavior::Delay);
        self.upload = Some(UploadLimit {
            refill,
            allowance,
            remaining: 0,
        });
        self
    }

    fn tick(&mut self, cx: &mut TaskContext<'_>) -> io::Result<()> {
        if self.idle.poll_tick(cx).is_ready() && self.last_activity.elapsed() >= MAX_IDLE {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if let Some(task) = &mut self.heartbeat {
            let _ = task.as_mut().poll(cx);
        }
        Ok(())
    }
}

impl AsyncRead for Tunnel {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.tick(cx)?;
        let before = buf.filled().len();
        ready!(Pin::new(&mut self.recv).poll_read(cx, buf))?;
        if buf.filled().len() != before {
            self.last_activity = Instant::now();
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Tunnel {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.tick(cx)?;
        let buf = if let Some(limit) = &mut self.upload {
            if limit.remaining == 0 {
                ready!(limit.refill.poll_tick(cx));
                limit.remaining = limit.allowance;
            }
            &buf[..buf.len().min(limit.remaining)]
        } else {
            buf
        };
        let Uplink::Open(send) = &mut self.send else {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        };
        let count = ready!(Pin::new(send).poll_write(cx, buf))?;
        if count > 0 {
            if let Some(limit) = &mut self.upload {
                limit.remaining -= count;
            }
            self.last_activity = Instant::now();
        }
        Poll::Ready(Ok(count))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        // Closing the last Quinn handle discards unacknowledged data, including the FIN.
        if let Uplink::Open(send) = &mut self.send {
            send.finish()?;
            let stopped = send.stopped();
            self.send = Uplink::Finishing(Box::pin(async move {
                if timeout(Duration::from_secs(30), stopped)
                    .await?
                    .map_err(io::Error::other)?
                    .is_some()
                {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                Ok(())
            }));
        }
        if let Uplink::Finishing(done) = &mut self.send {
            let result = ready!(done.as_mut().poll(cx));
            self.send = Uplink::Closed;
            return Poll::Ready(result);
        }
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
pub(super) fn test_server(alpn: &[&[u8]]) -> Result<(Endpoint, Arc<RootCertStore>)> {
    use quinn::crypto::rustls::QuicServerConfig;
    use quinn::rustls::pki_types::PrivatePkcs8KeyDer;

    let identity = rcgen::generate_simple_self_signed(vec!["certificate.test".into()])?;
    let cert = identity.cert.der().clone();
    let key = PrivatePkcs8KeyDer::from(identity.signing_key.serialize_der());
    let mut roots = RootCertStore::empty();
    roots.add(cert.clone())?;
    let mut tls = tls::ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_protocol_versions(&[&tls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(vec![cert], key.into())?;
    tls.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    let config = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
    Ok((
        Endpoint::server(config, "127.0.0.1:0".parse()?)?,
        Arc::new(roots),
    ))
}
