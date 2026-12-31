use super::{DialError, Entry, ROUTE_ATTEMPTS, Route};
use crate::{
    egress::Egress,
    outbound::{BoxStream, Connector, Destination, MtlsFailure, MuxConnector, direct},
};
use arrayvec::ArrayVec;
use futures_util::{StreamExt, stream::FuturesUnordered};
use std::{sync::Arc, time::Duration};
use tokio::time::{sleep, timeout};

const STAGGER: Duration = Duration::from_millis(400);

pub(super) async fn dial_node(
    node: &Entry,
    destination: &Destination,
    egress: &Egress,
) -> Option<BoxStream> {
    try_dial_node(node, destination, egress).await.ok()
}

pub(super) async fn try_dial_node(
    node: &Entry,
    destination: &Destination,
    egress: &Egress,
) -> anyhow::Result<BoxStream> {
    let connector = node.connector.as_ref().ok_or(DialError::Unavailable)?;
    timeout(
        Duration::from_secs(6),
        connector.connect(destination, &egress.dialer, egress.resolver.as_ref()),
    )
    .await?
}

fn has_private_gateway(routes: &[Route]) -> bool {
    routes
        .iter()
        .any(|route| matches!(route, Route::Node(node) if node.kind == "fastway-mtls"))
}

pub(super) async fn connect<'a>(
    routes: &'a [Route],
    race_nodes: bool,
    mux: Option<&Arc<MuxConnector>>,
    destination: &Destination,
    egress: &Egress,
) -> Result<(Option<&'a Entry>, BoxStream, bool), DialError> {
    if race_nodes && !has_private_gateway(routes) {
        return race(routes, mux, destination, egress).await;
    }
    for route in routes {
        match route {
            Route::Direct => {
                return direct(destination, &egress.dialer, egress.resolver.as_ref())
                    .await
                    .map(|stream| (None, stream, false))
                    .map_err(|_| DialError::Unavailable);
            }
            Route::Reject => return Err(DialError::Denied),
            Route::Node(node) => match try_dial_node(node, destination, egress).await {
                Ok(stream) => {
                    let multiplexed = matches!(&node.connector, Some(Connector::Auxiliary(peer)) if peer.kind.multiplexed());
                    return Ok((Some(node), stream, multiplexed));
                }
                Err(error) if node.kind == "fastway-mtls" => {
                    if !matches!(&node.connector, Some(Connector::FastwayMtls(_)))
                        || !error
                            .downcast_ref::<MtlsFailure>()
                            .is_some_and(|reason| reason.unreachable())
                    {
                        return Err(DialError::Unavailable);
                    }
                }
                Err(_) => {}
            },
        }
    }
    Err(DialError::Unavailable)
}

fn next_endpoint(waiting: &[&Entry], active: &[&Entry]) -> Option<usize> {
    waiting.iter().position(|candidate| {
        active
            .iter()
            .all(|other| other.endpoint != candidate.endpoint)
    })
}

async fn race<'a>(
    routes: &'a [Route],
    mut mux: Option<&Arc<MuxConnector>>,
    destination: &Destination,
    egress: &Egress,
) -> Result<(Option<&'a Entry>, BoxStream, bool), DialError> {
    let mut waiting = ArrayVec::<&Entry, ROUTE_ATTEMPTS>::new();
    for route in routes {
        let Route::Node(node) = route else {
            return Err(DialError::Unavailable);
        };
        waiting.push(node);
    }
    let mut active = ArrayVec::<&Entry, ROUTE_ATTEMPTS>::new();
    let mut attempts = FuturesUnordered::new();
    loop {
        if let Some(index) = next_endpoint(&waiting, &active) {
            let node = waiting.remove(index);
            active.push(node);
            let pool = mux.take();
            attempts.push(async move {
                if let Some(pool) = pool
                    && let Some(stream) = pool.try_open(destination, egress, STAGGER).await
                {
                    return (node, Some(stream), true);
                }
                (node, dial_node(node, destination, egress).await, false)
            });
        }
        let (node, stream, multiplexed) = tokio::select! {
            biased;
            result = attempts.next() => result.ok_or(DialError::Unavailable)?,
            _ = sleep(STAGGER), if next_endpoint(&waiting, &active).is_some() => continue,
        };
        if let Some(stream) = stream {
            return Ok((Some(node), stream, multiplexed));
        }
        active.retain(|other| other.id != node.id);
    }
}
