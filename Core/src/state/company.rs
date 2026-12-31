use std::net::SocketAddr;

use tokio_util::sync::CancellationToken;

use super::*;
use crate::company::routes::Tunnel;

impl State {
    pub(crate) fn configure_company(&mut self) -> Result<()> {
        let physical = self.catalog.read().unwrap().egress.physical();
        self.company = crate::company::Company::from_environment(physical)?;
        Ok(())
    }

    async fn company_policy(
        &self,
        tunnel: &Tunnel,
        destination: &Destination,
        source: Option<Source>,
        network: Network,
        bind_policy: impl FnOnce(&CancellationToken),
    ) -> Result<(Option<IpAddr>, CancellationToken), DialError> {
        self.select_route(
            destination,
            source,
            network,
            Some(tunnel.resolver()),
            |catalog, selected, _, rule, address| {
                let mut routes = ArrayVec::new();
                catalog.routes(selected, &mut routes);
                let direct_conflict = matches!(routes.first(), Some(Route::Direct))
                    && rule.is_some_and(|rule| {
                        rule.split_once(',')
                            .is_none_or(|(kind, _)| kind.trim() != "MATCH")
                    });
                if matches!(routes.first(), Some(Route::Reject))
                    || direct_conflict
                    || network == Network::Udp && catalog.group_disables_udp(selected)
                {
                    return Err(DialError::Denied);
                }
                bind_policy(&catalog.route_epoch);
                Ok((address, catalog.route_epoch.clone()))
            },
        )
        .await?
    }

    async fn company_destination(
        &self,
        tunnel: &Tunnel,
        destination: &Destination,
        source: Option<Source>,
        network: Network,
        bind_policy: impl FnOnce(&CancellationToken),
    ) -> Result<(SocketAddr, CancellationToken), DialError> {
        let (resolved, policy) = self
            .company_policy(tunnel, destination, source, network, bind_policy)
            .await?;
        if let Some(IpAddr::V6(ip)) = destination.ip
            && let Some(mapped) = ip.to_ipv4_mapped()
        {
            let canonical = Destination::new(&mapped.to_string(), destination.port)
                .map_err(|_| DialError::Denied)?;
            self.company_policy(tunnel, &canonical, source, network, |_| {})
                .await?;
        }
        let remote = match destination.ip.map(|ip| ip.to_canonical()).or(resolved) {
            Some(ip) => SocketAddr::new(ip, destination.port),
            None => tunnel
                .resolver()
                .resolve(&destination.host, destination.port)
                .await
                .map_err(|_| DialError::Unavailable)?,
        };
        if policy.is_cancelled() {
            return Err(DialError::Denied);
        }
        Ok((remote, policy))
    }

    pub(super) async fn company_connect(
        &self,
        tunnel: &Tunnel,
        destination: &Destination,
        source: Option<Source>,
    ) -> Result<Dialed, DialError> {
        timeout(Duration::from_secs(8), async {
            let (remote, _) = self
                .company_destination(tunnel, destination, source, Network::Tcp, |_| {})
                .await?;
            let stream = tunnel
                .stack
                .connect(remote)
                .await
                .map_err(|_| DialError::Unavailable)?;
            Ok(Dialed {
                stream: Box::new(stream),
                watch: DownloadWatch::default(),
                trace: None,
                standby: None,
                refill: None,
                page_permit: None,
            })
        })
        .await
        .map_err(|_| DialError::Unavailable)?
    }

    pub(super) async fn company_datagram(
        &self,
        tunnel: &Tunnel,
        destination: Destination,
        source: Source,
        bind_policy: impl FnOnce(&CancellationToken),
    ) -> Result<datagrams::Flow> {
        timeout(Duration::from_secs(6), async {
            let (remote, policy) = self
                .company_destination(
                    tunnel,
                    &destination,
                    Some(source),
                    Network::Udp,
                    bind_policy,
                )
                .await?;
            let relay = Box::new(tunnel.stack.open_udp(remote).await?);
            Ok(datagrams::Flow {
                relay,
                policy,
                stats: self.stats.begin(destination, None),
            })
        })
        .await?
    }
}

#[cfg(test)]
mod tests;
