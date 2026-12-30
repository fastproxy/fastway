mod idle;

use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::Path,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use rustls::{
    ClientConfig, RootCertStore,
    client::{WebPkiServerVerifier, danger::ServerCertVerifier},
    crypto::ring,
    pki_types::{CertificateDer, ServerName, UnixTime, pem::PemObject},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_rustls::{TlsConnector, client::TlsStream};
use xray_transport::{
    CachingDnsResolver, ConfiguredDnsResolver, DnsQueryDispatch, DnsQueryMetadata,
    DnsQueryStrategy, DnsQueryTransport, DnsQueryTransportKind, NameServer, NameServerPolicy,
    NameServerTransport, dns_response_matches_query,
};

use super::{credential, public_ipv4};
use crate::{egress::NoFallback, outbound::verified_tls, private_udp};

pub(super) const SERVER: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);

#[derive(serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Trust {
    Public,
    Private,
}

#[derive(serde::Deserialize)]
#[serde(untagged, deny_unknown_fields, rename_all_fields = "kebab-case")]
pub(super) enum Metadata {
    Classic(Ipv4Addr),
    Tls {
        ip: Ipv4Addr,
        tls_name: String,
        trust: Trust,
    },
}

impl Metadata {
    pub(super) fn prepare(self, endpoint: IpAddr, dir: &Path) -> Result<Upstream> {
        let ip = match self {
            Self::Classic(ip) | Self::Tls { ip, .. } => ip,
        };
        ensure!(
            public_ipv4(ip) && endpoint != ip,
            "invalid WireGuard DNS resolver"
        );
        let Self::Tls {
            tls_name, trust, ..
        } = self
        else {
            return Ok(Upstream::Classic(ip));
        };
        ensure!(private_udp::valid_domain(&tls_name), "invalid DNS TLS name");
        let name = ServerName::try_from(tls_name)?;
        let roots = match trust {
            Trust::Public => verified_tls::roots(),
            Trust::Private => {
                let mut roots = RootCertStore::empty();
                let mut certificates =
                    CertificateDer::pem_reader_iter(credential(dir, "dns-ca.crt")?);
                roots.add(certificates.next().context("missing DNS CA")??)?;
                ensure!(certificates.next().is_none(), "expected one DNS CA");
                Arc::new(roots)
            }
        };
        let provider = Arc::new(ring::default_provider());
        let verifier =
            WebPkiServerVerifier::builder_with_provider(roots, provider.clone()).build()?;
        let mut config = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_webpki_verifier(verifier.clone())
            .with_no_client_auth();
        config.resumption = rustls::client::Resumption::disabled();
        config.enable_early_data = false;
        Ok(Upstream::Tls {
            ip,
            name,
            verifier,
            connector: TlsConnector::from(Arc::new(config)),
        })
    }
}

#[derive(Clone)]
pub(super) enum Upstream {
    Classic(Ipv4Addr),
    Tls {
        ip: Ipv4Addr,
        name: ServerName<'static>,
        verifier: Arc<WebPkiServerVerifier>,
        connector: TlsConnector,
    },
}

impl Upstream {
    fn address(&self) -> SocketAddr {
        match self {
            Self::Classic(ip) => (*ip, 53).into(),
            Self::Tls { ip, .. } => (*ip, 853).into(),
        }
    }

    pub(super) fn bind(self, tunnel: xray_wireguard::Client) -> CachingDnsResolver {
        let exchange = Arc::new(Exchange {
            tunnel,
            upstream: self,
            idle: idle::Slot::new(),
        });
        exchange.upstream.resolver(exchange.clone())
    }

    pub(super) fn resolver(&self, exchange: Arc<dyn DnsQueryTransport>) -> CachingDnsResolver {
        let mut policy = NameServerPolicy::new(NameServer::Socket(self.address()));
        if matches!(self, Self::Tls { .. }) {
            policy.transport = NameServerTransport::TlsRouted;
        }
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
}

struct Exchange {
    tunnel: xray_wireguard::Client,
    upstream: Upstream,
    idle: idle::Slot<TlsStream<xray_wireguard::TcpStream>>,
}

#[async_trait]
impl DnsQueryTransport for Exchange {
    async fn exchange(
        &self,
        server: &NameServer,
        transport: DnsQueryTransportKind,
        metadata: DnsQueryMetadata<'_>,
        query: &[u8],
    ) -> io::Result<Vec<u8>> {
        let address = self.upstream.address();
        if *server != NameServer::Socket(address) || metadata.dispatch != DnsQueryDispatch::Routed {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        match (&self.upstream, transport) {
            (Upstream::Classic(_), DnsQueryTransportKind::Udp) => {
                let socket = self
                    .tunnel
                    .open_udp(address)
                    .await
                    .map_err(io::Error::other)?;
                socket.send(query).await.map_err(io::Error::other)?;
                for _ in 0..4 {
                    let bytes = socket.recv().await.map_err(io::Error::other)?;
                    if dns_response_matches_query(query, &bytes) {
                        return Ok(bytes.to_vec());
                    }
                }
                Err(io::ErrorKind::InvalidData.into())
            }
            (Upstream::Classic(_), DnsQueryTransportKind::Tcp) => {
                let stream = self
                    .tunnel
                    .connect(address)
                    .await
                    .map_err(io::Error::other)?;
                framed(stream, query).await
            }
            (
                Upstream::Tls {
                    name,
                    verifier,
                    connector,
                    ..
                },
                DnsQueryTransportKind::Tls,
            ) => {
                let mut tls = match self.idle.take().await {
                    Some(tls) => tls,
                    None => {
                        let stream = self
                            .tunnel
                            .connect(address)
                            .await
                            .map_err(io::Error::other)?;
                        connector.connect(name.clone(), stream).await?
                    }
                };
                self.verify_peer(&tls, name, verifier)?;
                let reply = framed(&mut tls, query).await?;
                self.verify_peer(&tls, name, verifier)?;
                if reply[3] & 0x0f == 0 {
                    self.idle.offer(tls);
                }
                Ok(reply)
            }
            _ => Err(io::ErrorKind::Unsupported.into()),
        }
    }
}

impl Exchange {
    fn verify_peer(
        &self,
        tls: &TlsStream<xray_wireguard::TcpStream>,
        name: &ServerName<'_>,
        verifier: &WebPkiServerVerifier,
    ) -> io::Result<()> {
        if !self.tunnel.is_live() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let Some((leaf, chain)) = tls
            .get_ref()
            .1
            .peer_certificates()
            .and_then(|certs| certs.split_first())
        else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        verifier
            .verify_server_cert(leaf, chain, name, &[], UnixTime::now())
            .map_err(|error| io::Error::new(io::ErrorKind::PermissionDenied, error))?;
        Ok(())
    }
}

async fn framed(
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

#[cfg(test)]
#[tokio::test]
async fn framed_stream_requires_one_complete_matching_reply() -> io::Result<()> {
    let query =
        b"\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x03www\x04test\x00\x00\x01\x00\x01";
    let mut answer = query.to_vec();
    answer[2..4].copy_from_slice(&[0x81, 0x80]);
    answer[7] = 1;
    answer.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 20, 0, 4, 8, 8, 8, 8]);
    for change in [None, Some((0, 11)), Some((2, 0x83)), Some((13, b'x'))] {
        let mut reply = answer.clone();
        if let Some((index, byte)) = change {
            reply[index] = byte;
        }
        let (client, mut peer) = tokio::io::duplex(512);
        peer.write_u16(reply.len() as u16).await?;
        peer.write_all(&reply).await?;
        peer.shutdown().await?;
        let result = framed(client, query).await;
        if change.is_none() {
            assert_eq!(result?, answer);
        } else {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        }
        assert_eq!(usize::from(peer.read_u16().await?), query.len());
        let mut sent = Vec::new();
        peer.read_to_end(&mut sent).await?;
        assert_eq!(sent.as_slice(), query);
    }
    let (client, mut peer) = tokio::io::duplex(512);
    peer.write_u16(answer.len() as u16 + 1).await?;
    peer.write_all(&answer).await?;
    peer.shutdown().await?;
    assert_eq!(
        framed(client, query).await.unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
    Ok(())
}
