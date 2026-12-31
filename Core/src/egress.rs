use anyhow::Result;
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use xray_transport::{CachingDnsResolver, DnsResolver, SystemDnsResolver, TransportDialer};

struct HttpDns(Arc<CachingDnsResolver>);
impl reqwest::dns::Resolve for HttpDns {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let resolver = self.0.clone();
        Box::pin(async move {
            let result = resolver.resolve_all(name.as_str(), 0).await?;
            let addresses = result.socket_addrs().to_vec();
            Ok(Box::new(addresses.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

pub(crate) mod tunnel_dns;

pub(crate) struct NoFallback;
#[async_trait::async_trait]
impl DnsResolver for NoFallback {
    async fn resolve(
        &self,
        domain: &str,
        port: u16,
    ) -> Result<SocketAddr, xray_transport::TransportError> {
        Err(xray_transport::TransportError::NoResolvedAddress(
            domain.into(),
            port,
        ))
    }
}

#[derive(serde::Deserialize)]
pub struct PhysicalNetwork {
    pub interface: String,
    pub servers: Vec<IpAddr>,
}

pub struct Egress {
    pub dialer: Arc<TransportDialer>,
    pub resolver: Arc<CachingDnsResolver>,
    pub client: reqwest::Client,
    interface: Option<String>,
}

impl Egress {
    pub(crate) fn physical(self: &Arc<Self>) -> Option<Arc<Self>> {
        self.interface.as_ref().map(|_| self.clone())
    }

    pub(crate) fn rules_client(&self) -> Result<reqwest::Client> {
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(12))
            .redirect(reqwest::redirect::Policy::none());
        if let Some(iface) = &self.interface {
            builder = builder
                .interface(iface)
                .dns_resolver(Arc::new(HttpDns(self.resolver.clone())));
        }
        Ok(builder.build()?)
    }
}

pub fn initial() -> Result<Egress> {
    let network = match std::env::var("FASTWAY_TUN_EGRESS") {
        Ok(interface) => Some(PhysicalNetwork {
            interface,
            servers: std::env::var("FASTWAY_TUN_DNS")?
                .split(',')
                .map(str::parse)
                .collect::<Result<_, _>>()?,
        }),
        Err(_) => None,
    };
    configure(network)
}

#[cfg(feature = "mobile")]
pub(crate) fn mobile_source(url: &url::Url) -> bool {
    url.username().is_empty()
        && url.password().is_none()
        && (url.scheme() == "https"
            || (url.scheme() == "http"
                && match url.host() {
                    Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                    Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                    _ => false,
                }))
}

fn subscription_client() -> reqwest::ClientBuilder {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(12));
    #[cfg(feature = "mobile")]
    {
        // Subscription addresses may carry tokens. Never forward them in Referer.
        client
            .referer(false)
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() > 5
                    || !mobile_source(attempt.url())
                    || (attempt.url().scheme() == "http"
                        && attempt
                            .previous()
                            .iter()
                            .any(|from| from.scheme() == "https"))
                {
                    attempt.error("subscription redirect rejected")
                } else {
                    attempt.follow()
                }
            }))
    }
    #[cfg(not(feature = "mobile"))]
    client.redirect(reqwest::redirect::Policy::limited(5))
}

pub fn configure(network: Option<PhysicalNetwork>) -> Result<Egress> {
    let mut dialer = TransportDialer::system()?;
    let mut dns: Arc<dyn DnsResolver> = Arc::new(SystemDnsResolver);
    let mut http = subscription_client();
    let interface = network.as_ref().map(|net| net.interface.clone());
    if let Some(PhysicalNetwork {
        interface: iface,
        servers,
    }) = network
    {
        anyhow::ensure!(
            !iface.is_empty() && !servers.is_empty(),
            "missing physical network"
        );
        let servers = servers
            .into_iter()
            .map(|ip| xray_transport::NameServer::Socket(SocketAddr::new(ip, 53)))
            .collect();
        let opts = Arc::new(xray_transport::SocketOptions {
            interface: iface.clone(),
            ..Default::default()
        });
        let protector = Arc::new(xray_transport::SocketOptionsProtector::new(
            None, opts, None,
        ));
        dns = Arc::new(
            xray_transport::ConfiguredDnsResolver::new(
                xray_routing::DomainHostIndex::new(),
                servers,
                Arc::new(NoFallback),
            )
            .with_socket_protector(protector.clone()),
        );
        dialer = dialer.with_socket_protector(protector);
        http = http.interface(&iface);
    }
    let cache = Arc::new(CachingDnsResolver::with_ttl(dns, Duration::from_secs(30)));
    if interface.is_some() {
        http = http.dns_resolver(Arc::new(HttpDns(cache.clone())));
    }
    Ok(Egress {
        interface,
        dialer: Arc::new(dialer),
        resolver: cache,
        client: http.build()?,
    })
}
