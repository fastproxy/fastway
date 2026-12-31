use super::{
    Catalog, Route, State,
    catalog::{Member, Target},
    network_error,
    private::{TrafficClass, traffic::Downloads},
    probes::{ProbeHistory, ProbeKey},
};
use crate::outbound::{Destination, MtlsFailure};
use std::{
    collections::{BTreeSet, HashMap},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

const SAMPLE_LIFETIME: Duration = Duration::from_secs(30 * 60);
pub(super) type Expirations = BTreeSet<(Instant, usize, usize)>;

pub(super) fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy)]
struct Estimate {
    value: u64,
    updated: Instant,
}

impl Estimate {
    fn recent(&self) -> bool {
        self.updated.elapsed() < SAMPLE_LIFETIME
    }

    fn record(previous: &mut Option<Self>, sample: u64) {
        let value = previous
            .filter(Self::recent)
            .map_or(sample, |old| (3 * old.value + sample + 2) / 4);
        *previous = Some(Self {
            value,
            updated: Instant::now(),
        });
    }
}

#[derive(Clone, Copy, Default)]
struct Path {
    member: usize,
    udp: bool,
    probe: Option<Option<u64>>,
    last_probe: u64,
    last_setup: u64,
    last_failure: u64,
    failures: u8,
    setup_ms: Option<Estimate>,
    download_rate: Option<Estimate>,
}

impl Path {
    fn excluded(&self) -> bool {
        self.probe == Some(None) || self.failures >= 2
    }

    fn latency(&self) -> u64 {
        match (self.probe.flatten(), self.setup_ms.map(|e| e.value)) {
            (Some(probe), Some(setup)) => probe.midpoint(setup),
            (Some(ms), None) | (None, Some(ms)) => ms,
            (None, None) => u64::MAX,
        }
    }

    fn speed(&self) -> Option<u64> {
        self.download_rate.map(|e| e.value)
    }

    fn expiry(&self, group: usize) -> Option<(Instant, usize, usize)> {
        let first = [self.setup_ms, self.download_rate]
            .into_iter()
            .flatten()
            .map(|e| e.updated)
            .min()?;
        Some((first + SAMPLE_LIFETIME, group, self.member))
    }

    fn expire(&mut self) {
        self.setup_ms = self.setup_ms.filter(Estimate::recent);
        self.download_rate = self.download_rate.filter(Estimate::recent);
    }

    fn probe(&mut self, history: &ProbeHistory) {
        if history.last_id <= self.last_probe {
            return;
        }
        self.last_probe = history.last_id;
        self.probe = Some(history.score());
        if history.latest().is_some() && history.last_id > self.last_failure {
            self.failures = 0;
        }
    }

    fn setup(&mut self, id: u64, elapsed: Option<Duration>) {
        if id <= self.last_setup.max(self.last_probe) {
            return;
        }
        self.last_setup = id;
        if let Some(elapsed) = elapsed {
            if self.failures < 2 {
                self.failures = 0;
            }
            Estimate::record(&mut self.setup_ms, elapsed.as_millis() as u64);
        } else {
            self.last_failure = id;
            self.failures = self.failures.saturating_add(1);
        }
    }
}

#[derive(Default)]
pub(super) struct Pool {
    paths: HashMap<ProbeKey, Path>,
    latency: BTreeSet<(u64, usize)>,
    udp: BTreeSet<(u64, usize)>,
    bulk: BTreeSet<(std::cmp::Reverse<u64>, usize)>,
    downloads: Downloads,
}

impl Pool {
    pub fn new(catalog: &Catalog, members: &[Member], previous: Option<&Self>) -> Self {
        let mut pool = Self::default();
        for (index, member) in members.iter().enumerate() {
            let (Some(key), Target::Node(node)) = (&member.probe, &member.target) else {
                continue;
            };
            let mut path = previous
                .and_then(|old| old.paths.get(key))
                .copied()
                .unwrap_or_default();
            path.member = index;
            path.udp = catalog.node_udp(&catalog.nodes[node]);
            path.expire();
            if let Some(history) = catalog.history.get(key) {
                path.probe(history);
            }
            pool.insert(path);
            pool.paths.insert(key.clone(), path);
        }
        if let Some(old) = previous
            && old.paths.len() == pool.paths.len()
            && pool.paths.keys().all(|key| old.paths.contains_key(key))
        {
            pool.downloads = old.downloads.clone();
        }
        pool
    }

    pub fn expirations(&self, group: usize) -> impl Iterator<Item = (Instant, usize, usize)> {
        self.paths
            .values()
            .filter_map(move |path| path.expiry(group))
    }

    fn insert(&mut self, path: Path) {
        if path.excluded() {
            return;
        }
        let rank = (path.latency(), path.member);
        self.latency.insert(rank);
        if path.udp {
            self.udp.insert(rank);
        }
        if let Some(speed) = path.speed() {
            self.bulk.insert((std::cmp::Reverse(speed), path.member));
        }
    }

    fn update(&mut self, key: &ProbeKey, change: impl FnOnce(&mut Path)) -> bool {
        let Some(path) = self.paths.get_mut(key) else {
            return false;
        };
        let old = *path;
        change(path);
        let new = *path;
        if old.excluded() == new.excluded()
            && old.latency() == new.latency()
            && old.speed() == new.speed()
        {
            return false;
        }
        let old_bulk = self.bulk_winner();
        let rank = (old.latency(), old.member);
        self.latency.remove(&rank);
        self.udp.remove(&rank);
        if let Some(speed) = old.speed() {
            self.bulk.remove(&(std::cmp::Reverse(speed), old.member));
        }
        self.insert(new);
        old.excluded() != new.excluded() || old_bulk != self.bulk_winner()
    }

    pub fn record_probe(&mut self, key: &ProbeKey, history: &ProbeHistory) -> bool {
        self.update(key, |path| path.probe(history))
    }

    pub fn excluded(&self, member: &Member) -> bool {
        member
            .probe
            .as_ref()
            .and_then(|key| self.paths.get(key))
            .is_some_and(Path::excluded)
    }

    pub fn primary(
        &self,
        current: Option<usize>,
        members: &[Member],
        tolerance: u64,
    ) -> Option<usize> {
        let &(score, winner) = self.latency.first()?;
        if let Some(index) = current
            && let Some(key) = &members[index].probe
            && let Some(path) = self.paths.get(key)
            && !path.excluded()
            && path.latency() != u64::MAX
            && path.latency() <= score.saturating_add(tolerance)
        {
            return Some(index);
        }
        Some(winner)
    }

    pub fn bulk_winner(&self) -> Option<usize> {
        self.bulk.first().map(|&(_, i)| i)
    }

    pub fn udp_winner(&self) -> Option<usize> {
        self.udp.first().map(|&(_, i)| i)
    }
}

pub(super) struct Observation {
    group: usize,
    key: ProbeKey,
    epoch: CancellationToken,
    id: u64,
    pub traffic: TrafficClass,
}

impl State {
    pub(super) fn routing_catalog(&self) -> std::sync::RwLockReadGuard<'_, Catalog> {
        let catalog = self.catalog.read().unwrap();
        if !catalog
            .expirations
            .first()
            .is_some_and(|&(at, _, _)| at <= Instant::now())
        {
            return catalog;
        }
        drop(catalog);
        self.catalog.write().unwrap().expire_estimates();
        self.catalog.read().unwrap()
    }
}

impl Catalog {
    fn expire_estimates(&mut self) {
        let now = Instant::now();
        while let Some(&(at, index, member)) = self.expirations.first() {
            if at > now {
                break;
            }
            self.expirations.pop_first();
            let name = &self.profile.groups[index].config.name;
            let group = self.groups.get_mut(name).unwrap();
            let key = group.members[member].probe.as_ref().unwrap();
            let pool = group.adaptive.as_mut().unwrap();
            let changed = pool.update(key, Path::expire);
            self.expirations.extend(pool.paths[key].expiry(index));
            if self.update_ranking(index) || changed {
                self.revision += 1;
            }
        }
    }

    pub fn trace_adaptive(&self, name: &Target, route: &Route, trace: &mut super::Trace) {
        let (Target::Named(name), Route::Node(node)) = (name, route) else {
            return;
        };
        let Some(group) = self.groups.get(name) else {
            return;
        };
        let Some(pool) = &group.adaptive else {
            return;
        };
        for i in [group.primary_index(), group.bulk_index(), pool.udp_winner()]
            .into_iter()
            .flatten()
        {
            let member = &group.members[i];
            if matches!(&member.target, Target::Node(key) if *key == node.key) {
                trace.chain.insert(0, member.label.clone());
                break;
            }
        }
    }

    pub fn adaptive_route(
        &self,
        target: &Target,
        destination: &Destination,
    ) -> Option<(Route, Observation)> {
        let Target::Named(name) = target else {
            return None;
        };
        let group = self.groups.get(name)?;
        let pool = group.adaptive.as_ref()?;
        let traffic = pool.downloads.classify(destination);
        let index = match traffic {
            TrafficClass::Learned | TrafficClass::Download | TrafficClass::Video => {
                group.bulk_index()
            }
            _ => group.primary_index(),
        }?;
        let member = &group.members[index];
        let Target::Node(key) = &member.target else {
            return None;
        };
        Some((
            Route::Node(self.nodes[key].clone()),
            Observation {
                group: group.index,
                key: member.probe.clone()?,
                epoch: self.route_epoch.clone(),
                id: next_id(),
                traffic,
            },
        ))
    }

    fn observe(&mut self, observation: &Observation, change: impl FnOnce(&mut Pool) -> bool) {
        if observation.epoch.is_cancelled() {
            return;
        }
        let name = &self.profile.groups[observation.group].config.name;
        let pool = self
            .groups
            .get_mut(name)
            .unwrap()
            .adaptive
            .as_mut()
            .unwrap();
        let needs_expiry = pool.paths[&observation.key]
            .expiry(observation.group)
            .is_none();
        let changed = change(pool);
        if needs_expiry {
            self.expirations
                .extend(pool.paths[&observation.key].expiry(observation.group));
        }
        if self.update_ranking(observation.group) || changed {
            self.revision += 1;
        }
    }

    pub fn record_setup(&mut self, observation: &Observation, elapsed: Option<Duration>) {
        self.observe(observation, |pool| {
            pool.update(&observation.key, |path| path.setup(observation.id, elapsed))
        });
    }

    pub fn record_download(
        &mut self,
        observation: Observation,
        target: Destination,
        elapsed: Duration,
        bytes: usize,
    ) {
        let speed = bytes as u64 * 1000 / (elapsed.as_millis() as u64).max(1);
        self.observe(&observation, |pool| {
            if observation.traffic == TrafficClass::General {
                pool.downloads.remember(target);
            }
            pool.update(&observation.key, |path| {
                Estimate::record(&mut path.download_rate, speed)
            })
        });
    }
}

pub(super) fn private_failure(error: Option<MtlsFailure>) -> bool {
    matches!(
        error,
        Some(MtlsFailure::Tcp(_) | MtlsFailure::Tls(_) | MtlsFailure::Quic)
    )
}

pub(super) fn setup_failure(error: &anyhow::Error) -> bool {
    use xray_core_rs::CoreError;
    use xray_proxy::outbound::{HttpClientError, SocksClientError};
    use xray_transport::TransportError;
    if error.is::<tokio::time::error::Elapsed>() {
        return true;
    }
    match error.downcast_ref::<CoreError>() {
        Some(CoreError::Http(HttpClientError::ConnectionClosed)) => true,
        Some(
            CoreError::Http(HttpClientError::Io(kind))
            | CoreError::Socks(SocksClientError::Io(kind)),
        ) => network_error(*kind),
        Some(CoreError::Io(error)) => network_error(error.kind()),
        other => {
            let transport = match other {
                Some(CoreError::Transport(error)) => Some(error),
                _ => error.downcast_ref::<TransportError>(),
            };
            match transport {
                Some(TransportError::Tcp(error) | TransportError::Tls(error)) => {
                    network_error(error.kind())
                }
                _ => error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| network_error(e.kind())),
            }
        }
    }
}
