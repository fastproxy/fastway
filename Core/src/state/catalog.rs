use super::{
    ROUTE_ATTEMPTS, Route,
    prepare::Slots,
    probes::{ProbeHistory, ProbeIndex, ProbeKey, ProbeSpec},
    providers::ProviderData,
    service::ServicePlan,
};
use crate::{
    config::{CompiledProfile, Group, Mode, Node},
    egress::Egress,
    outbound::{Connector, MuxConnector},
};
use anyhow::{Context, Result, ensure};
use arrayvec::ArrayVec;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// Display names are local to a source. A pin survives fresh connector
/// instances, but never follows a same-named node into a different source.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct NodeKey {
    pub provider: Option<Arc<str>>,
    pub name: Arc<str>,
}

pub(super) struct Entry {
    pub id: u64,
    pub key: NodeKey,
    pub kind: String,
    pub protocol_version: Option<u8>,
    pub network: Option<&'static str>,
    pub endpoint: (String, u16),
    pub connector: Option<Connector>,
    pub mux_source: Option<Box<Node>>,
}

impl Entry {
    pub fn new(node: &Node, provider: Option<Arc<str>>) -> Arc<Self> {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        const NETWORKS: &[&str] = &[
            "h2",
            "hysteria2",
            "quic",
            "udp",
            "tcp",
            "raw",
            "ws",
            "websocket",
            "grpc",
            "http",
            "httpupgrade",
            "http-upgrade",
            "xhttp",
            "splithttp",
        ];
        let host = node.server.trim_end_matches('.').trim_matches(['[', ']']);
        let host = host.parse::<std::net::IpAddr>().map_or_else(
            |_| host.to_ascii_lowercase(),
            |ip| ip.to_canonical().to_string(),
        );
        let connector = if provider.is_some() && node.uses_local_identity() {
            None
        } else {
            Connector::from_node(node).ok()
        };
        Arc::new(Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            key: NodeKey {
                provider,
                name: node.name.as_str().into(),
            },
            kind: node.kind.clone(),
            protocol_version: match node.kind.as_str() {
                "tuic" if connector.is_some() => Some(if node.token.is_some() { 4 } else { 5 }),
                "snell" => node.version,
                _ => None,
            },
            network: node.network.as_deref().and_then(|configured| {
                if node.kind == "mieru" && configured.eq_ignore_ascii_case("tcp") {
                    return Some("tcp");
                }
                NETWORKS.iter().copied().find(|&name| name == configured)
            }),
            endpoint: (host, node.port),
            mux_source: (connector.is_some() && MuxConnector::eligible(node))
                .then(|| Box::new(node.clone())),
            connector,
        })
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Target {
    Node(NodeKey),
    Named(String), // validated group or built-in action
}

impl Target {
    pub fn name(&self) -> &str {
        match self {
            Self::Node(key) => &key.name,
            Self::Named(name) => name,
        }
    }
}

pub(super) struct Member {
    pub label: String,
    pub target: Target,
    pub available: bool,
    pub probe: Option<ProbeKey>,
}

pub(super) struct GroupState {
    pub members: Vec<Member>,
    pub fixed: Option<usize>,
    automatic_leaf_group: bool,
    candidates: ArrayVec<usize, ROUTE_ATTEMPTS>,
    fallback: Option<Target>,
}

impl GroupState {
    pub fn current(&self) -> Option<&str> {
        self.candidates
            .first()
            .map(|&idx| self.members[idx].label.as_str())
            .or_else(|| self.fallback.as_ref().map(Target::name))
    }

    pub fn fixed_label(&self) -> Option<&str> {
        self.fixed.map(|idx| self.members[idx].label.as_str())
    }

    pub fn has_automatic_alternatives(&self) -> bool {
        self.automatic_leaf_group && self.fixed.is_none() && self.candidates.len() > 1
    }

    pub fn leading_probes(&self) -> impl Iterator<Item = &ProbeKey> {
        self.candidates
            .iter()
            .filter_map(|&idx| self.members[idx].probe.as_ref())
    }

    fn primary(&self) -> Option<&Target> {
        self.candidates
            .first()
            .map(|&idx| &self.members[idx].target)
            .or(self.fallback.as_ref())
    }
}

pub(super) struct Catalog {
    pub profile: Arc<CompiledProfile>,
    pub egress: Arc<Egress>,
    pub generation: u64,
    pub revision: u64,
    pub rules_revision: u64,
    pub mode: Mode,
    pub global: Option<Target>,
    pub inline: Arc<[Arc<Entry>]>,
    pub providers: BTreeMap<String, Arc<ProviderData>>,
    pub nodes: HashMap<NodeKey, Arc<Entry>>,
    pub groups: HashMap<String, GroupState>,
    // A bare name must be unambiguous. "use" always resolves through the
    // actual provider, even when the same label occurs in other providers.
    names: HashMap<String, Option<Target>>,
    pub probes: ProbeIndex,
    pub history: HashMap<ProbeKey, ProbeHistory>,
    pub service: Option<ServicePlan>,
    pub private_spares: Slots,
    pub private_epoch: u64,
    private_pinned: bool,
    pub warning: Option<&'static str>,
    pub provider_errors: BTreeMap<String, &'static str>,
}

#[derive(Debug, thiserror::Error)]
#[error("the update would invalidate a fixed route")]
pub(super) struct InvalidPin;

impl Catalog {
    pub(super) fn inline_entries(profile: &CompiledProfile) -> Result<Arc<[Arc<Entry>]>> {
        profile
            .profile
            .proxies
            .iter()
            .map(|node| {
                let entry = Entry::new(node, None);
                ensure!(
                    !node.uses_local_identity() || entry.connector.is_some(),
                    "invalid Fastway mTLS endpoint or identity"
                );
                Ok(entry)
            })
            .collect()
    }

    pub fn build(
        profile: Arc<CompiledProfile>,
        providers: BTreeMap<String, Arc<ProviderData>>,
        egress: Arc<Egress>,
        previous: Option<&Self>,
    ) -> Result<Self> {
        let inline = match previous {
            Some(old) => old.inline.clone(),
            None => Self::inline_entries(&profile)?,
        };
        let mut names = HashMap::new();
        for name in ["DIRECT", "REJECT", "REJECT-DROP"]
            .into_iter()
            .chain(profile.groups.iter().map(|g| g.config.name.as_str()))
        {
            names.insert(name.to_owned(), Some(Target::Named(name.to_owned())));
        }
        let mut nodes = HashMap::new();
        for entry in inline
            .iter()
            .chain(providers.values().flat_map(|p| p.entries.iter()))
        {
            let key = &entry.key;
            ensure!(
                nodes.insert(key.clone(), entry.clone()).is_none(),
                "duplicate node name in source"
            );
            names
                .entry(key.name.to_string())
                .and_modify(|value| {
                    // A declared group or inline node takes precedence over a
                    // provider label. Two bare provider matches are ambiguous.
                    if matches!(value, Some(Target::Node(other)) if other.provider.is_some()) {
                        *value = None;
                    }
                })
                .or_insert_with(|| Some(Target::Node(key.clone())));
        }
        ensure!(
            nodes.values().any(|n| n.connector.is_some()),
            "no compatible nodes could be loaded"
        );
        let network_changed = previous.is_some_and(|old| !Arc::ptr_eq(&old.egress, &egress));
        let mut catalog = Self {
            generation: previous.map_or(1, |old| old.generation + u64::from(network_changed)),
            revision: previous.map_or(1, |old| old.revision + 1),
            rules_revision: previous.map_or(1, |old| {
                old.rules_revision
                    + u64::from(
                        !Arc::ptr_eq(&profile, &old.profile)
                            && profile.profile.rules != old.profile.profile.rules,
                    )
            }),
            mode: previous.map_or(profile.profile.mode, |old| {
                if profile.profile.mode == old.profile.profile.mode {
                    old.mode
                } else {
                    profile.profile.mode
                }
            }),
            profile: profile.clone(),
            egress,
            inline,
            providers,
            nodes,
            names,
            groups: HashMap::new(),
            history: HashMap::new(),
            service: None,
            private_spares: Slots::default(),
            private_epoch: previous.map_or(0, |old| old.private_epoch),
            private_pinned: previous.is_some_and(|old| old.private_pinned),
            probes: ProbeIndex::default(),
            global: None,
            warning: None,
            provider_errors: previous
                .map(|old| old.provider_errors.clone())
                .unwrap_or_default(),
        };
        for &idx in &profile.group_order {
            let group = &profile.groups[idx];
            let name = &group.config.name;
            let old = previous.and_then(|old| old.groups.get(name));
            let state = catalog.build_group(idx, group, old)?;
            catalog.groups.insert(name.clone(), state);
        }
        catalog.validate_rules(&profile)?;
        catalog
            .probes
            .add_unassigned(&catalog.nodes, catalog.generation)?;
        if let Some(old) = previous {
            if !network_changed {
                for (key, history) in &old.history {
                    if catalog.probes.contains(key) {
                        catalog.history.insert(key.clone(), history.clone());
                    }
                }
            }
            if let Some(global) = &old.global {
                if catalog.available(global) {
                    catalog.global = Some(global.clone());
                } else if matches!(global, Target::Named(_)) {
                    catalog.warning = Some("原全局策略组已移除，已恢复默认策略组。");
                } else {
                    return Err(InvalidPin.into());
                }
            }
        }
        for idx in 0..profile.groups.len() {
            catalog.update_ranking(idx);
        }
        Ok(catalog)
    }

    pub fn validate_rules(&self, profile: &CompiledProfile) -> Result<()> {
        for name in &profile.rule_targets {
            let target = self.resolve(name)?;
            ensure!(
                self.available(target),
                "rule points to an unavailable route"
            );
        }
        Ok(())
    }

    pub fn resolve(&self, name: &str) -> Result<&Target> {
        self.names
            .get(name)
            .context("unknown route target")?
            .as_ref()
            .context("ambiguous route target")
    }

    fn available(&self, target: &Target) -> bool {
        match target {
            Target::Node(key) => self
                .nodes
                .get(key)
                .is_some_and(|entry| entry.connector.is_some()),
            Target::Named(name) => {
                crate::config::builtin(name)
                    || self.groups.get(name).is_some_and(|g| g.primary().is_some())
            }
        }
    }

    fn build_group(
        &mut self,
        idx: usize,
        group: &Group,
        old: Option<&GroupState>,
    ) -> Result<GroupState> {
        let config = &group.config;
        let mut targets = Vec::new();
        for name in &config.proxies {
            targets.push(self.resolve(name)?.clone());
        }
        for name in &config.providers {
            if let Some(provider) = self.providers.get(name) {
                targets.extend(
                    provider
                        .entries
                        .iter()
                        .map(|entry| Target::Node(entry.key.clone())),
                );
            }
        }
        let mut seen = HashSet::new();
        targets.retain(|target| group.includes(target.name()) && seen.insert(target.clone()));
        let mut counts = HashMap::new();
        for target in &targets {
            *counts.entry(target.name()).or_insert(0) += 1;
        }
        let spec = ProbeSpec::new(Some(group))?;
        let mut labels = HashSet::new();
        let mut members = Vec::with_capacity(targets.len());
        for target in &targets {
            let name = target.name();
            let mut label = name.to_owned();
            if counts[name] > 1
                && let Target::Node(key) = target
                && let Some(source) = &key.provider
            {
                label = format!("{name} [{source}]");
            }
            ensure!(labels.insert(label.clone()), "ambiguous group label");
            let available = self.available(target);
            let probe = if available && let Target::Node(key) = target {
                Some(
                    self.probes
                        .add(&self.nodes[key], idx, group, spec.clone(), self.generation),
                )
            } else {
                None
            };
            members.push(Member {
                label,
                target: target.clone(),
                available,
                probe,
            });
        }
        let fallback = config
            .empty_fallback
            .as_deref()
            .map(|name| self.resolve(name).cloned())
            .transpose()?;
        ensure!(
            fallback
                .as_ref()
                .is_none_or(|target| self.available(target)),
            "invalid empty fallback"
        );
        let find = |target: &Target| {
            members
                .iter()
                .position(|m| m.available && &m.target == target)
        };
        let fixed = old
            .and_then(|g| g.fixed.map(|i| &g.members[i].target))
            .map(|target| find(target).ok_or(InvalidPin))
            .transpose()?;
        let mut candidates = ArrayVec::new();
        // Seed the previous primary for tolerance and make the group's
        // availability visible to parents before all groups are ranked.
        if let Some(i) = old
            .and_then(GroupState::primary)
            .and_then(find)
            .or_else(|| members.iter().position(|m| m.available))
        {
            candidates.push(i);
        }
        Ok(GroupState {
            automatic_leaf_group: config.kind == "url-test"
                && members.iter().any(|m| m.available)
                && members.iter().all(|m| matches!(m.target, Target::Node(_))),
            members,
            fixed,
            candidates,
            fallback,
        })
    }

    pub fn set_mode(&mut self, mode: Mode) {
        if self.mode != mode {
            self.mode = mode;
            self.service = None;
            self.private_spares = Slots::default();
            self.revision += 1;
        }
    }

    pub fn select(&mut self, name: &str, label: Option<&str>) -> Result<()> {
        if name == "GLOBAL" {
            self.global = label
                .map(|name| {
                    let target = self.resolve(name)?;
                    ensure!(self.available(target), "unavailable global route");
                    Ok::<_, anyhow::Error>(target.clone())
                })
                .transpose()?;
        } else {
            let idx = self
                .profile
                .groups
                .iter()
                .position(|g| g.config.name == name)
                .context("unknown group")?;
            let group = self.groups.get_mut(name).context("unknown group")?;
            group.fixed = label
                .map(|label| {
                    group
                        .members
                        .iter()
                        .position(|m| m.label == label && m.available)
                        .context("unknown or unsupported group member")
                })
                .transpose()?;
            if self.profile.groups[idx].config.service_checks {
                self.service = None;
            }
            self.update_ranking(idx);
        }
        self.warning = None;
        self.private_spares = Slots::default();
        self.revision += 1;
        Ok(())
    }

    pub fn sync_private(&mut self, choice: super::private::Choice) {
        if self.private_epoch == choice.epoch {
            return;
        }
        self.private_epoch = choice.epoch;
        self.private_pinned = !choice.default;
        self.private_spares = Slots::default();
        self.history.clear();
        for idx in 0..self.profile.groups.len() {
            self.update_ranking(idx);
        }
        self.revision += 1;
    }

    pub fn update_ranking(&mut self, idx: usize) -> bool {
        let config = &self.profile.groups[idx].config;
        let group = self.groups.get_mut(&config.name).unwrap();
        let current = group.candidates.first().copied();
        group.candidates.clear();
        if let Some(i) = group.fixed {
            group.candidates.push(i);
            return current != Some(i);
        }
        let quality = |member: &Member| {
            member
                .probe
                .as_ref()
                .and_then(|key| self.history.get(key))
                .map(ProbeHistory::score)
        };
        // Only three paths are ever tried. Stable insertion preserves the
        // configured order of ties, without allocating and sorting all nodes.
        let mut best = ArrayVec::<(u64, usize), ROUTE_ATTEMPTS>::new();
        for (i, member) in group
            .members
            .iter()
            .enumerate()
            .filter(|(_, m)| m.available)
        {
            if config.kind == "select" || self.private_pinned {
                group.candidates.push(i);
                return current != Some(i);
            }
            let delay = quality(member);
            let score = if config.kind == "fallback" {
                u64::from(delay == Some(None))
            } else {
                match delay {
                    Some(Some(ms)) => ms,
                    None => u64::MAX - 1,
                    Some(None) => u64::MAX,
                }
            };
            let at = best.partition_point(|&(other, _)| other <= score);
            if at < ROUTE_ATTEMPTS {
                if best.is_full() {
                    best.pop();
                }
                best.insert(at, (score, i));
            }
        }
        if config.kind == "url-test"
            && let Some(i) = current
            && let Some(delay) = quality(&group.members[i]).flatten()
            && let Some(&(first, _)) = best.first()
            && delay <= first.saturating_add(config.tolerance)
        {
            group.candidates.push(i);
        }
        for (_, i) in best {
            if !group.candidates.contains(&i) && !group.candidates.is_full() {
                group.candidates.push(i);
            }
        }
        current != group.candidates.first().copied()
    }

    pub fn can_race(&self, target: &Target) -> bool {
        let Target::Named(name) = target else {
            return false;
        };
        self.groups
            .get(name)
            .is_some_and(GroupState::has_automatic_alternatives)
    }

    pub fn routes(&self, target: &Target, output: &mut ArrayVec<Route, ROUTE_ATTEMPTS>) {
        if output.is_full() {
            return;
        }
        match target {
            Target::Node(key) => output.push(Route::Node(self.nodes[key].clone())),
            Target::Named(name) => match name.as_str() {
                "DIRECT" => output.push(Route::Direct),
                "REJECT" | "REJECT-DROP" => output.push(Route::Reject),
                _ => {
                    let group = &self.groups[name];
                    if group.candidates.is_empty() {
                        if let Some(fallback) = &group.fallback {
                            self.routes(fallback, output);
                        }
                    } else {
                        for &i in &group.candidates {
                            self.routes(&group.members[i].target, output);
                        }
                    }
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(kind: &str) -> Catalog {
        let source = format!(
            r#"
proxies:
  - {{name: A, type: http, server: 127.0.0.1, port: 1}}
  - {{name: B, type: http, server: 127.0.0.1, port: 2}}
  - {{name: C, type: http, server: 127.0.0.1, port: 3}}
  - {{name: D, type: http, server: 127.0.0.1, port: 4}}
proxy-groups:
  - {{name: G, type: {kind}, proxies: [A, B, C, D], tolerance: 7}}
"#
        );
        parse_catalog(&source)
    }

    fn parse_catalog(source: &str) -> Catalog {
        Catalog::build(
            Arc::new(CompiledProfile::parse(source.as_bytes()).unwrap()),
            BTreeMap::new(),
            Arc::new(crate::egress::configure(None).unwrap()),
            None,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn catalog_only_exposes_recognized_configured_networks() {
        let catalog = parse_catalog(
            r#"
proxies:
  - {name: Plain, type: http, server: 127.0.0.1, port: 1}
  - {name: Explicit, type: http, server: 127.0.0.1, port: 2, network: tcp}
  - {name: Unknown, type: http, server: 127.0.0.1, port: 3, network: untrusted-value}
  - {name: H3, type: masque, server: 127.0.0.1, port: 4, network: quic}
  - {name: HY, type: hysteria2, server: 127.0.0.1, port: 5, network: udp}
  - {name: M, type: mieru, server: 127.0.0.1, port: 6, network: TCP}
proxy-groups:
  - {name: Group, type: select, proxies: [Plain, Explicit, Unknown, DIRECT, H3, HY, M]}
"#,
        );
        let status = serde_json::to_value(catalog.subscription_catalog()).unwrap();
        let nodes = &status["groups"][0]["nodes"];
        assert_eq!(nodes[1]["network"], "tcp");
        assert_eq!(nodes[4]["network"], "quic");
        assert_eq!(nodes[5]["network"], "udp");
        assert_eq!(nodes[6]["network"], "tcp");
        for idx in [0, 2, 3] {
            assert!(nodes[idx].get("network").is_none());
        }
        let text = status.to_string();
        assert!(!text.contains("untrusted-value"));
        assert!(!text.contains("127.0.0.1"));
    }

    fn rank(catalog: &mut Catalog, delays: [Option<u64>; 4]) -> Vec<usize> {
        for (m, delay) in catalog.groups["G"].members.iter().zip(delays) {
            let mut history = ProbeHistory::default();
            history.record(1, delay);
            catalog.history.insert(m.probe.clone().unwrap(), history);
        }
        catalog.update_ranking(0);
        catalog.groups["G"].candidates.to_vec()
    }

    #[tokio::test]
    async fn ranking_preserves_ties_tolerance_and_fixed_selection() {
        let mut catalog = fixture("url-test");
        assert_eq!(
            rank(&mut catalog, [Some(47), Some(40), Some(40), Some(41)]),
            [0, 1, 2]
        );
        assert_eq!(
            rank(&mut catalog, [Some(48), Some(40), Some(40), Some(41)]),
            [1, 2, 3]
        );
        catalog.select("G", Some("D")).unwrap();
        assert_eq!(
            rank(&mut catalog, [Some(30), Some(40), Some(41), None]),
            [3]
        );
        catalog.select("G", None).unwrap();
        assert_eq!(catalog.groups["G"].current(), Some("A"));
    }

    #[tokio::test]
    async fn fallback_only_demotes_failed_nodes_and_select_never_fails_over() {
        let times = [None, Some(60), Some(20), None];
        assert_eq!(rank(&mut fixture("fallback"), times), [1, 2, 0]);
        assert_eq!(rank(&mut fixture("select"), times), [0]);
    }
}
