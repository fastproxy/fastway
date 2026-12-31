use super::NoFallback;
use std::{io, sync::Arc, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use xray_transport::{
    CachingDnsResolver, ConfiguredDnsResolver, DnsQueryStrategy, DnsQueryTransport,
    NameServerPolicy, dns_response_matches_query,
};

pub(crate) fn resolver(
    policy: NameServerPolicy,
    exchange: Arc<dyn DnsQueryTransport>,
) -> CachingDnsResolver {
    let resolver = ConfiguredDnsResolver::new(
        xray_routing::DomainHostIndex::new(),
        Vec::new(),
        Arc::new(NoFallback),
    )
    .with_name_server_policies(vec![policy])
    .with_query_transport(exchange)
    .with_query_strategy(DnsQueryStrategy::UseIpv4)
    .with_server_timeout(Duration::from_secs(3))
    .with_resolution_timeout(Duration::from_secs(4));
    CachingDnsResolver::with_ttl(Arc::new(resolver), Duration::from_secs(60))
}

pub(crate) async fn udp(socket: xray_wireguard::UdpSession, query: &[u8]) -> io::Result<Vec<u8>> {
    socket.send(query).await.map_err(io::Error::other)?;
    for _ in 0..4 {
        let bytes = socket.recv().await.map_err(io::Error::other)?;
        if dns_response_matches_query(query, &bytes) {
            return Ok(bytes.to_vec());
        }
    }
    Err(io::ErrorKind::InvalidData.into())
}

pub(crate) async fn framed(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    query: &[u8],
) -> io::Result<Vec<u8>> {
    let len = u16::try_from(query.len()).map_err(io::Error::other)?;
    stream
        .write_all(&[&len.to_be_bytes()[..], query].concat())
        .await?;
    stream.flush().await?;
    let mut bytes = vec![0; usize::from(stream.read_u16().await?)];
    stream.read_exact(&mut bytes).await?;
    if bytes.len() < 12 || !dns_response_matches_query(query, &bytes) || bytes[2] & 0x02 != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}
