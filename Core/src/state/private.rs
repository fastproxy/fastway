use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
};

use serde::Serialize;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::State;
use crate::{
    outbound::{Destination, MtlsFailure},
    private_transport::Transport,
};

pub(super) mod benchmark;
mod ranking;
pub(super) mod traffic;
use ranking::{Comparison, Objective};
pub(crate) use traffic::DownloadWatch;
pub(super) use traffic::TrafficClass;

const HISTORY: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Policy {
    Profile,
    Traffic,
    Manual(Transport),
    Automatic(Objective),
}

impl Policy {
    fn parse(mode: &str, id: Option<&str>) -> Option<Self> {
        Some(match (mode, id) {
            ("default", None) => Self::Profile,
            ("traffic", None) => Self::Traffic,
            ("manual", Some(id)) => Self::Manual(Transport::parse(id)?),
            ("smart", None) => Self::Automatic(Objective::Smart),
            ("fastest", None) => Self::Automatic(Objective::Fastest),
            ("latency", None) => Self::Automatic(Objective::Latency),
            ("stable", None) => Self::Automatic(Objective::Stable),
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Profile => "default",
            Self::Traffic => "traffic",
            Self::Manual(_) => "manual",
            Self::Automatic(Objective::Smart) => "smart",
            Self::Automatic(Objective::Fastest) => "fastest",
            Self::Automatic(Objective::Latency) => "latency",
            Self::Automatic(Objective::Stable) => "stable",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Choice {
    pub(super) transport: Transport,
    pub(super) traffic: Option<TrafficClass>,
    policy: Policy,
    pub(super) epoch: u64,
}

impl Choice {
    pub(super) fn follows_profile(self) -> bool {
        self.policy == Policy::Profile
    }

    pub(super) fn by_traffic(self) -> bool {
        self.policy == Policy::Traffic
    }
}

#[derive(Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Sample {
    at: u64,
    attempts: u8,
    successes: u8,
    reused: u8,
    ttfb_ms: Option<f64>,
    jitter_ms: Option<f64>,
    download_mbps: Option<f64>,
    upload_mbps: Option<f64>,
    failure: Option<&'static str>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    id: &'static str,
    label: &'static str,
    multiplexed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    udp_port: Option<u16>,
    attempts: u64,
    successes: u64,
    reused: u64,
    last_failure: Option<&'static str>,
    history: VecDeque<Sample>,
}

impl Row {
    fn new(transport: Transport, ports: UdpPorts) -> Self {
        Self {
            id: transport.id(),
            label: transport.label(),
            udp_port: match transport {
                Transport::Hy2 => Some(ports.hy2),
                Transport::WireGuard => ports.wireguard,
                t if t.listener() == crate::private_transport::Listener::Quic => Some(ports.quic),
                _ => None,
            },
            multiplexed: transport.multiplexed(),
            attempts: 0,
            successes: 0,
            reused: 0,
            last_failure: None,
            history: VecDeque::new(),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Snapshot {
    configured: &'static str,
    mode: &'static str,
    selected: &'static str,
    negotiated: Option<&'static str>,
    #[serde(rename = "trafficClass", skip_serializing_if = "Option::is_none")]
    traffic_class: Option<TrafficClass>,
    running: bool,
    completed: usize,
    total: usize,
    rows: Vec<Row>,
}

fn failure_code(failure: MtlsFailure) -> &'static str {
    match failure {
        MtlsFailure::Tcp(_) => "tcp",
        MtlsFailure::Tls(_) => "tls",
        MtlsFailure::Quic => "quic",
        MtlsFailure::Connect => "connect",
        MtlsFailure::Unavailable => "unavailable",
    }
}

#[derive(Clone, Copy)]
struct UdpPorts {
    quic: u16,
    hy2: u16,
    wireguard: Option<u16>,
}

struct Session {
    ports: UdpPorts,
    choice: Choice,
    negotiated: Option<(Transport, Option<TrafficClass>)>,
    downloads: traffic::Downloads,
    rows: BTreeMap<Transport, Row>,
    running: Option<CancellationToken>,
    datagram_flows: Option<CancellationToken>,
    completed: usize,
    total: usize,
    comparison: Option<Comparison>,
    hold_until: Option<Instant>,
    expires: Option<Instant>,
}

impl Session {
    fn new(policy: Policy, epoch: u64, ports: UdpPorts) -> Self {
        Self {
            ports,
            choice: Choice {
                transport: match policy {
                    Policy::Manual(transport) => transport,
                    _ => Transport::H2,
                },
                policy,
                traffic: None,
                epoch,
            },
            negotiated: None,
            downloads: Default::default(),
            rows: Transport::ALL
                .iter()
                .filter(|&&t| t != Transport::WireGuard || ports.wireguard.is_some())
                .map(|&t| (t, Row::new(t, ports)))
                .collect(),
            running: None,
            datagram_flows: None,
            completed: 0,
            total: 0,
            comparison: None,
            hold_until: None,
            expires: None,
        }
    }

    fn refresh(&mut self) {
        if self.choice.by_traffic() {
            self.downloads.expire();
        } else if matches!(self.choice.policy, Policy::Automatic(_)) {
            let now = Instant::now();
            if self.expires.is_some_and(|expiry| now >= expiry)
                || self.hold_until.is_some_and(|end| now >= end)
            {
                self.select(self.choice.policy);
            }
        }
    }

    fn snapshot(&mut self) -> Snapshot {
        self.refresh();
        Snapshot {
            configured: Transport::H2.id(),
            mode: self.choice.policy.name(),
            selected: self.choice.transport.id(),
            negotiated: self.negotiated.map(|(kind, _)| kind.id()),
            traffic_class: self.negotiated.and_then(|(_, class)| class),
            running: self.running.is_some(),
            completed: self.completed,
            total: self.total,
            rows: self.rows.values().cloned().collect(),
        }
    }

    fn select(&mut self, policy: Policy) {
        let current = self.choice.transport;
        let changed = self.choice.policy != policy;
        let now = Instant::now();
        let expired = self.expires.is_some_and(|end| now >= end);
        if changed || expired {
            self.hold_until = None;
            self.expires = None;
        }
        let transport = match policy {
            Policy::Profile | Policy::Traffic => Transport::H2,
            Policy::Manual(target) => target,
            Policy::Automatic(objective) => {
                if self.hold_until.is_some_and(|end| now < end) {
                    return;
                }
                self.hold_until = None;
                let incumbent = if changed || expired {
                    Transport::H2
                } else {
                    current
                };
                if let Some(comparison) = &self.comparison
                    && let Some(winner) = comparison.pick(objective, incumbent)
                {
                    self.expires = Some(comparison.expires());
                    if incumbent != winner {
                        self.hold_until = Some(now + ranking::HOLD);
                    }
                    winner
                } else {
                    incumbent
                }
            }
        };
        if changed || current != transport {
            self.stop_datagram_flows();
            self.choice = Choice {
                transport,
                traffic: None,
                policy,
                epoch: self.choice.epoch + 1,
            };
            self.negotiated = None;
            self.downloads = Default::default();
        }
    }

    fn choice_for(&mut self, destination: &Destination) -> Choice {
        self.refresh();
        if matches!(self.choice.policy, Policy::Automatic(_))
            && destination.ip.is_some_and(|ip| ip.is_ipv6())
            && matches!(
                self.choice.transport,
                Transport::WireGuard | Transport::Socks4a | Transport::Socks4
            )
        {
            return Choice {
                transport: Transport::H2,
                ..self.choice
            };
        }
        if !self.choice.by_traffic() {
            return self.choice;
        }
        let class = self.downloads.classify(destination);
        Choice {
            transport: class.transport(),
            traffic: Some(class),
            ..self.choice
        }
    }

    fn stop_datagram_flows(&mut self) {
        if let Some(token) = self.datagram_flows.take() {
            token.cancel();
        }
    }

    fn cancel(&mut self) {
        if let Some(token) = self.running.take() {
            token.cancel();
        }
    }
}

pub(super) struct Controller(Arc<Mutex<Session>>);

impl Controller {
    pub(super) fn new(quic: u16, hy2: u16, wireguard: Option<u16>) -> Self {
        Self(Arc::new(Mutex::new(Session::new(
            Policy::Profile,
            0,
            UdpPorts {
                quic,
                hy2,
                wireguard,
            },
        ))))
    }

    pub(super) fn choice(&self) -> Choice {
        let mut session = self.0.lock().unwrap();
        session.refresh();
        session.choice
    }

    pub(super) fn choice_for(&self, destination: &Destination) -> Choice {
        self.0.lock().unwrap().choice_for(destination)
    }

    // Route changes invalidate the parent token. Changing only the private
    // transport must also retire its UDP flows, without touching DIRECT.
    pub(super) fn datagram_policy(
        &self,
        routes: &CancellationToken,
        destination: &Destination,
    ) -> (Choice, CancellationToken) {
        let mut session = self.0.lock().unwrap();
        let choice = session.choice_for(destination);
        if let Some(token) = &session.datagram_flows
            && !token.is_cancelled()
        {
            return (choice, token.clone());
        }
        let token = routes.child_token();
        session.datagram_flows = Some(token.clone());
        (choice, token)
    }

    pub(super) fn observe(&self, choice: Choice, result: Result<(Transport, bool), MtlsFailure>) {
        let mut session = self.0.lock().unwrap();
        if choice.epoch != session.choice.epoch {
            return;
        }
        let actual = result.map_or(choice.transport, |(actual, _)| actual);
        let row = session.rows.get_mut(&actual).unwrap();
        row.attempts += 1;
        match result {
            Ok((_, reused)) => {
                row.successes += 1;
                row.reused += u64::from(reused);
                session.negotiated = Some((actual, choice.traffic));
            }
            Err(failure) => row.last_failure = Some(failure_code(failure)),
        }
    }

    pub(super) fn network_changed(&self) {
        let mut session = self.0.lock().unwrap();
        session.cancel();
        session.stop_datagram_flows();
        *session = Session::new(
            session.choice.policy,
            session.choice.epoch + 1,
            session.ports,
        );
    }

    fn begin(&self, total: usize) -> Option<(CancellationToken, Snapshot)> {
        let mut session = self.0.lock().unwrap();
        if session.running.is_some() {
            return None;
        }
        let token = CancellationToken::new();
        session.running = Some(token.clone());
        session.completed = 0;
        session.total = total;
        Some((token, session.snapshot()))
    }

    fn publish(&self, token: &CancellationToken, transport: Transport, sample: Sample) {
        let mut session = self.0.lock().unwrap();
        if token.is_cancelled() {
            return;
        }
        let history = &mut session.rows.get_mut(&transport).unwrap().history;
        if history.len() == HISTORY {
            history.pop_front();
        }
        history.push_back(sample);
        session.completed += 1;
    }

    fn finish(&self, token: &CancellationToken, samples: Vec<(Transport, Sample)>) {
        let mut session = self.0.lock().unwrap();
        if token.is_cancelled() {
            return;
        }
        session.running = None;
        session.comparison = Some(Comparison::new(samples));
        let policy = session.choice.policy;
        session.select(policy);
    }
}

impl State {
    pub(crate) fn private_status(&self) -> Option<Snapshot> {
        Some(self.private.as_ref()?.0.lock().unwrap().snapshot())
    }

    pub(crate) fn select_private(
        &self,
        mode: &str,
        id: Option<&str>,
    ) -> Result<Option<Snapshot>, ()> {
        let policy = Policy::parse(mode, id).ok_or(())?;
        let Some(controller) = &self.private else {
            return Ok(None);
        };
        let mut catalog = self.catalog.write().unwrap();
        let mut session = controller.0.lock().unwrap();
        match policy {
            Policy::Traffic if session.ports.wireguard.is_none() => return Err(()),
            Policy::Manual(kind) if !session.rows.contains_key(&kind) => return Err(()),
            _ => {}
        }
        session.select(policy);
        let status = session.snapshot();
        catalog.sync_private(session.choice);
        Ok(Some(status))
    }

    pub(crate) fn private_wireguard(&self) -> bool {
        self.private_peers.wireguard_port().is_some()
    }

    pub(crate) fn compare_private(
        self: &Arc<Self>,
        transports: Vec<Transport>,
    ) -> Result<Option<Snapshot>, ()> {
        let Some(controller) = &self.private else {
            return Ok(None);
        };
        if transports.contains(&Transport::WireGuard) && !self.private_wireguard() {
            return Err(());
        }
        let (token, snapshot) = controller.begin(transports.len()).ok_or(())?;
        let state = Arc::clone(self);
        tokio::spawn(async move {
            let controller = state.private.as_ref().unwrap();
            let mut samples = Vec::with_capacity(transports.len());
            for transport in transports {
                let sample = tokio::select! {
                    biased;
                    _ = token.cancelled() => return,
                    sample = benchmark::measure(&state, transport) => sample,
                };
                controller.publish(&token, transport, sample);
                samples.push((transport, sample));
            }
            controller.finish(&token, samples);
            state
                .catalog
                .write()
                .unwrap()
                .sync_private(controller.choice());
        });
        Ok(Some(snapshot))
    }

    pub(crate) fn reset_private_history(&self) -> Option<Snapshot> {
        let controller = self.private.as_ref()?;
        let mut catalog = self.catalog.write().unwrap();
        controller.network_changed();
        catalog.sync_private(controller.choice());
        self.private_status()
    }

    pub(crate) fn cancel_private(&self) -> Option<Snapshot> {
        let mut session = self.private.as_ref()?.0.lock().unwrap();
        session.cancel();
        Some(session.snapshot())
    }
}

#[cfg(test)]
mod tests;
