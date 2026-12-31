use super::{
    State,
    catalog::{Catalog, Entry, NodeKey},
    service::{Candidate, confirmed},
};
use crate::{
    config::{Group, Mode, checked_url},
    egress::Egress,
    outbound::{Connector, Destination, MuxConnector},
};
use anyhow::{Context, Result, ensure};
use arrayvec::ArrayVec;
use futures_util::{StreamExt, future::join_all, stream};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex as SyncMutex, Weak,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Notify, OnceCell};
use tokio::time::Instant as Deadline;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Semaphore,
    time::timeout,
};
use tokio_rustls::TlsConnector;
use tokio_util::sync::CancellationToken;
use url::Url;

const PROBE_URL: &str = "https://cp.cloudflare.com/generate_204";
const CONCURRENCY: usize = 8;
const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Hash, PartialEq, Eq)]
pub(super) struct ProbeSpec {
    url: Url,
    expected: Option<u16>,
    method: http::Method,
}

impl ProbeSpec {
    pub fn new(group: Option<&Group>) -> Result<Arc<Self>> {
        let url = group
            .and_then(|g| g.config.url.as_deref())
            .unwrap_or(PROBE_URL);
        let expected = group.and_then(|g| g.config.expected_status);
        Ok(Arc::new(Self {
            url: checked_url(url)?,
            expected,
            method: http::Method::GET,
        }))
    }
}

struct ServiceChecks {
    codex: ProbeSpec,
    robots: ProbeSpec,
    homepage: ProbeSpec,
}

impl ServiceChecks {
    fn new() -> Self {
        let check = |url, method| ProbeSpec {
            url: Url::parse(url).unwrap(),
            expected: Some(200),
            method,
        };
        Self {
            codex: check("https://chatgpt.com/codex/", http::Method::HEAD),
            robots: check("https://openai.com/robots.txt", http::Method::GET),
            homepage: check("https://openai.com/", http::Method::HEAD),
        }
    }
}

/// A refreshed connector or a new egress invalidates old results, even if
/// an earlier probe is still running when the change is published.
#[derive(Clone, Hash, PartialEq, Eq)]
pub(super) struct ProbeKey {
    entry: u64,
    generation: u64,
    spec: Arc<ProbeSpec>,
}

#[derive(Default)]
pub(super) struct ProbeIndex {
    entries: HashMap<ProbeKey, Arc<Entry>>,
    affected: HashMap<ProbeKey, Vec<usize>>,
    pub by_node: HashMap<u64, ProbeKey>,
    automatic: HashMap<ProbeKey, Duration>,
}

impl ProbeIndex {
    pub fn add(
        &mut self,
        entry: &Arc<Entry>,
        idx: usize,
        group: &Group,
        spec: Arc<ProbeSpec>,
        generation: u64,
    ) -> ProbeKey {
        let key = ProbeKey {
            entry: entry.id,
            generation,
            spec,
        };
        self.entries.insert(key.clone(), entry.clone());
        let groups = self.affected.entry(key.clone()).or_default();
        groups.push(idx);
        // Subgroups may be built before the earlier group that uses them.
        if groups[0] > idx {
            let last = groups.len() - 1;
            groups.swap(0, last);
        }
        // Provider health checks use the first group in configuration order
        // that actually contains the node. Ungrouped nodes use PROBE_URL.
        if self
            .by_node
            .get(&entry.id)
            .is_none_or(|old| self.affected[old][0] > idx)
        {
            self.by_node.insert(entry.id, key.clone());
        }
        if group.config.kind != "select" {
            let interval =
                Duration::from_secs(group.config.interval.unwrap_or(300).clamp(60, 86_400));
            self.automatic
                .entry(key.clone())
                .and_modify(|v| *v = (*v).min(interval))
                .or_insert(interval);
        }
        key
    }

    pub fn add_unassigned(
        &mut self,
        nodes: &HashMap<NodeKey, Arc<Entry>>,
        generation: u64,
    ) -> Result<()> {
        let spec = ProbeSpec::new(None)?;
        for entry in nodes.values() {
            if entry.connector.is_none() || self.by_node.contains_key(&entry.id) {
                continue;
            }
            let key = ProbeKey {
                entry: entry.id,
                generation,
                spec: spec.clone(),
            };
            self.entries.insert(key.clone(), entry.clone());
            self.by_node.insert(entry.id, key);
        }
        Ok(())
    }

    pub fn contains(&self, key: &ProbeKey) -> bool {
        self.entries.contains_key(key)
    }
}

const WINDOW: usize = 5;

#[derive(Clone, Default)]
pub(super) struct ProbeHistory {
    pub last_id: u64,
    samples: ArrayVec<Option<u64>, WINDOW>,
    score: Option<u64>,
}

impl ProbeHistory {
    pub fn latest(&self) -> Option<u64> {
        self.samples.last().copied().flatten()
    }

    pub fn score(&self) -> Option<u64> {
        self.score
    }

    pub fn confirmed_score(&self) -> Option<u64> {
        Some(self.score()?.max(confirmed(&self.samples)?))
    }

    pub fn record(&mut self, id: u64, delay: Option<u64>) {
        if id <= self.last_id {
            return;
        }
        self.last_id = id;
        if self.samples.is_full() {
            self.samples.remove(0);
        }
        self.samples.push(delay);
        self.score = delay.map(|_| self.success_score());
    }

    fn success_score(&self) -> u64 {
        let mut delays: ArrayVec<u64, WINDOW> =
            self.samples.iter().rev().flatten().copied().collect();
        let failures = (self.samples.len() - delays.len()) as u64;
        let failure_penalty = TIMEOUT.as_millis() as u64 * failures / self.samples.len() as u64;
        let jitter = Self::sustained_jitter(&delays);
        let n = delays.len().min(3);
        delays[..n].sort_unstable();
        let recent_median = delays[(n - 1) / 2];
        recent_median + jitter + failure_penalty
    }

    fn sustained_jitter(delays: &[u64]) -> u64 {
        let mut changes: ArrayVec<u64, WINDOW> = delays
            .windows(2)
            .map(|pair| pair[0].abs_diff(pair[1]))
            .collect();
        changes.sort_unstable();
        changes.iter().rev().nth(2).copied().unwrap_or(0)
    }
}

#[derive(Clone, Copy)]
struct Measurement {
    id: u64,
    private_epoch: u64,
    delay: Option<u64>,
}

type SharedProbe = OnceCell<Measurement>;
pub(super) struct ProbePool {
    tls: TlsConnector,
    permits: Semaphore,
    download: Semaphore,
    flights: SyncMutex<HashMap<(ProbeKey, u64), Weak<SharedProbe>>>,
    jobs: SyncMutex<HashMap<String, Arc<Job>>>,
    pub changed: Arc<Notify>,
}

impl ProbePool {
    pub fn new() -> Result<Self> {
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(rustls::RootCertStore::from_iter(
            webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
        ))
        .with_no_client_auth();

        Ok(Self {
            tls: TlsConnector::from(Arc::new(tls)),
            permits: Semaphore::new(CONCURRENCY),
            download: Semaphore::new(1),
            flights: SyncMutex::default(),
            jobs: SyncMutex::default(),
            changed: Arc::new(Notify::new()),
        })
    }

    fn shared(&self, key: &(ProbeKey, u64)) -> Arc<SharedProbe> {
        let mut flights = self.flights.lock().unwrap();
        if let Some(cell) = flights.get(key).and_then(Weak::upgrade) {
            return cell;
        }
        // Cancelled requests may have left a weak reference.
        if flights.len() > 64 {
            flights.retain(|_, v| v.strong_count() > 0);
        }
        let cell = Arc::new(OnceCell::new());
        flights.insert(key.clone(), Arc::downgrade(&cell));
        cell
    }

    pub fn catalog_changed(&self, catalog: &Catalog) {
        self.changed.notify_one();
        // Changes to an unrelated provider must not interrupt a manual job.
        self.jobs.lock().unwrap().retain(|name, job| {
            let Some(group) = catalog.groups.get(name) else {
                job.cancel.cancel();
                return false;
            };
            if group
                .members
                .iter()
                .filter_map(|m| m.probe.as_ref())
                .ne(job.keys.iter())
            {
                job.cancel.cancel();
            }
            true
        });
    }
}

struct Job {
    id: u64,
    keys: Vec<ProbeKey>,
    completed: AtomicUsize,
    finished: AtomicBool,
    cancel: CancellationToken,
}

impl Job {
    fn progress(&self) -> serde_json::Value {
        let done = self.finished.load(Ordering::Acquire);
        serde_json::json!({
            "id": self.id, "total": self.keys.len(),
            "completed": self.completed.load(Ordering::Acquire),
            "done": done,
            "cancelled": self.cancel.is_cancelled(),
        })
    }
}

struct ServiceScan {
    revision: u64,
    rules: u64,
    group: usize,
    candidates: Vec<Candidate>,
}

impl ServiceScan {
    fn new(catalog: &Catalog, ready: &[ProbeKey]) -> Option<Self> {
        let (group, candidates) = catalog.service_candidates(ready)?;
        Some(Self {
            revision: catalog.revision,
            rules: catalog.rules_revision,
            group,
            candidates,
        })
    }

    fn current(&self, catalog: &Catalog) -> bool {
        catalog.mode == Mode::Rule
            && self.revision == catalog.revision
            && self.rules == catalog.rules_revision
            && self
                .candidates
                .iter()
                .all(|c| catalog.history[&c.key].last_id == c.last_id)
    }

    fn publish(self, catalog: &mut Catalog) {
        if self.current(catalog) {
            catalog.rank_service(self.group, &self.candidates);
        }
    }
}

impl Catalog {
    fn record_probes(&mut self, batch: &[(ProbeKey, Measurement)]) {
        let mut affected = HashSet::new();
        let mut changed = false;
        for (key, result) in batch {
            if result.private_epoch != self.private_epoch || !self.probes.contains(key) {
                continue;
            }
            let history = self.history.entry(key.clone()).or_default();
            if result.id <= history.last_id {
                continue;
            }
            let previous = history.samples.last().copied();
            let score = history.score();
            history.record(result.id, result.delay);
            let visible = previous != history.samples.last().copied();
            let rerank = previous.is_none() || score != history.score();
            if let Some(indices) = self.probes.affected.get(key) {
                changed |= visible;
                for &index in indices {
                    let group = &self.profile.groups[index].config;
                    if let Some(pool) = &mut self.groups.get_mut(&group.name).unwrap().adaptive {
                        changed |= pool.record_probe(key, history);
                        affected.insert(index);
                    } else if rerank {
                        affected.insert(index);
                    }
                }
            }
        }
        for idx in affected {
            let primary_changed = self.update_ranking(idx);
            changed |= primary_changed;
        }
        self.check_service_health();
        if changed {
            self.revision += 1;
        }
    }

    fn group_keys(&self, group: &str) -> Option<Vec<ProbeKey>> {
        Some(
            self.groups
                .get(group)?
                .members
                .iter()
                .filter_map(|m| m.probe.clone())
                .collect(),
        )
    }
}

impl State {
    pub async fn download(&self, group: &str, label: &str, id: u64) -> Result<f64> {
        let _permit = self.probes.download.try_acquire()?;
        let (node, egress, policy) = {
            let catalog = self.catalog.read().unwrap();
            let member = catalog
                .groups
                .get(group)
                .and_then(|group| {
                    group
                        .members
                        .iter()
                        .find(|m| m.available && m.label == label)
                })
                .context("unknown node")?;
            let super::catalog::Target::Node(key) = &member.target else {
                anyhow::bail!("choose a single node");
            };
            let node = &catalog.nodes[key];
            ensure!(
                node.id == id && node.kind != "fastway-mtls",
                "invalid download test selection"
            );
            (
                node.clone(),
                catalog.egress.clone(),
                catalog.route_epoch.clone(),
            )
        };
        tokio::select! {
            biased;
            _ = policy.cancelled() => anyhow::bail!("route changed"),
            result = super::private::benchmark::node_download(&node, &egress) =>
                result.map_err(anyhow::Error::msg),
        }
    }

    pub async fn probe(&self, group: &str, node: &str) -> Result<Option<u64>> {
        self.probe_node(group, node, None).await
    }

    pub(crate) async fn probe_node(
        &self,
        group: &str,
        node: &str,
        id: Option<u64>,
    ) -> Result<Option<u64>> {
        let key = {
            let catalog = self.catalog.read().unwrap();
            let group = catalog.groups.get(group).context("unknown group")?;
            group
                .members
                .iter()
                .find(|m| m.label == node)
                .and_then(|m| m.probe.clone())
                .filter(|key| id.is_none_or(|expected| expected == key.entry))
                .context("unknown or unsupported node")?
        };
        Ok(self.probe_one(key).await)
    }

    pub async fn probe_group(&self, name: &str) -> Result<()> {
        let keys = self
            .catalog
            .read()
            .unwrap()
            .group_keys(name)
            .context("unknown group")?;
        self.run_probes(&keys, None).await;
        Ok(())
    }

    pub async fn probe_provider(&self, name: &str, node: Option<&str>) -> Result<Option<u64>> {
        let keys = {
            let catalog = self.catalog.read().unwrap();
            let provider = catalog.providers.get(name).context("unknown provider")?;
            provider
                .entries
                .iter()
                .filter(|entry| node.is_none_or(|n| n == entry.key.name.as_ref()))
                .filter_map(|entry| catalog.probes.by_node.get(&entry.id).cloned())
                .collect::<Vec<_>>()
        };
        if node.is_some() {
            let key = keys
                .into_iter()
                .next()
                .context("unknown or unsupported provider node")?;
            return Ok(self.probe_one(key).await);
        }
        self.run_probes(&keys, None).await;
        Ok(None)
    }

    pub fn start_job(self: &Arc<Self>, name: &str) -> Option<serde_json::Value> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let catalog = self.catalog.read().unwrap();
        let keys = catalog.group_keys(name)?;
        let mut jobs = self.probes.jobs.lock().unwrap();
        if let Some(job) = jobs.get(name)
            && !job.finished.load(Ordering::Acquire)
            && !job.cancel.is_cancelled()
        {
            return Some(job.progress());
        }
        let job = Arc::new(Job {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            keys,
            completed: AtomicUsize::new(0),
            finished: AtomicBool::new(false),
            cancel: CancellationToken::new(),
        });
        jobs.insert(name.to_owned(), job.clone());
        let progress = job.progress();
        let state = self.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = job.cancel.cancelled() => (),
                _ = state.run_probes(&job.keys, Some(&job)) => (),
            }
            job.finished.store(true, Ordering::Release);
        });
        Some(progress)
    }

    pub fn job(&self, id: u64, cancel: bool) -> Option<serde_json::Value> {
        let jobs = self.probes.jobs.lock().unwrap();
        let job = jobs.values().find(|job| job.id == id)?;
        if cancel {
            job.cancel.cancel();
        }
        Some(job.progress())
    }

    pub(super) fn schedule_probes(self: &Arc<Self>) {
        let state = Arc::downgrade(self);
        let changed = self.probes.changed.clone();
        let checks = ServiceChecks::new();
        tokio::spawn(async move {
            let mut due = HashMap::new();
            loop {
                let Some(current) = state.upgrade() else {
                    break;
                };
                let now = Deadline::now();
                let mut ready = Vec::new();
                {
                    let catalog = current.catalog.read().unwrap();
                    let automatic = &catalog.probes.automatic;
                    due.retain(|key, _| automatic.contains_key(key));
                    for (key, &interval) in automatic {
                        let next = due
                            .entry(key.clone())
                            .or_insert(now + Duration::from_secs(1));
                        *next = (*next).min(now + interval);
                        if *next <= now {
                            ready.push(key.clone());
                        }
                    }
                }
                if !ready.is_empty() {
                    current.run_probes(&ready, None).await;
                    let finished = Deadline::now();
                    current.recheck_service(&ready, &checks).await;
                    let catalog = current.catalog.read().unwrap();
                    for key in ready {
                        if let Some(interval) = catalog.probes.automatic.get(&key) {
                            due.insert(key, finished + *interval);
                        } else {
                            due.remove(&key);
                        }
                    }
                }
                drop(current);
                if let Some(&next) = due.values().min() {
                    tokio::select! {
                        _ = tokio::time::sleep_until(next) => (),
                        _ = changed.notified() => (),
                    }
                } else {
                    changed.notified().await;
                }
            }
        });
    }

    async fn recheck_service(&self, ready: &[ProbeKey], checks: &ServiceChecks) {
        let Some(mut scan) = self.confirm_chat(ready).await else {
            return;
        };
        let pages = join_all(scan.candidates.iter().map(|candidate| async {
            let codex = self.probe_delay(&candidate.key, &checks.codex).await;
            let mut samples = [None; 3];
            let targets = [&checks.robots, &checks.homepage, &checks.homepage];
            for (sample, target) in samples.iter_mut().zip(targets) {
                if !scan.current(&self.catalog.read().unwrap()) {
                    break;
                }
                *sample = self.probe_delay(&candidate.key, target).await;
                if sample.is_none() {
                    break;
                }
            }
            (codex, samples)
        }));
        let (pages, mux) = tokio::join!(pages, self.qualify_mux(&scan));
        for (candidate, (codex, times)) in scan.candidates.iter_mut().zip(pages) {
            candidate.codex = codex;
            candidate.website = times;
        }
        if let Some((index, score, pool)) = mux {
            scan.candidates[index].mux = Some((score, pool));
        }
        scan.publish(&mut self.catalog.write().unwrap());
    }

    async fn confirm_chat(&self, ready: &[ProbeKey]) -> Option<ServiceScan> {
        let mut scan = ServiceScan::new(&self.catalog.read().unwrap(), ready)?;
        for _ in 0..2 {
            let batch = join_all(scan.candidates.iter().map(|candidate| async move {
                let key = &candidate.key;
                (key.clone(), self.shared_measure(key).await)
            }))
            .await;
            let mut catalog = self.catalog.write().unwrap();
            if !scan.current(&catalog) {
                return None;
            }
            catalog.record_probes(&batch);
            scan.revision = catalog.revision;
            scan.candidates.retain_mut(|c| {
                let history = &catalog.history[&c.key];
                let fresh = history.last_id > c.last_id;
                c.last_id = history.last_id;
                fresh && history.latest().is_some()
            });
        }
        if !scan.current(&self.catalog.read().unwrap()) {
            return None;
        }
        Some(scan)
    }

    async fn qualify_mux(&self, scan: &ServiceScan) -> Option<(usize, u64, Arc<MuxConnector>)> {
        let (egress, best_plain, choices) = {
            let catalog = self.catalog.read().unwrap();
            if !scan.current(&catalog) || catalog.profile.profile.x_fastway_mux == Some(false) {
                return None;
            }
            let best = scan
                .candidates
                .iter()
                .filter_map(|c| catalog.history[&c.key].confirmed_score())
                .min()?;
            let choices = scan
                .candidates
                .iter()
                .enumerate()
                .filter_map(|(i, c)| {
                    let node = &catalog.probes.entries[&c.key];
                    node.source
                        .as_deref()
                        .filter(|n| MuxConnector::eligible(n))?;
                    Some((i, node.clone()))
                })
                .collect::<Vec<_>>();
            (catalog.egress.clone(), best, choices)
        };
        let trials = choices
            .into_iter()
            .filter_map(|(i, node)| {
                Some((
                    i,
                    MuxConnector::new(node.source.as_deref()?, Duration::from_millis(best_plain))?,
                ))
            })
            .take(2);
        let checks = trials.map(|(i, pool)| {
            let spec = &scan.candidates[i].key.spec;
            let egress = &egress;
            async move {
                let connector = Connector::Mux(pool.clone());
                let mut samples = [None; 3];
                for ms in &mut samples {
                    if !scan.current(&self.catalog.read().unwrap()) {
                        return None;
                    }
                    let _permit = self.probes.permits.acquire().await.ok()?;
                    let check = self.measure(&connector, egress, spec);
                    *ms = Some(timeout(TIMEOUT, check).await.ok()?.ok()?);
                }
                let score = confirmed(&samples)?;
                (pool.healthy() && score + score / 8 < best_plain).then_some((i, score, pool))
            }
        });
        let (index, score, pool) = join_all(checks)
            .await
            .into_iter()
            .flatten()
            .min_by_key(|(_, score, _)| *score)?;
        let _permit = self.probes.permits.acquire().await.ok()?;
        if !scan.current(&self.catalog.read().unwrap()) {
            return None;
        }
        timeout(
            Duration::from_secs(3),
            pool.validate(&egress, &self.probes.tls),
        )
        .await
        .ok()?
        .ok()?;
        Some((index, score, pool))
    }

    async fn probe_one(&self, key: ProbeKey) -> Option<u64> {
        let result = self.shared_measure(&key).await;
        self.publish_probes(&[(key, result)]);
        if result.private_epoch != self.probe_epoch() {
            return None;
        }
        result.delay
    }

    async fn run_probes(&self, keys: &[ProbeKey], job: Option<&Job>) {
        let mut results = stream::iter(keys.iter().cloned())
            .map(|key| async move {
                let result = self.shared_measure(&key).await;
                (key, result)
            })
            .buffer_unordered(CONCURRENCY);
        // Publish short batches without making a fast cold-start result wait
        // for the slowest node. Rank each affected group once per batch.
        while let Some(first) = results.next().await {
            let deadline = Deadline::now() + Duration::from_millis(30);
            let mut batch = vec![first];
            while batch.len() < 32 {
                let Ok(Some(result)) = tokio::time::timeout_at(deadline, results.next()).await
                else {
                    break;
                };
                batch.push(result);
            }
            self.publish_probes(&batch);
            if let Some(job) = job {
                job.completed.fetch_add(batch.len(), Ordering::Release);
            }
        }
    }

    fn publish_probes(&self, batch: &[(ProbeKey, Measurement)]) {
        let mut catalog = self.catalog.write().unwrap();
        if let Some(controller) = &self.private {
            catalog.sync_private(controller.choice());
        }
        catalog.record_probes(batch);
    }

    fn probe_epoch(&self) -> u64 {
        self.private
            .as_ref()
            .map_or(0, |controller| controller.choice().epoch)
    }

    async fn shared_measure(&self, key: &ProbeKey) -> Measurement {
        let private_epoch = self.probe_epoch();
        let flight = (key.clone(), private_epoch);
        let cell = self.probes.shared(&flight);
        let result = *cell
            .get_or_init(|| async {
                let id = super::adaptive::next_id();
                let delay = self.probe_delay(key, &key.spec).await;
                Measurement {
                    id,
                    private_epoch,
                    delay,
                }
            })
            .await;
        let mut flights = self.probes.flights.lock().unwrap();
        if Arc::strong_count(&cell) == 1 {
            flights.remove(&flight);
        }
        result
    }

    async fn probe_delay(&self, key: &ProbeKey, spec: &ProbeSpec) -> Option<u64> {
        let _permit = self.probes.permits.acquire().await.ok()?;
        let (entry, egress) = {
            let catalog = self.catalog.read().unwrap();
            (
                catalog.probes.entries.get(key)?.clone(),
                catalog.egress.clone(),
            )
        };
        let connector = entry.connector.as_ref()?;
        timeout(TIMEOUT, self.measure(connector, &egress, spec))
            .await
            .ok()
            .and_then(Result::ok)
    }

    async fn measure(
        &self,
        connector: &Connector,
        egress: &Egress,
        spec: &ProbeSpec,
    ) -> Result<u64> {
        let url = &spec.url;
        let host = url.host_str().context("probe host is missing")?;
        let destination = Destination::new(
            host,
            url.port_or_known_default()
                .context("probe port is missing")?,
        )?;
        let started = Instant::now();
        let mut socket = if let Some(controller) = &self.private
            && matches!(connector, Connector::FastwayMtls(_))
            && let choice = controller.choice()
            && !choice.follows_profile()
        {
            self.private_peers
                .open(choice.transport, &destination, egress, &mut false)
                .await?
                .0
        } else {
            connector
                .connect(&destination, &egress.dialer, egress.resolver.as_ref())
                .await?
        };
        if url.scheme() == "https" {
            let name = rustls::pki_types::ServerName::try_from(destination.host.clone())?;
            socket = Box::new(self.probes.tls.connect(name, socket).await?);
        }
        let mut path = url.path().to_owned();
        if let Some(query) = url.query() {
            path.push('?');
            path.push_str(query);
        }
        let request = format!(
            "{} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n",
            spec.method
        );
        socket.write_all(request.as_bytes()).await?;
        socket.flush().await?;
        let mut buffer = [0; 512];
        let mut end = 0;
        loop {
            ensure!(end < buffer.len(), "probe response status line is too long");
            let count = socket.read(&mut buffer[end..]).await?;
            ensure!(count > 0, "probe closed without a response");
            end += count;
            if let Some(line_end) = buffer[..end].iter().position(|b| *b == b'\n') {
                let line = std::str::from_utf8(&buffer[..line_end])?;
                let status: u16 = line
                    .split_whitespace()
                    .nth(1)
                    .context("probe status is missing")?
                    .parse()?;
                ensure!(
                    spec.expected
                        .map_or((200..400).contains(&status), |value| status == value),
                    "unexpected probe status"
                );
                return Ok(started.elapsed().as_millis().max(1) as u64);
            }
        }
    }
}

#[cfg(test)]
mod tests;
