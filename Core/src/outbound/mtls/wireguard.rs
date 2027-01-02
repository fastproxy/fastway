mod dns;
mod protected;
#[cfg(test)]
mod tests;

use std::{
    io::Read,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use bytes::Bytes;
use tokio::{
    sync::{Mutex, Semaphore},
    time::{Instant, sleep, timeout},
};
use xray_proxy::wireguard::KeyMaterial;
use xray_transport::{CachingDnsResolver, DnsResolver, TransportDialer};
use xray_wireguard::{Client as Tunnel, Config, PeerConfig, UdpSession};
use zeroize::Zeroizing;

use super::{BoxStream, Destination, Failure, credential, identity_dir};
use crate::{
    config::{Node, PrivacyMode},
    outbound::datagram::Datagram,
    state::{public_ipv4, public_target},
};

#[derive(serde::Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct Peer {
    address: Ipv4Addr,
    public_key: String,
    dns: Option<dns::Metadata>,
}

fn key(encoded: &str) -> Result<KeyMaterial> {
    ensure!(
        encoded.len() == 44 && encoded.ends_with('=') && !encoded.contains(['-', '_']),
        "invalid WireGuard key"
    );
    let key = KeyMaterial::parse(encoded)?;
    ensure!(*key.expose_bytes() != [0; 32], "empty WireGuard key");
    Ok(key)
}

fn read_key(file: impl Read) -> Result<KeyMaterial> {
    let mut bytes = Zeroizing::new(Vec::with_capacity(47));
    file.take(46).read_to_end(&mut bytes)?;
    let text = std::str::from_utf8(&bytes)?;
    key(text.strip_suffix('\n').unwrap_or(text))
}

fn configuration(
    endpoint: SocketAddr,
    secret: impl Read,
    metadata: impl Read,
    dir: &Path,
) -> Result<(Config, Option<dns::Upstream>)> {
    let mut json = Vec::new();
    metadata.take(1025).read_to_end(&mut json)?;
    ensure!(json.len() <= 1024, "oversized WireGuard peer metadata");
    let peer: Peer = serde_json::from_slice(&json)
        .map_err(|_| anyhow::anyhow!("invalid WireGuard peer metadata"))?;
    ensure!(
        peer.address.is_private(),
        "invalid WireGuard interface address"
    );
    let config = Config {
        secret_key: read_key(secret)?,
        addresses: vec![peer.address.into()],
        mtu: 1360,
        peers: vec![PeerConfig {
            public_key: key(&peer.public_key)?,
            preshared_key: None,
            endpoint,
            // Only previously vetted flows enter this userspace stack.
            allowed_ips: vec!["0.0.0.0/0".parse()?],
            keepalive: 0,
        }],
    };
    config.validate()?;
    let dns = peer
        .dns
        .map(|dns| dns.prepare(endpoint.ip(), dir))
        .transpose()?;
    Ok((config, dns))
}

pub(super) struct Client {
    config: Config,
    protection: Option<Box<protected::Setup>>,
    session: Arc<Mutex<Option<Cached>>>,
    opening: Semaphore,
}

struct Cached {
    session: Arc<Session>,
    last_open: Instant,
}

struct Session {
    dialer: Arc<TransportDialer>,
    tunnel: Tunnel,
    relay: Option<tokio_util::task::AbortOnDropHandle<()>>,
    dns: CachingDnsResolver,
}

const IDLE: Duration = Duration::from_secs(90);

// One timer per occupied slot, including across egress changes. A caller
// owns a Session until its flow is registered in the userspace stack.
async fn retire_idle(slot: Weak<Mutex<Option<Cached>>>) {
    loop {
        sleep(IDLE).await;
        let Some(slot) = slot.upgrade() else { return };
        let mut current = slot.lock().await;
        let Some(cached) = current.as_ref() else {
            return;
        };
        if cached.last_open.elapsed() >= IDLE
            && Arc::strong_count(&cached.session) == 1
            && cached.session.tunnel.open_flows() == 0
        {
            *current = None;
            return;
        }
    }
}

impl Client {
    pub(super) fn new(node: &Node, port: u16) -> Result<Self> {
        ensure!(
            node.network.as_deref() == Some("h2"),
            "expected paired H2 node"
        );
        let (config, dns) = Self::load(node, port)?;
        ensure!(
            dns.is_none() && config.peers[0].endpoint.ip() != dns::SERVER,
            "invalid WireGuard endpoint"
        );
        Ok(Self::with_config(config, None))
    }

    pub(super) fn protected(node: &Node) -> Result<Self> {
        ensure!(
            node.privacy() == Some(PrivacyMode::WireGuard),
            "expected private WireGuard node"
        );
        let (config, dns) = Self::load(node, node.port)?;
        let setup = protected::Setup::new(node, dns.context("explicit WireGuard DNS required")?)?;
        Ok(Self::with_config(config, Some(Box::new(setup))))
    }

    fn load(node: &Node, port: u16) -> Result<(Config, Option<dns::Upstream>)> {
        let ip = node.server.parse::<IpAddr>()?;
        ensure!(
            node.uses_local_identity()
                && (matches!(
                    ip,
                    IpAddr::V4(Ipv4Addr::LOCALHOST) | IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
                ) || crate::private_udp::public_ip(ip))
                && port != 0,
            "invalid WireGuard endpoint"
        );
        let home = PathBuf::from(std::env::var_os("HOME").context("missing home directory")?);
        let dir = identity_dir(&home, ip, node.port)?;
        configuration(
            (ip, port).into(),
            credential(&dir, "wireguard.key")?,
            credential(&dir, "wireguard.json")?,
            &dir,
        )
    }

    fn with_config(config: Config, protection: Option<Box<protected::Setup>>) -> Self {
        Self {
            config,
            protection,
            session: Arc::default(),
            opening: Semaphore::new(128),
        }
    }

    // Only startup is serialized. The socket protector and DNS cache belong to
    // one physical network. A replaced dialer must never reuse the old carrier.
    async fn session(&self, dialer: &Arc<TransportDialer>) -> Result<(Arc<Session>, bool)> {
        let mut slot = self.session.lock().await;
        if let Some(current) = slot.as_mut() {
            let session = &current.session;
            if Arc::ptr_eq(&session.dialer, dialer) && session.tunnel.is_live() {
                current.last_open = Instant::now();
                return Ok((session.clone(), true));
            }
            session.tunnel.close();
            if let Some(relay) = &session.relay {
                relay.abort();
            }
        }
        let (tunnel, relay, resolver) = match &self.protection {
            Some(setup) => {
                let (tunnel, relay) = setup.start(self.config.clone(), dialer).await?;
                (tunnel, Some(relay), setup.dns.clone())
            }
            None => {
                let tunnel =
                    Tunnel::start(self.config.clone(), dialer.socket_protector_arc()).await?;
                (tunnel, None, dns::Upstream::Classic(dns::SERVER))
            }
        };
        let session = Arc::new(Session {
            dialer: dialer.clone(),
            dns: resolver.bind(tunnel.clone()),
            tunnel,
            relay,
        });
        if slot.is_none() {
            tokio::spawn(retire_idle(Arc::downgrade(&self.session)));
        }
        *slot = Some(Cached {
            session: session.clone(),
            last_open: Instant::now(),
        });
        Ok((session, false))
    }

    async fn route(
        &self,
        target: &Destination,
        dialer: &Arc<TransportDialer>,
    ) -> Result<(Arc<Session>, SocketAddr, bool)> {
        ensure!(
            target.port != 0
                && public_target(target)
                && target.ip != Some(self.config.peers[0].endpoint.ip()),
            "denied WireGuard destination"
        );
        let (session, reused) = self.session(dialer).await?;
        let remote = destination(target, self.config.peers[0].endpoint.ip(), &session.dns).await?;
        Ok((session, remote, reused))
    }

    pub(super) async fn open(
        &self,
        target: &Destination,
        dialer: &Arc<TransportDialer>,
    ) -> Result<(BoxStream, bool), Failure> {
        let _permit = self
            .opening
            .try_acquire()
            .map_err(|_| Failure::Unavailable)?;
        timeout(Duration::from_secs(8), async {
            let (session, remote, reused) = self
                .route(target, dialer)
                .await
                .map_err(|_| Failure::Unavailable)?;
            let stream = session
                .tunnel
                .connect(remote)
                .await
                .map_err(|_| Failure::Connect)?;
            Ok((Box::new(stream) as BoxStream, reused))
        })
        .await
        .map_err(|_| Failure::Connect)?
    }

    pub(super) async fn datagram(
        &self,
        target: &Destination,
        dialer: &Arc<TransportDialer>,
    ) -> Result<Box<dyn Datagram>> {
        let _permit = self.opening.try_acquire()?;
        timeout(Duration::from_secs(6), async {
            let (session, remote, _) = self.route(target, dialer).await?;
            Ok(Box::new(session.tunnel.open_udp(remote).await?) as Box<dyn Datagram>)
        })
        .await?
    }
}

async fn destination(
    target: &Destination,
    endpoint: IpAddr,
    dns: &dyn DnsResolver,
) -> Result<SocketAddr> {
    let allowed = |ip| ip != endpoint && matches!(ip, IpAddr::V4(v4) if public_ipv4(v4));
    if let Some(ip) = target.ip {
        ensure!(allowed(ip), "denied WireGuard address");
        return Ok(SocketAddr::new(ip, target.port));
    }
    let answer = dns.resolve_all(&target.host, target.port).await?;
    ensure!(answer.ips().all(allowed), "denied WireGuard DNS answer");
    let ip = answer.ips().next().context("empty WireGuard DNS answer")?;
    Ok(SocketAddr::new(ip, target.port))
}

#[async_trait]
impl Datagram for UdpSession {
    async fn send(&self, payload: &[u8]) -> Result<()> {
        Ok(UdpSession::send(self, payload).await?)
    }

    async fn recv(&self) -> Result<Bytes> {
        Ok(UdpSession::recv(self).await?)
    }
}
