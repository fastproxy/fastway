use std::{
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, ensure};
use arrayvec::ArrayVec;
use tokio::time::timeout;
use xray_transport::DnsResolver;

use crate::{
    config::{CompiledProfile, Input, MAX_PROFILE, Mode, Need, Network},
    outbound::{BoxStream, Connector, Destination, MtlsFailure, PrivatePeers},
    private_transport::{Listener, Transport},
    process::Source,
};

mod adaptive;
mod catalog;
mod company;
mod datagrams;
mod dial;
mod prepare;
mod private;
mod probes;
mod providers;
mod quality;
mod rule_updates;
mod service;
mod standby;
mod stats;
mod status;

use catalog::{Catalog, Entry};
pub(crate) use prepare::Refill;
pub(crate) use private::DownloadWatch;
use probes::ProbePool;
use providers::Sources;
pub use providers::subscription_catalog;
#[cfg(feature = "mobile")]
pub(crate) use providers::{StagedCache, mobile_catalog};
use quality::Outcome;
pub(crate) use standby::{Lease, public_ipv4, public_target};
use stats::Trace;
pub use stats::{Dialed, FlowStats, Stats};
pub use status::{Snapshot, Versions};

const ROUTE_ATTEMPTS: usize = 3;

fn network_error(kind: std::io::ErrorKind) -> bool {
    use std::io::ErrorKind::*;
    matches!(
        kind,
        ConnectionRefused
            | ConnectionReset
            | ConnectionAborted
            | NetworkUnreachable
            | HostUnreachable
            | NetworkDown
            | TimedOut
            | UnexpectedEof
            | BrokenPipe
    )
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct SavedSelection {
    name: String,
    identity: String,
}

/// One engine owns the scheduler and the live catalog for its whole lifetime.
/// Reload publishes a validated catalog, never a second set of workers.
pub struct State {
    pub(crate) company: Option<crate::company::Company>,
    sources: Sources,
    rule_updates: rule_updates::Updates,
    pub(crate) udp_slots: Arc<tokio::sync::Semaphore>,
    pub(crate) udp_associations: tokio::sync::Semaphore,
    standby: Option<Arc<standby::Standby>>,
    quality: Option<quality::Window>,
    private: Option<private::Controller>,
    private_peers: PrivatePeers,
    catalog: Arc<RwLock<Catalog>>,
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

impl Catalog {
    #[cfg(feature = "mobile")]
    fn member_identity(&self, group: &str, name: &str) -> Option<String> {
        let member = self
            .groups
            .get(group)?
            .members
            .iter()
            .find(|m| m.label == name)?;
        self.pin_identity(group, member)
    }

    fn restore_selections(
        &mut self,
        choices: &std::collections::BTreeMap<String, SavedSelection>,
    ) -> Result<()> {
        ensure!((1..=64).contains(&choices.len()), "invalid selection count");
        let mut resolved = Vec::with_capacity(choices.len());
        for (group, choice) in choices {
            let matched = self
                .groups
                .get(group)
                .and_then(|g| {
                    g.members.iter().find(|member| {
                        member.matches_saved_name(&choice.name)
                            && self.pin_identity(group, member).as_ref() == Some(&choice.identity)
                    })
                })
                .context("saved node changed")?;
            resolved.push((group, matched.label.clone(), &choice.identity));
        }
        for (group, label, identity) in resolved {
            self.select(group, Some(&label))?;
            self.groups.get_mut(group).unwrap().binding = Some(identity.clone());
        }
        Ok(())
    }
}

impl State {
    pub async fn new(
        profile: CompiledProfile,
        profile_dir: PathBuf,
        state_dir: PathBuf,
        mixed_port: u16,
        monitor_connections: bool,
    ) -> Result<Self> {
        Self::with_selections(
            profile,
            profile_dir,
            state_dir,
            mixed_port,
            monitor_connections,
            &Default::default(),
        )
        .await
    }

    pub(crate) async fn with_selections(
        mut profile: CompiledProfile,
        profile_dir: PathBuf,
        state_dir: PathBuf,
        mixed_port: u16,
        monitor_connections: bool,
        choices: &std::collections::BTreeMap<String, SavedSelection>,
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
                Some(quality::Window::new(
                    primary.private_hysteria2()
                        || primary
                            .auxiliary_transport()
                            .is_some_and(|kind| kind.listener() == Listener::Quic)
                        || primary.privacy() == Some(crate::config::PrivacyMode::Http3),
                ))
            }
            _ => None,
        };
        let monitor_connections = monitor_connections && profile.profile.privacy().is_none();
        let private_peers = PrivatePeers::new(&profile.profile);
        let private = profile
            .profile
            .paired_h2()
            .filter(|_| !profile.uses_adaptive())
            .map(|node| {
                private::Controller::new(
                    profile.profile.quic_port(),
                    profile.profile.x_fastway_hy2_port.unwrap_or(node.port),
                    private_peers.wireguard_port(),
                )
            });
        profile.bind_rules(&profile_dir, None)?;
        let sources = Sources::new(profile_dir, state_dir, &profile);
        let rule_updates = rule_updates::Updates::load(&mut profile, &sources, &egress).await?;
        let (providers, staged) = sources.load(&profile, &egress).await;
        let mut catalog = Catalog::build(Arc::new(profile), providers, egress, None)?;
        if !choices.is_empty() {
            catalog.restore_selections(choices)?;
        }
        for cache in staged {
            cache.publish()?;
        }
        Ok(Self {
            company: None,
            sources,
            rule_updates,
            udp_slots: Arc::new(tokio::sync::Semaphore::new(256)),
            udp_associations: tokio::sync::Semaphore::new(256),
            standby,
            quality,
            private,
            private_peers,
            catalog: Arc::new(RwLock::new(catalog)),
            probes: ProbePool::new()?,
            stats: Arc::new(Stats::new(monitor_connections)),
            mixed_port,
        })
    }

    pub fn start_background(self: &Arc<Self>) {
        self.schedule_refreshes();
        self.schedule_rule_updates();
        self.schedule_probes();
    }

    pub fn profile(&self) -> Arc<CompiledProfile> {
        self.catalog.read().unwrap().profile.clone()
    }

    pub fn reload(&self, payload: &[u8]) -> Result<()> {
        let mut profile = CompiledProfile::parse(payload)?;
        let previous = self.profile();
        let (new, old) = (&profile.profile, &previous.profile);
        ensure!(
            old.paired_h2().is_none() || profile.uses_adaptive() == previous.uses_adaptive(),
            "changing single-gateway transport control requires a restart"
        );
        ensure!(
            new.proxy_providers == old.proxy_providers
                && new.proxies == old.proxies
                && new.rule_providers == old.rule_providers
                && new.x_fastway_geoip == old.x_fastway_geoip
                && new.x_fastway_geosite == old.x_fastway_geosite
                && new.x_fastway_standby == old.x_fastway_standby
                && new.x_fastway_multi_port == old.x_fastway_multi_port
                && new.x_fastway_quic_port == old.x_fastway_quic_port
                && new.x_fastway_hy2_port == old.x_fastway_hy2_port
                && new.x_fastway_wireguard_port == old.x_fastway_wireguard_port,
            "live updates may change rules and groups only"
        );
        profile.bind_rules(&self.sources.profile_dir, Some(&previous))?;
        ensure!(
            profile.loaded(),
            "new remote rule sources require a restart"
        );
        let profile = Arc::new(profile);
        let mut catalog = self.catalog.write().unwrap();
        ensure!(
            Arc::ptr_eq(&previous, &catalog.profile),
            "rules changed during reload"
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
            if profile.profile.rules != catalog.profile.profile.rules || profile.sets.uses_data() {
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
            catalog.invalidate_routes();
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
        let next = Catalog::build(
            catalog.profile.clone(),
            catalog.providers.clone(),
            next,
            Some(&catalog),
        )?;
        if let Some(company) = &self.company {
            company.set_egress(next.egress.physical())?;
        }
        *catalog = next;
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

    pub fn bind_selection(&self, group: &str, identity: String, remember: bool) -> Result<()> {
        let mut catalog = self.catalog.write().unwrap();
        ensure!(
            catalog.fixed_identity(group).as_ref() == Some(&identity),
            "fixed node changed"
        );
        let state = catalog.groups.get_mut(group).context("unknown group")?;
        state.binding = remember.then_some(identity);
        Ok(())
    }

    pub fn restore_selections(
        &self,
        choices: std::collections::BTreeMap<String, SavedSelection>,
    ) -> Result<()> {
        self.catalog.write().unwrap().restore_selections(&choices)
    }

    #[cfg(feature = "mobile")]
    pub(crate) fn saved_selection(&self, group: &str, name: &str) -> Result<SavedSelection> {
        let catalog = self.catalog.read().unwrap();
        let identity = catalog
            .member_identity(group, name)
            .context("cannot save selection")?;
        Ok(SavedSelection {
            name: name.to_owned(),
            identity,
        })
    }

    #[cfg(feature = "mobile")]
    pub(crate) fn publish_selection(
        &self,
        group: &str,
        name: Option<&str>,
        node_id: Option<u64>,
        choice: Option<&SavedSelection>,
        staged: Option<StagedCache>,
    ) -> Result<()> {
        let mut catalog = self.catalog.write().unwrap();
        let selection = catalog.groups.get(group).context("unknown group")?;
        if let Some(name) = name {
            let member = selection
                .members
                .iter()
                .find(|m| m.label == name && m.available)
                .context("unknown member")?;
            if let Some(id) = node_id {
                ensure!(
                    matches!(&member.target, catalog::Target::Node(key) if catalog.nodes[key].id == id),
                    "node changed"
                );
            }
            if let Some(choice) = choice {
                ensure!(
                    catalog.pin_identity(group, member).as_ref() == Some(&choice.identity),
                    "selection changed"
                );
            }
        } else {
            ensure!(node_id.is_none(), "unexpected node ID");
        }
        if let Some(staged) = staged {
            staged.publish()?;
        }
        catalog.select(group, name)?;
        catalog.groups.get_mut(group).unwrap().binding = choice.map(|c| c.identity.clone());
        Ok(())
    }

    #[cfg(feature = "mobile")]
    pub(crate) fn clear_bindings(&self) {
        for group in self.catalog.write().unwrap().groups.values_mut() {
            group.binding = None;
        }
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

    async fn select_route<R>(
        &self,
        destination: &Destination,
        source: Option<Source>,
        network: Network,
        resolver: Option<&dyn DnsResolver>,
        finish: impl FnOnce(&Catalog, &catalog::Target, bool, Option<&str>, Option<IpAddr>) -> R,
    ) -> Result<R, DialError> {
        loop {
            let (profile, mode, egress) = {
                let catalog = self.catalog.read().unwrap();
                (
                    catalog.profile.clone(),
                    catalog.mode,
                    catalog.egress.clone(),
                )
            };
            let (target, rule, address) = match mode {
                Mode::Direct => ("DIRECT", None, None),
                Mode::Global => (profile.default_group(), None, None),
                Mode::Rule => {
                    profile
                        .rule_target(
                            destination,
                            resolver.unwrap_or(egress.resolver.as_ref()),
                            source,
                            network,
                        )
                        .await?
                }
            };
            let catalog = self.routing_catalog();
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
            return Ok(finish(&catalog, selected, global.is_some(), rule, address));
        }
    }

    async fn plan<R>(
        &self,
        destination: &Destination,
        source: Option<Source>,
        network: Network,
        finish: impl FnOnce(&Catalog, &catalog::Target, bool, Option<Trace>) -> R,
    ) -> Result<R, DialError> {
        self.select_route(
            destination,
            source,
            network,
            None,
            |catalog, selected, global, rule, _| {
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
                        network,
                        traffic: None,
                        private_transport: None,
                        chain: vec![target.to_owned()],
                        multiplexed: false,
                        preconnected: false,
                        rule: kind.to_owned(),
                        payload: payload.to_owned(),
                    }
                });
                finish(catalog, selected, global, trace)
            },
        )
        .await
    }

    #[cfg(test)]
    async fn connect(&self, destination: &Destination) -> Result<Dialed, DialError> {
        self.connect_from(destination, None).await
    }

    pub async fn connect_from(
        &self,
        destination: &Destination,
        source: Option<Source>,
    ) -> Result<Dialed, DialError> {
        if let Some(company) = &self.company
            && company.routes.matches(destination)
        {
            let tunnel = company.tunnel().ok_or(DialError::Denied)?;
            return Box::pin(self.company_connect(&tunnel, destination, source)).await;
        }
        let (egress, routes, race_nodes, mux, page_permit, spare, trace, selection, adaptive) =
            self.plan(
                destination,
                source,
                Network::Tcp,
                |catalog, selected, global, mut trace| {
                    let egress = catalog.egress.clone();
                    let race_nodes = !global && catalog.can_race(selected);
                    let mut routes = ArrayVec::<Route, ROUTE_ATTEMPTS>::new();
                    let (transport, adaptive) = if let Some((route, observation)) =
                        catalog.adaptive_route(selected, destination)
                    {
                        if let Some(trace) = &mut trace {
                            catalog.trace_adaptive(selected, &route, trace);
                        }
                        routes.push(route);
                        (service::Transport::default(), Some(observation))
                    } else {
                        let lane = catalog.routes_for(selected, destination, &mut routes);
                        (catalog.transport(lane, destination), None)
                    };
                    let selection = match (&self.private, routes.first()) {
                        (Some(controller), Some(Route::Node(node)))
                            if matches!(node.connector, Some(Connector::FastwayMtls(_))) =>
                        {
                            let choice = controller.choice_for(destination);
                            if !choice.follows_profile() {
                                routes.truncate(1);
                            }
                            (routes.len() == 1).then_some((controller, choice))
                        }
                        _ => None,
                    };
                    let allow_spare = selection.is_none_or(|(_, choice)| choice.follows_profile());
                    let spare = match routes.first() {
                        Some(Route::Node(node)) if allow_spare => {
                            transport.spares.and_then(|slots| {
                                slots.checkout(destination, node, &egress, transport.mux.as_ref())
                            })
                        }
                        _ => None,
                    };
                    (
                        egress,
                        routes,
                        race_nodes,
                        transport.mux,
                        transport.page_permit,
                        spare,
                        trace,
                        selection,
                        adaptive,
                    )
                },
            )
            .await?;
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
        let mut setup_failed = false;
        let started = adaptive.as_ref().map(|_| Instant::now());
        let result = if let Some((_, choice)) = selection
            && !choice.follows_profile()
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
            && let Some(Connector::Auxiliary(client)) = &node.connector
        {
            client
                .connect(
                    destination,
                    &egress.dialer,
                    egress.resolver.as_ref(),
                    &mut attempt.waited,
                )
                .await
                .map(|(stream, _)| (Some(node.as_ref()), stream, client.kind.multiplexed(), None))
                .map_err(|failure| {
                    attempt.failure = Some(failure);
                    DialError::Unavailable
                })
        } else if let [Route::Node(node)] = routes.as_slice()
            && let Some(Connector::Dedicated(client)) = &node.connector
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
        } else if adaptive.is_some()
            && let [Route::Node(node)] = routes.as_slice()
        {
            dial::try_dial_node(node, destination, &egress)
                .await
                .map(|stream| (Some(node.as_ref()), stream, false, None))
                .map_err(|error| {
                    setup_failed = adaptive::setup_failure(&error);
                    DialError::Unavailable
                })
        } else {
            dial::connect(&routes, race_nodes, mux.as_ref(), destination, &egress)
                .await
                .map(|(picked, stream, multiplexed)| (picked, stream, multiplexed, None))
        };
        if let Some((observation, start)) = adaptive.as_ref().zip(started)
            && (result.is_ok() || setup_failed || adaptive::private_failure(attempt.failure))
        {
            let elapsed = result.is_ok().then(|| start.elapsed());
            self.catalog
                .write()
                .unwrap()
                .record_setup(observation, elapsed);
        }
        if let Some((controller, choice)) = selection {
            let observation = match &result {
                Ok((_, stream, _, None)) if choice.follows_profile() => {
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
            trace.traffic = adaptive.as_ref().map(|o| o.traffic);
            if let Some((_, choice)) = selection {
                trace.record_private(choice);
            }
            if standby.is_some() {
                trace.chain[0] = picked.to_owned();
            } else if adaptive.is_none() && trace.chain[0] != picked {
                trace.chain.insert(0, picked.to_owned());
            }
            trace
        });
        Ok(Dialed {
            stream,
            watch: adaptive
                .map(|observation| DownloadWatch::adaptive(&self.catalog, observation, destination))
                .or_else(|| {
                    selection.map(|(controller, choice)| controller.watch(choice, destination))
                })
                .unwrap_or_default(),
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
        source: Option<Source>,
        network: Network,
    ) -> Result<(&str, Option<&str>, Option<IpAddr>), DialError> {
        let mut resolved: Option<Vec<IpAddr>> = None;
        let mut executable = None;
        for (rule, source_rule) in self.rules.iter().zip(&self.profile.rules) {
            loop {
                let input = Input {
                    host: &destination.host,
                    port: destination.port,
                    ip: destination.ip,
                    network,
                    resolved: resolved.as_deref(),
                    executable: executable.as_deref(),
                };
                match rule.evaluate(&input, &self.sets) {
                    Ok(true) => {
                        return Ok((
                            &rule.target,
                            Some(source_rule),
                            resolved.as_ref().map(|ips| ips[0]),
                        ));
                    }
                    Ok(false) => break,
                    Err(Need::Process) => {
                        executable = Some(
                            source
                                .ok_or(DialError::Denied)?
                                .executable(network == Network::Udp)
                                .await
                                .ok_or(DialError::Denied)?,
                        );
                    }
                    Err(Need::Dns) => {
                        if self.profile.privacy().is_some() {
                            return Err(DialError::Denied);
                        }
                        let answer = timeout(
                            Duration::from_secs(2),
                            resolver.resolve_all(&destination.host, destination.port),
                        )
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .ok_or(DialError::Unavailable)?;
                        let ips = answer.ips().collect::<Vec<IpAddr>>();
                        if ips.is_empty() {
                            return Err(DialError::Unavailable);
                        }
                        resolved = Some(ips);
                    }
                    Err(Need::Unavailable) => return Err(DialError::Denied),
                }
            }
        }
        Ok((
            self.default_group(),
            None,
            resolved.as_ref().map(|ips| ips[0]),
        ))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unavailable_rule_inputs_cannot_reach_a_later_direct_rule() {
        let destination = Destination::new("resource.invalid", 443).unwrap();
        for (rule, expected) in [
            ("IP-CIDR,192.0.2.0/24,REJECT", "unavailable"),
            ("NOT,((IP-CIDR,192.0.2.0/24)),REJECT", "unavailable"),
            ("IP-CIDR,192.0.2.0/24,REJECT,no-resolve", "DIRECT"),
            ("PROCESS-NAME,example,REJECT", "denied"),
            ("NOT,((PROCESS-NAME,example)),REJECT", "denied"),
            ("DOMAIN,resource.invalid,REJECT", "REJECT"),
        ] {
            let source = format!(
                "proxies: [{{name: A, type: http, server: 127.0.0.1, port: 1}}]\nrules: ['{rule}', 'MATCH,DIRECT']"
            );
            let profile = CompiledProfile::parse(source.as_bytes()).unwrap();
            for network in [Network::Tcp, Network::Udp] {
                let result = profile
                    .rule_target(&destination, &crate::egress::NoFallback, None, network)
                    .await;
                let target = match result {
                    Ok((target, _, _)) => target,
                    Err(DialError::Denied) => "denied",
                    Err(DialError::Unavailable) => "unavailable",
                };
                assert_eq!(target, expected, "{rule}");
            }
        }
    }
}
