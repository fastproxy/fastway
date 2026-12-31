use std::{sync::Arc, time::Duration};

use anyhow::{Result, bail};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use super::{DialError, FlowStats, Route, State};
use crate::{
    config::Network,
    outbound::{
        Connector, Destination, MtlsFailure,
        datagram::{self, Datagram},
    },
    private_transport::Transport,
    process::Source,
};

pub(crate) struct Flow {
    pub relay: Box<dyn Datagram>,
    pub policy: CancellationToken,
    pub stats: FlowStats,
}

impl State {
    pub(crate) async fn open_datagram(
        &self,
        destination: Destination,
        source: Source,
        bind_policy: impl FnOnce(&CancellationToken),
    ) -> Result<Flow> {
        if let Some(company) = &self.company
            && company.routes.matches(&destination)
        {
            let tunnel = company.tunnel().ok_or(DialError::Denied)?;
            return Box::pin(self.company_datagram(&tunnel, destination, source, bind_policy))
                .await;
        }
        let (route, egress, policy, selection, mut trace) = self
            .plan(
                &destination,
                Some(source),
                Network::Udp,
                |catalog, selected, _, mut trace| {
                    let private = self.private.as_ref().map(|controller| {
                        let (choice, flows) =
                            controller.datagram_policy(&catalog.route_epoch, &destination);
                        (controller, choice, flows)
                    });
                    let wireguard = private
                        .as_ref()
                        .is_some_and(|(_, choice, _)| choice.transport == Transport::WireGuard);
                    let route = catalog.udp_route(selected, wireguard);
                    if let (Some(route), Some(trace)) = (&route, &mut trace) {
                        catalog.trace_adaptive(selected, route, trace);
                    }
                    let (selection, policy) = match (private, &route) {
                        (Some((controller, choice, flows)), Some(Route::Node(entry)))
                            if matches!(entry.connector, Some(Connector::FastwayMtls(_))) =>
                        {
                            (Some((controller, choice)), flows)
                        }
                        _ => (None, catalog.route_epoch.clone()),
                    };
                    // Publish the route while selection is locked, before opening
                    // a transport that may still be resolving DNS when it is revoked.
                    bind_policy(&policy);
                    (route, Arc::clone(&catalog.egress), policy, selection, trace)
                },
            )
            .await?;
        let open = async {
            let (name, node) = match route.as_ref().ok_or(DialError::Unavailable)? {
                Route::Direct => ("DIRECT", None),
                Route::Reject => bail!(DialError::Denied),
                Route::Node(entry) => {
                    let name = entry.key.name.as_ref();
                    if let Some(
                        connector @ (Connector::FastwayMtls(_)
                        | Connector::Auxiliary(_)
                        | Connector::Dedicated(_)),
                    ) = &entry.connector
                    {
                        let pinned = selection.and_then(|(_, choice)| {
                            (!choice.follows_profile()).then_some(choice.transport)
                        });
                        if pinned == Some(Transport::WireGuard) {
                            let relay = self.private_peers.datagram(&destination, &egress).await?;
                            return Ok((name, relay, None));
                        }
                        // Keep the TLS handshake state out of other UDP flows.
                        let (relay, negotiated) = Box::pin(self.private_peers.open_datagram(
                            connector,
                            pinned,
                            &destination,
                            &egress,
                        ))
                        .await?;
                        return Ok((name, relay, negotiated));
                    }
                    (
                        name,
                        Some(entry.source.as_deref().ok_or(DialError::Unavailable)?),
                    )
                }
            };
            Ok((
                name,
                datagram::open(node, &destination, &egress).await?,
                None,
            ))
        };
        let result = tokio::select! {
            biased;
            _ = policy.cancelled() => bail!(DialError::Denied),
            opened = timeout(Duration::from_secs(6), open) => opened.unwrap_or_else(|err| Err(err.into())),
        };
        // The WireGuard device can accept a packet before its handshake completes.
        if let Some((controller, choice)) = selection
            && choice.transport != Transport::WireGuard
        {
            let observed = match &result {
                Ok((_, _, Some(info))) => Ok(*info),
                Ok(_) => Err(MtlsFailure::Unavailable),
                Err(err) => Err(err
                    .downcast_ref::<MtlsFailure>()
                    .copied()
                    .unwrap_or(MtlsFailure::Connect)),
            };
            controller.observe(choice, observed);
        }
        let (name, relay, negotiated) = result?;
        if let Some(ref mut record) = trace {
            if let Some((_, choice)) = selection {
                record.record_private(choice);
            }
            record.multiplexed = negotiated.is_some_and(|(kind, _)| kind.multiplexed());
            if record.chain.len() == 1 && record.chain[0] != name {
                record.chain.insert(0, name.to_owned());
            }
        }
        Ok(Flow {
            relay,
            policy,
            stats: self.stats.begin(destination, trace),
        })
    }
}
