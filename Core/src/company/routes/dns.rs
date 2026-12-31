use std::{io, net::SocketAddr, sync::Arc};

use xray_transport::{
    CachingDnsResolver, DnsQueryDispatch, DnsQueryMetadata, DnsQueryTransport,
    DnsQueryTransportKind, NameServer, NameServerPolicy,
};
use xray_wireguard::Netstack;

use crate::egress::tunnel_dns;

pub(super) fn resolver(stack: Netstack, address: SocketAddr) -> CachingDnsResolver {
    let policy = NameServerPolicy::new(NameServer::Socket(address));
    tunnel_dns::resolver(policy, Arc::new(Exchange { stack, address }))
}

struct Exchange {
    stack: Netstack,
    address: SocketAddr,
}

#[async_trait::async_trait]
impl DnsQueryTransport for Exchange {
    async fn exchange(
        &self,
        server: &NameServer,
        transport: DnsQueryTransportKind,
        metadata: DnsQueryMetadata<'_>,
        query: &[u8],
    ) -> io::Result<Vec<u8>> {
        if *server != NameServer::Socket(self.address)
            || metadata.dispatch != DnsQueryDispatch::Routed
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        match transport {
            DnsQueryTransportKind::Udp => {
                let socket = self
                    .stack
                    .open_udp(self.address)
                    .await
                    .map_err(io::Error::other)?;
                tunnel_dns::udp(socket, query).await
            }
            DnsQueryTransportKind::Tcp => {
                let stream = self
                    .stack
                    .connect(self.address)
                    .await
                    .map_err(io::Error::other)?;
                tunnel_dns::framed(stream, query).await
            }
            _ => Err(io::ErrorKind::Unsupported.into()),
        }
    }
}
