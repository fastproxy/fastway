use std::{
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Result, ensure};
use arrayvec::ArrayVec;
use tokio::time::timeout;
use xray_transport::DnsResolver;

use crate::{
    config::{CompiledProfile, MAX_PROFILE, Mode},
    outbound::{BoxStream, Connector, Destination, MtlsFailure, PrivatePeers},
    private_transport::Transport,
};

mod catalog;
mod dial;
mod prepare;
mod private;
mod probes;
mod providers;
mod quality;
mod service;
mod standby;
mod stats;
mod status;

use catalog::{Catalog, Entry};
pub(crate) use prepare::Refill;
use probes::ProbePool;
use providers::Sources;
pub use providers::subscription_catalog;
use quality::Outcome;
pub(crate) use standby::Lease;
use stats::Trace;
pub use stats::{Dialed, FlowStats, Stats};
pub use status::{Snapshot, Versions};

const ROUTE_ATTEMPTS: usize = 3;

/// One engine owns the scheduler and the live catalog for its whole lifetime.
/// Reload publishes a validated catalog, never a second set of workers.
pub struct State {
    sources: Sources,
    standby: Option<Arc<standby::Standby>>,
    quality: Option<quality::Window>,
    private: Option<private::Controller>,
    private_peers: PrivatePeers,
    catalog: RwLock<Catalog>,
    probes: ProbePool,
    pub stats: Arc<Stats>,
    pub mixed_port: u16,
}

#[derive(Clone)]
enum Route {
    Direct,
    Reject,
    Node(Arc<Entry>),
}

#[derive(Debug, thiserror::Error)]
pub enum DialError {
    #[error("connection blocked by routing rule")]
    Denied,
    #[error("no usable route to the destination")]
    Unavailable,
}

impl State {
    pub async fn new(
        profile: CompiledProfile,
        profile_dir: PathBuf,
        state_dir: PathBuf,
        mixed_port: u16,
        monitor_connections: bool,
    ) -> Result<Self> {
        let egress = Arc::new(crate::egress::initial()?);
        let standby = profile
            .profile
            .x_fastway_standby
            .as_ref()
            .map(|policy| standby::Standby::load(policy, &state_dir));
        let quality = match profile.profile.proxies.as_slice() {
            [primary]
                if primary.uses_local_identity() && profile.profile.proxy_providers.is_empty() =>
            {
                Some(quality::Window::new(primary.private_hysteria2()))
            }
            _ => None,
        };
        let private = profile
            .profile
            .paired_h2()
            .map(|_| private::Controller::new());
        let private_peers = PrivatePeers::new(&profile.profile);
        let sources = Sources::new(profile_dir, state_dir, &profile);
        let (providers, staged) = sources.load(&profile, &egress).await;
        let catalog = Catalog::build(Arc::new(profile), providers, egress, None)?;
        for cache in staged {
            cache.publish()?;
        }
        Ok(Self {
            sources,
            standby,
            quality,
            private,
            private_peers,
            catalog: RwLock::new(catalog),
            probes: ProbePool::new()?,
            stats: Arc::new(Stats::new(monitor_connections)),
            mixed_port,
        })
    }

    pub fn start_background(self: &Arc<Self>) {
        self.schedule_refreshes();
        self.schedule_probes();
    }

    pub fn profile(&self) -> Arc<CompiledProfile> {
        self.catalog.read().unwrap().profile.clone()
    }

    pub fn reload(&self, payload: &[u8]) -> Result<()> {
        let profile = Arc::new(CompiledProfile::parse(payload)?);
        let mut catalog = self.catalog.write().unwrap();
        ensure!(
            profile.profile.proxy_providers == catalog.profile.profile.proxy_providers
                && profile.profile.proxies == catalog.profile.profile.proxies
                && profile.profile.x_fastway_standby == catalog.profile.profile.x_fastway_standby
                && profile.profile.x_fastway_multi_port
                    == catalog.profile.profile.x_fastway_multi_port,
            "live updates may change rules and groups only"
        );
        if profile.groups.iter().map(|g| &g.config).eq(catalog
            .profile
            .groups
            .iter()
            .map(|g| &g.config))
        {
            catalog.validate_rules(&profile)?;
            catalog.private_spares = prepare::Slots::default();
            if profile.profile.mode != catalog.profile.profile.mode {
                catalog.set_mode(profile.profile.mode);
            }
            if profile.profile.rules != catalog.profile.profile.rules {
                catalog.rules_revision += 1;
                catalog.clear_service();
            }
            if profile.profile.x_fastway_mux != catalog.profile.profile.x_fastway_mux
                || profile.profile.x_fastway_preconnect
                    != catalog.profile.profile.x_fastway_preconnect
            {
                catalog.service = None;
                catalog.revision += 1;
            }
            catalog.profile = profile;
            return Ok(());
        }
        let next = Catalog::build(
            profile,
            catalog.providers.clone(),
            catalog.egress.clone(),
            Some(&catalog),
        )?;
        *catalog = next;
        self.probes.catalog_changed(&catalog);
        Ok(())
    }

    pub fn set_egress(&self, network: Option<crate::egress::PhysicalNetwork>) -> Result<()> {
        let next = Arc::new(crate::egress::configure(network)?);
        let mut catalog = self.catalog.write().unwrap();
        *catalog = Catalog::build(
            catalog.profile.clone(),
            catalog.providers.clone(),
            next,
            Some(&catalog),
        )?;
        if let Some(private) = &self.private {
            private.network_changed();
            catalog.sync_private(private.choice());
        }
        self.probes.catalog_changed(&catalog);
        Ok(())
    }

    pub fn set_mode(&self, mode: Mode) {
        self.catalog.write().unwrap().set_mode(mode);
    }

    pub fn current_mode(&self) -> Mode {
        self.catalog.read().unwrap().mode
    }

    pub fn select(&self, group: &str, node: Option<String>) -> Result<()> {
        self.catalog.write().unwrap().select(group, node.as_deref())
    }

    async fn private_probe(
        &self,
        transport: Transport,
        target: &Destination,
    ) -> Result<(BoxStream, bool)> {
        let egress = self.catalog.read().unwrap().egress.clone();
        Ok(self
            .private_peers
            .open(transport, target, &egress, &mut false)
            .await?)
    }

    pub async fn connect(&self, destination: &Destination) -> Result<Dialed, DialError> {
        let (egress, routes, race_nodes, mux, page_permit, spare, trace, selection) = loop {
            let (profile, mode, egress) = {
                let catalog = self.catalog.read().unwrap();
                (
                    catalog.profile.clone(),
                    catalog.mode,
                    catalog.egress.clone(),
                )
            };
            let (target, rule) = match mode {
                Mode::Direct => ("DIRECT", None),
                Mode::Global => (profile.default_group(), None),
                Mode::Rule => {
                    profile
                        .rule_target(destination, egress.resolver.as_ref())
                        .await
                }
            };
            let catalog = self.catalog.read().unwrap();
            // DNS ran outside the lock. A concurrent reload must not pair old
            // policy with new groups, or use a superseded network interface.
            if !Arc::ptr_eq(&profile, &catalog.profile)
                || mode != catalog.mode
                || !Arc::ptr_eq(&egress, &catalog.egress)
            {
                continue;
            }
            let global = if mode == Mode::Global {
                catalog.global.as_ref()
            } else {
                None
            };
            let selected = global
                .or_else(|| catalog.resolve(target).ok())
                .ok_or(DialError::Unavailable)?;
            let race_nodes = global.is_none() && catalog.can_race(selected);
            let mut routes = ArrayVec::<Route, ROUTE_ATTEMPTS>::new();
            let lane = catalog.routes_for(selected, destination, &mut routes);
            let transport = catalog.transport(lane, destination);
            let selection = match (&self.private, routes.first()) {
                (Some(controller), Some(Route::Node(node)))
                    if matches!(node.connector, Some(Connector::FastwayMtls(_))) =>
                {
                    let choice = controller.choice();
                    if !choice.default {
                        routes.truncate(1);
                    }
                    (routes.len() == 1).then_some((controller, choice))
                }
                _ => None,
            };
            let allow_spare = selection.is_none_or(|(_, choice)| choice.default);
            let spare = match routes.first() {
                Some(Route::Node(node)) if allow_spare => transport.spares.and_then(|slots| {
                    slots.checkout(destination, node, &egress, transport.mux.as_ref())
                }),
                _ => None,
            };
            let trace = self.stats.monitoring().then(|| {
                let target = selected.name();
                let (kind, payload) = rule.map_or(("", ""), |source| {
                    let (kind, tail) = source.split_once(',').unwrap_or((source, ""));
                    let tail = tail.strip_suffix(",no-resolve").unwrap_or(tail);
                    let payload = tail
                        .strip_suffix(target)
                        .and_then(|text| text.strip_suffix(','))
                        .unwrap_or("");
                    (kind, payload)
                });
                Trace {
                    chain: vec![target.to_owned()],
                    multiplexed: false,
                    preconnected: false,
                    rule: kind.to_owned(),
                    payload: payload.to_owned(),
                }
            });
            break (
                egress,
                routes,
                race_nodes,
                transport.mux,
                transport.page_permit,
                spare,
                trace,
                selection,
            );
        };
        let (refill, ready) = spare.unzip();
        let ready = ready
            .flatten()
            .filter(|_| mux.as_ref().is_none_or(|pool| pool.healthy()));
        let preconnected = ready.is_some();
        let measurement = self
            .quality
            .as_ref()
            .filter(
                |_| matches!(routes.as_slice(), [Route::Node(node)] if node.connector.is_some()),
            )
            .map(|window| (window, Instant::now()));
        let mut attempt = quality::Attempt::default();
        let mut reused = false;
        let result = if let Some((_, choice)) = selection
            && !choice.default
            && let [Route::Node(node)] = routes.as_slice()
        {
            self.private_peers
                .open(choice.transport, destination, &egress, &mut attempt.waited)
                .await
                .map(|(stream, hit)| {
                    reused = hit;
                    (
                        Some(node.as_ref()),
                        stream,
                        choice.transport.multiplexed(),
                        None,
                    )
                })
                .map_err(|failure| {
                    attempt.failure = Some(failure);
                    DialError::Unavailable
                })
        } else if let Some(stream) = ready
            && let Some(Route::Node(node)) = routes.first()
        {
            Ok((Some(node.as_ref()), stream, mux.is_some(), None))
        } else if let [Route::Node(node)] = routes.as_slice()
            && let Some(Connector::PrivateHy2(client)) = &node.connector
        {
            client
                .connect(destination, &egress.dialer, &mut attempt.waited)
                .await
                .map(|stream| (Some(node.as_ref()), stream, true, None))
                .map_err(|failure| {
                    attempt.failure = Some(failure);
                    DialError::Unavailable
                })
        } else if let Some(Route::Node(node)) = routes.first()
            && (self.standby.is_some()
                || (routes.len() == 1 && matches!(node.connector, Some(Connector::FastwayMtls(_)))))
        {
            standby::Standby::connect_for_user_request(
                self.standby.as_ref(),
                node,
                destination,
                &egress,
                &mut attempt,
            )
            .await
            .map(|(picked, stream, lease)| (Some(picked), stream, false, lease))
        } else {
            dial::connect(&routes, race_nodes, mux.as_ref(), destination, &egress)
                .await
                .map(|(picked, stream, multiplexed)| (picked, stream, multiplexed, None))
        };
        if let Some((controller, choice)) = selection {
            let observation = match &result {
                Ok((_, stream, _, None)) if choice.default => {
                    let protocol = if stream.private_multiplexed() {
                        Transport::H2
                    } else {
                        Transport::H1
                    };
                    Ok((protocol, stream.h2_reused()))
                }
                Ok((_, _, _, None)) => Ok((choice.transport, reused)),
                _ => Err(attempt.failure.unwrap_or(MtlsFailure::Unavailable)),
            };
            controller.observe(choice, observation);
        }
        if let Some((window, start)) = measurement {
            window.record(
                match &result {
                    Err(_) => Outcome::Failed,
                    Ok((_, _, _, Some(_))) => Outcome::Standby,
                    Ok(_) if preconnected => Outcome::Preconnected,
                    Ok(_) => Outcome::Connected(start.elapsed()),
                },
                attempt,
            );
        }
        let (picked, stream, multiplexed, standby) = result?;
        let refill = refill.filter(|_| {
            matches!((routes.first(), picked),
            (Some(Route::Node(first)), Some(node)) if first.id == node.id)
        });

        let trace = trace.map(|mut trace| {
            let picked = picked.map_or("DIRECT", |node| node.key.name.as_ref());
            trace.multiplexed = multiplexed || stream.private_multiplexed();
            trace.preconnected = preconnected;
            if standby.is_some() {
                trace.chain[0] = picked.to_owned();
            } else if trace.chain[0] != picked {
                trace.chain.insert(0, picked.to_owned());
            }
            trace
        });
        Ok(Dialed {
            stream,
            standby,
            trace,
            refill,
            page_permit,
        })
    }
}

impl CompiledProfile {
    pub fn default_group(&self) -> &str {
        self.groups
            .iter()
            .find(|group| group.config.name == "AUTO")
            .unwrap_or(&self.groups[0])
            .config
            .name
            .as_str()
    }

    async fn rule_target(
        &self,
        destination: &Destination,
        resolver: &dyn DnsResolver,
    ) -> (&str, Option<&str>) {
        let mut resolved = None;
        for (rule, source) in self.rules.iter().zip(&self.profile.rules) {
            if rule.needs_resolution() && destination.ip.is_none() && resolved.is_none() {
                let addresses = timeout(
                    Duration::from_secs(2),
                    resolver.resolve_all(&destination.host, destination.port),
                )
                .await
                .ok()
                .and_then(Result::ok);
                resolved = Some(
                    addresses
                        .map(|result| result.ips().collect::<Vec<IpAddr>>())
                        .unwrap_or_default(),
                );
            }
            if rule.matches(
                &destination.host,
                destination.port,
                destination.ip,
                resolved.as_deref().unwrap_or_default(),
            ) {
                return (&rule.target, Some(source));
            }
        }
        (self.default_group(), None)
    }
}

pub async fn read_profile(path: &Path) -> Result<CompiledProfile> {
    ensure!(
        tokio::fs::metadata(path).await?.len() <= MAX_PROFILE as u64,
        "configuration is too large"
    );
    CompiledProfile::parse(&tokio::fs::read(path).await?)
}

fn timestamp_at(moment: SystemTime) -> String {
    time::OffsetDateTime::from(moment)
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}
