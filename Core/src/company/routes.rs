use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
};

use anyhow::{Result, ensure};
use bytes::Bytes;
use ipnet::Ipv4Net;
use tokio_util::sync::CancellationToken;
use xray_transport::{CachingDnsResolver, DnsResolver};
use xray_wireguard::{Netstack, NetstackPackets};

use crate::{egress::NoFallback, openconnect::Link, outbound::Destination};

mod dns;

pub(crate) struct Routes {
    pub(super) domains: Vec<String>,
    networks: Vec<Ipv4Net>,
}

impl Routes {
    pub(crate) fn parse(json: &str) -> Result<Self> {
        ensure!(json.len() <= 4096, "company routes too large");
        let entries: Vec<String> =
            serde_json::from_str(json).map_err(|_| anyhow::anyhow!("invalid company routes"))?;
        ensure!(
            (1..=64).contains(&entries.len()),
            "invalid company route count"
        );
        let mut domains = Vec::new();
        let mut networks = Vec::new();
        for entry in entries {
            if let Ok(net) = entry.parse::<Ipv4Net>() {
                ensure!(
                    net.prefix_len() > 0 && net.trunc().to_string() == entry,
                    "invalid company network"
                );
                networks.push(net);
            } else {
                ensure!(
                    entry.len() <= 253
                        && entry
                            .rsplit_once('.')
                            .is_some_and(|(_, last)| last.bytes().any(|b| b.is_ascii_lowercase()))
                        && entry.split('.').all(|label| {
                            (1..=63).contains(&label.len())
                                && !label.starts_with('-')
                                && !label.ends_with('-')
                                && label.bytes().all(|b| {
                                    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'
                                })
                        }),
                    "invalid company DNS suffix"
                );
                domains.push(entry);
            }
        }
        Ok(Self { domains, networks })
    }

    pub(crate) fn matches(&self, target: &Destination) -> bool {
        match target.ip.map(|ip| ip.to_canonical()) {
            Some(IpAddr::V4(ip)) => self.networks.iter().any(|net| net.contains(&ip)),
            Some(IpAddr::V6(_)) => false,
            None => self.domains.iter().any(|domain| {
                target.host == *domain
                    || target
                        .host
                        .strip_suffix(domain)
                        .is_some_and(|s| s.ends_with('.'))
            }),
        }
    }
}

pub(crate) struct Tunnel {
    pub(crate) stack: Netstack,
    pub(super) dns: Option<CachingDnsResolver>,
    stop: CancellationToken,
}

impl Tunnel {
    pub(crate) fn start(link: Link) -> Result<Arc<Self>> {
        let Link {
            address,
            mtu,
            dns,
            socket,
        } = link;
        let (
            stack,
            NetstackPackets {
                mut outgoing,
                incoming,
            },
        ) = Netstack::start(vec![address.into()], mtu)?;
        let dns = dns.map(|ip| dns::resolver(stack.clone(), SocketAddr::from((ip, 53))));
        let stop = CancellationToken::new();
        let tunnel = Arc::new(Self {
            stack: stack.clone(),
            dns,
            stop: stop.clone(),
        });
        tokio::spawn(async move {
            let upload = async {
                while let Some(packet) = outgoing.recv().await {
                    if socket.send(&packet).await.ok() != Some(packet.len()) {
                        break;
                    }
                }
            };
            let download = async {
                let mut buf = vec![0; usize::from(mtu) + 1];
                while let Ok(size) = socket.recv(&mut buf).await {
                    if size == 0 {
                        break;
                    }
                    if size < buf.len()
                        && buf[0] >> 4 == 4
                        && incoming
                            .send(Bytes::copy_from_slice(&buf[..size]))
                            .await
                            .is_err()
                    {
                        break;
                    }
                }
            };
            tokio::select! {
                biased;
                _ = stop.cancelled() => {},
                _ = upload => {},
                _ = download => {},
            }
            stack.close();
            stop.cancel();
        });
        Ok(tunnel)
    }

    pub(crate) fn resolver(&self) -> &dyn DnsResolver {
        match &self.dns {
            Some(resolver) => resolver,
            None => &NoFallback,
        }
    }

    pub(crate) fn close(&self) {
        self.stack.close();
        self.stop.cancel();
    }

    pub(crate) async fn closed(&self) {
        self.stop.cancelled().await;
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.close();
    }
}
