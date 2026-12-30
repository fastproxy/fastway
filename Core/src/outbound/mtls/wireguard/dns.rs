use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use xray_transport::{
    CachingDnsResolver, ConfiguredDnsResolver, DnsQueryDispatch, DnsQueryMetadata,
    DnsQueryStrategy, DnsQueryTransport, DnsQueryTransportKind, NameServer,
    dns_response_matches_query,
};

use crate::egress::NoFallback;

pub(super) const SERVER: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);
const UPSTREAM: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(SERVER), 53);

pub(super) fn resolver(exchange: Arc<dyn DnsQueryTransport>) -> CachingDnsResolver {
    let resolver = ConfiguredDnsResolver::new(
        xray_routing::DomainHostIndex::new(),
        vec![NameServer::Socket(UPSTREAM)],
        Arc::new(NoFallback),
    )
    .with_query_transport(exchange)
    .with_query_strategy(DnsQueryStrategy::UseIpv4)
    .with_server_timeout(Duration::from_secs(3))
    .with_resolution_timeout(Duration::from_secs(4));
    CachingDnsResolver::with_ttl(Arc::new(resolver), Duration::from_secs(60))
}

pub(super) struct Exchange(pub(super) xray_wireguard::Client);

// ConfiguredDnsResolver validates the answer chain and requests TCP only on
// truncation. Both exchanges must stay inside the same WireGuard interface.
#[async_trait]
impl DnsQueryTransport for Exchange {
    async fn exchange(
        &self,
        server: &NameServer,
        transport: DnsQueryTransportKind,
        metadata: DnsQueryMetadata<'_>,
        query: &[u8],
    ) -> io::Result<Vec<u8>> {
        if *server != NameServer::Socket(UPSTREAM) || metadata.dispatch != DnsQueryDispatch::Routed
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        match transport {
            DnsQueryTransportKind::Udp => {
                let socket = self.0.open_udp(UPSTREAM).await.map_err(io::Error::other)?;
                socket.send(query).await.map_err(io::Error::other)?;
                for _ in 0..4 {
                    let bytes = socket.recv().await.map_err(io::Error::other)?;
                    if dns_response_matches_query(query, &bytes) {
                        return Ok(bytes.to_vec());
                    }
                }
            }
            DnsQueryTransportKind::Tcp => {
                let mut stream = self.0.connect(UPSTREAM).await.map_err(io::Error::other)?;
                let len = u16::try_from(query.len()).map_err(io::Error::other)?;
                stream
                    .write_all(&[&len.to_be_bytes()[..], query].concat())
                    .await?;
                stream.flush().await?;
                let mut bytes = vec![0; usize::from(stream.read_u16().await?)];
                stream.read_exact(&mut bytes).await?;
                if dns_response_matches_query(query, &bytes) {
                    return Ok(bytes);
                }
            }
            _ => return Err(io::ErrorKind::Unsupported.into()),
        }
        Err(io::ErrorKind::InvalidData.into())
    }
}
