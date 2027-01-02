use super::{
    State,
    catalog::{Catalog, Target},
    providers::Usage,
    timestamp_at,
};
use crate::config::{CompiledProfile, Mode};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// A missing revision requests a full section. /status always requests both.
#[derive(Deserialize, Default)]
pub struct Versions {
    catalog: Option<u64>,
    rules: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    #[serde(flatten)]
    company: Option<crate::company::Status>,
    mode: Mode,
    proxy_port: u16,
    upload_total: u64,
    download_total: u64,
    active_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    standby: Option<super::standby::Status>,
    #[serde(skip_serializing_if = "Option::is_none")]
    quality: Option<super::quality::Status>,
    catalog_revision: u64,
    rules_revision: u64,
    warning: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    groups: Option<Vec<GroupStatus>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    providers: Option<Vec<ProviderStatus>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unsupported_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rules: Option<RuleSources>,
}

struct RuleSources(Arc<CompiledProfile>);

impl Serialize for RuleSources {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.profile.rules.serialize(serializer)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupStatus {
    name: String,
    kind: String,
    current: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bulk_current: Option<String>,
    fixed: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fixed_identity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    website: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    multiplexed: Option<bool>,
    nodes: Vec<NodeStatus>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeStatus {
    node_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    protocol_version: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    network: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    udp: Option<bool>,
    name: String,
    kind: String,
    delay: Option<u64>,
    tested: bool,
    available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    excluded: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatus {
    name: String,
    nodes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    skipped: Option<usize>,
    usage: Option<Usage>,
    refresh_seconds: u64,
}

impl State {
    pub fn group_info(&self, name: &str) -> Option<serde_json::Value> {
        let catalog = self.routing_catalog();
        let group = catalog
            .profile
            .groups
            .iter()
            .find(|group| group.config.name == name)?;
        let selection = catalog.groups.get(name)?;
        let mut status = serde_json::json!({
            "now": catalog.current(name).unwrap_or_default(),
            "fixed": selection.fixed_label(),
            "all": selection.members.iter().map(|m| &m.label).collect::<Vec<_>>(),
            "testUrl": group.config.url,
        });
        if let Some((website, multiplexed)) = catalog.service_status(name) {
            status["website"] = serde_json::json!(website);
            status["multiplexed"] = multiplexed.into();
        }
        Some(status)
    }

    pub fn provider_info(&self, name: &str) -> Option<serde_json::Value> {
        let catalog = self.catalog.read().unwrap();
        let provider = catalog.providers.get(name)?;
        let nodes: Vec<_> = provider.entries.iter().map(|entry| {
            let delay = catalog.probes.by_node.get(&entry.id).and_then(|key| catalog.history.get(key)).and_then(|h| h.latest());
            serde_json::json!({
                "name":entry.key.name.as_ref(),
                "type":entry.kind,
                "alive":delay.is_some(),
                "udp":entry.udp,
                "history": delay.map(|value| vec![serde_json::json!({"delay":value})]).unwrap_or_default(),
            })
        }).collect();
        Some(serde_json::json!({
            "updatedAt": timestamp_at(provider.updated_at),
            "subscriptionInfo": provider.usage,
            "proxies": nodes,
        }))
    }

    pub fn snapshot(&self, versions: Versions) -> Snapshot {
        let mut catalog = self.routing_catalog();
        if catalog.mux_retired()
            || self
                .private
                .as_ref()
                .is_some_and(|c| c.choice().epoch != catalog.private_epoch)
        {
            drop(catalog);
            let mut next = self.catalog.write().unwrap();
            next.remove_retired_mux();
            if let Some(controller) = &self.private {
                next.sync_private(controller.choice());
            }
            drop(next);
            catalog = self.catalog.read().unwrap();
        }
        let (upload_total, download_total, active_count) = self.stats.totals();
        let changed = versions.catalog != Some(catalog.revision);
        Snapshot {
            company: self.company.as_ref().map(|vpn| vpn.status()),
            mode: catalog.mode,
            proxy_port: self.mixed_port,
            upload_total,
            download_total,
            active_count,
            standby: self.standby.as_ref().map(|s| s.status()),
            quality: self.quality.as_ref().map(|window| window.status()),
            catalog_revision: catalog.revision,
            rules_revision: catalog.rules_revision,
            warning: catalog
                .warning
                .or_else(|| catalog.provider_errors.values().next().copied())
                .or_else(|| {
                    (!catalog.rule_errors.is_empty()
                        && catalog
                            .profile
                            .remote_rules()
                            .any(|name| catalog.rule_errors.contains(name)))
                    .then_some("规则集更新失败，已保留上次验证通过的分流规则。")
                }),
            groups: changed.then(|| catalog.group_status()),
            providers: changed.then(|| catalog.provider_status()),
            unsupported_count: changed.then(|| {
                catalog
                    .nodes
                    .values()
                    .filter(|n| n.connector.is_none())
                    .count()
                    + catalog.providers.values().map(|p| p.skipped).sum::<usize>()
            }),
            rules: (versions.rules != Some(catalog.rules_revision))
                .then(|| RuleSources(Arc::clone(&catalog.profile))),
        }
    }
}

#[derive(Serialize)]
pub(super) struct SubscriptionCatalog {
    groups: Vec<GroupStatus>,
    providers: Vec<ProviderStatus>,
    #[serde(rename = "standbyUntil", skip_serializing_if = "Option::is_none")]
    standby_until: Option<u64>,
}

impl Catalog {
    pub(super) fn subscription_catalog(&self) -> SubscriptionCatalog {
        SubscriptionCatalog {
            groups: self.group_status(),
            providers: self.provider_status(),
            standby_until: self
                .profile
                .profile
                .x_fastway_standby
                .as_ref()
                .map(|s| s.until),
        }
    }

    fn group_status(&self) -> Vec<GroupStatus> {
        self.profile
            .groups
            .iter()
            .map(|group| {
                let name = &group.config.name;
                let selection = &self.groups[name];
                let nodes = selection
                    .members
                    .iter()
                    .map(|m| {
                        let node = match &m.target {
                            Target::Node(key) => Some(&self.nodes[key]),
                            Target::Named(_) => None,
                        };
                        let history = m.probe.as_ref().and_then(|key| self.history.get(key));
                        NodeStatus {
                            name: m.label.clone(),
                            node_id: node.map(|n| n.id),
                            kind: node.map_or_else(|| "内置".into(), |n| n.kind.clone()),
                            protocol_version: node.and_then(|n| n.protocol_version),
                            network: node.and_then(|n| n.network),
                            udp: node
                                .filter(|n| self.node_udp(n) && !group.config.disable_udp)
                                .map(|_| true),
                            delay: history.and_then(|h| h.latest()),
                            tested: history.is_some(),
                            available: m.available,
                            excluded: selection.adaptive.as_ref().map(|pool| pool.excluded(m)),
                        }
                    })
                    .collect();
                let service = self.service_status(name);
                GroupStatus {
                    name: name.clone(),
                    kind: group.config.kind.clone(),
                    current: self.current(name).map(str::to_owned),
                    bulk_current: selection
                        .bulk_index()
                        .map(|i| selection.members[i].label.clone()),
                    fixed: selection.fixed_label().map(str::to_owned),
                    fixed_identity: self.fixed_identity(name),
                    website: service.and_then(|(website, _)| website.map(str::to_owned)),
                    multiplexed: service.map(|(_, enabled)| enabled),
                    nodes,
                }
            })
            .collect()
    }

    fn provider_status(&self) -> Vec<ProviderStatus> {
        self.profile
            .profile
            .proxy_providers
            .iter()
            .map(|(name, source)| {
                let provider = self.providers.get(name);
                ProviderStatus {
                    name: name.clone(),
                    nodes: provider.map_or(0, |p| p.entries.len()),
                    skipped: provider.map(|p| p.skipped).filter(|&n| n > 0),
                    usage: provider.and_then(|p| p.usage),
                    refresh_seconds: source.interval().as_secs(),
                }
            })
            .collect()
    }
}
