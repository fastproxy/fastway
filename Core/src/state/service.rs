use super::{
    ROUTE_ATTEMPTS, Route,
    catalog::{Catalog, Entry, Target},
    prepare::Slots,
    probes::ProbeKey,
};
use crate::{
    config::{Input, Mode, Network},
    outbound::{Destination, MuxConnector},
};
use arrayvec::ArrayVec;
use std::{collections::HashSet, sync::Arc};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

const SHORTLIST: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lane {
    Chat,
    Website,
}

impl Lane {
    fn for_destination(destination: &Destination) -> Option<Self> {
        if destination.port != 443 {
            return None;
        }
        let host = destination.host.as_str();
        let under = |domain: &str| {
            host == domain || host.strip_suffix(domain).is_some_and(|p| p.ends_with('.'))
        };
        if matches!(
            host,
            "openai.com" | "www.openai.com" | "developers.openai.com"
        ) || under("oaistatic.com")
            || under("oaiusercontent.com")
            || under("cdn.openaimerge.com")
        {
            Some(Self::Website)
        } else if under("chatgpt.com") || under("openai.com") || under("oaistatsig.com") {
            Some(Self::Chat)
        } else {
            None
        }
    }
}

pub(super) struct ServicePlan {
    group: usize,
    chat: usize,
    website: Option<usize>,
    mux: Option<Arc<MuxConnector>>,
    page: Arc<Semaphore>,
    spares: Slots,
}

impl ServicePlan {
    fn try_reserve_first_plain_page(&self, host: &str) -> Option<OwnedSemaphorePermit> {
        match host {
            "chatgpt.com" | "www.chatgpt.com" | "chat.openai.com" | "codex.openai.com" => {
                self.page.clone().try_acquire_owned().ok()
            }
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct Transport<'a> {
    pub mux: Option<Arc<MuxConnector>>,
    pub page_permit: Option<OwnedSemaphorePermit>,
    pub spares: Option<&'a Slots>,
}

pub(super) struct Candidate {
    pub member: usize,
    pub key: ProbeKey,
    pub last_id: u64,
    pub codex: Option<u64>,
    pub website: [Option<u64>; 3],
    pub mux: Option<(u64, Arc<MuxConnector>)>,
}

fn sorted_successes(samples: &[Option<u64>]) -> Option<[u64; 3]> {
    let [Some(a), Some(b), Some(c)] = samples.last_chunk::<3>()? else {
        return None;
    };
    let mut times = [*a, *b, *c];
    times.sort_unstable();
    Some(times)
}

pub(super) fn confirmed(samples: &[Option<u64>]) -> Option<u64> {
    let [best, median, worst] = sorted_successes(samples)?;
    Some(median + (worst - best) / 4)
}

impl Catalog {
    pub fn mux_retired(&self) -> bool {
        self.service
            .as_ref()
            .and_then(|plan| plan.mux.as_ref())
            .is_some_and(|pool| !pool.healthy())
    }

    pub fn remove_retired_mux(&mut self) {
        if let Some(plan) = self.service.as_mut()
            && plan.mux.as_ref().is_some_and(|pool| !pool.healthy())
        {
            plan.mux = None;
            self.revision += 1;
        }
    }

    pub fn transport(&self, lane: Option<Lane>, destination: &Destination) -> Transport<'_> {
        let mut transport = Transport::default();
        let config = &self.profile.profile;
        if config.x_fastway_preconnect == Some(true)
            && config.proxy_providers.is_empty()
            && let [only] = config.proxies.as_slice()
            && only.uses_local_identity()
        {
            transport.spares = Some(&self.private_spares);
            return transport;
        }
        let (Some(lane), Some(plan)) = (lane, &self.service) else {
            return transport;
        };
        if lane == Lane::Chat
            && let Some(pool) = plan.mux.as_ref().filter(|p| p.healthy())
        {
            transport.page_permit = plan.try_reserve_first_plain_page(&destination.host);
            if transport.page_permit.is_none() {
                transport.mux = Some(pool.clone());
                if destination.host != "api.openai.com" {
                    return transport;
                }
            }
        }
        if plan.website.is_some() && self.profile.profile.x_fastway_preconnect != Some(false) {
            transport.spares = Some(&plan.spares);
        }
        transport
    }

    pub fn service_status(&self, name: &str) -> Option<(Option<&str>, bool)> {
        let plan = self.service.as_ref()?;
        if self.profile.groups[plan.group].config.name != name {
            return None;
        }
        let website = plan
            .website
            .map(|i| self.groups[name].members[i].label.as_str());
        Some((
            website,
            plan.mux.as_ref().is_some_and(|pool| pool.healthy()),
        ))
    }

    pub fn clear_service(&mut self) {
        if self.service.take().is_some() {
            self.revision += 1;
        }
    }

    pub fn current(&self, name: &str) -> Option<&str> {
        let group = &self.groups[name];
        if let Some(plan) = &self.service
            && self.profile.groups[plan.group].config.name == name
        {
            return Some(&group.members[plan.chat].label);
        }
        group.current()
    }

    fn uses_group(&self, host: &str, name: &str) -> bool {
        let input = Input {
            host,
            port: 443,
            ip: None,
            network: Network::Tcp,
            executable: None,
            resolved: None,
        };
        match self
            .profile
            .rules
            .scan(host)
            .evaluate(&input, &self.profile.sets)
        {
            Ok(Some(index)) => self.profile.rules.target(index) == name,
            Ok(None) => self.profile.default_group() == name,
            Err(_) => false,
        }
    }

    fn service_entry(&self, group: usize, member: usize) -> &Arc<Entry> {
        let name = &self.profile.groups[group].config.name;
        let Target::Node(key) = &self.groups[name].members[member].target else {
            unreachable!("service candidates are leaf nodes");
        };
        &self.nodes[key]
    }

    fn service_limit(&self, group: usize) -> u64 {
        self.groups[&self.profile.groups[group].config.name]
            .leading_probes()
            .filter_map(|k| self.history.get(k)?.score())
            .min()
            .map_or(0, |ms| ms + ms.max(100))
    }

    pub fn service_candidates(&self, ready: &[ProbeKey]) -> Option<(usize, Vec<Candidate>)> {
        if self.mode != Mode::Rule {
            return None;
        }
        let idx = self
            .profile
            .groups
            .iter()
            .position(|g| g.config.service_checks)?;
        let name = &self.profile.groups[idx].config.name;
        let group = &self.groups[name];
        if !group.has_automatic_alternatives()
            || !self.uses_group("chatgpt.com", name)
            || !self.uses_group("openai.com", name)
        {
            return None;
        }
        let limit = self.service_limit(idx);
        let ready: HashSet<_> = ready.iter().collect();
        let mut healthy: Vec<_> = group
            .members
            .iter()
            .enumerate()
            .filter_map(|(member, m)| {
                let key = m.probe.as_ref()?;
                let score = self.history.get(key)?.score()?;
                (score <= limit && ready.contains(key)).then_some((score, member, key))
            })
            .collect();
        if healthy.len() < 2 {
            return None;
        }
        healthy.sort_unstable_by_key(|&(score, member, _)| (score, member));

        let host = |rank: usize| &self.service_entry(idx, healthy[rank].1).endpoint.0;
        let mut ranks: ArrayVec<usize, SHORTLIST> = (0..2).collect();
        for rank in 2..healthy.len() {
            let ingress = host(rank);
            if ranks.iter().all(|&i| host(i) != ingress) {
                ranks.push(rank);
                if ranks.is_full() {
                    break;
                }
            }
        }
        for rank in 2..healthy.len().min(SHORTLIST) {
            if !ranks.is_full() && !ranks.contains(&rank) {
                ranks.push(rank);
            }
        }
        ranks.sort_unstable();
        let candidates = ranks
            .into_iter()
            .map(|i| healthy[i])
            .map(|(_, member, key)| Candidate {
                member,
                key: key.clone(),
                last_id: self.history[key].last_id,
                codex: None,
                website: [None; 3],
                mux: None,
            })
            .collect();
        Some((idx, candidates))
    }

    pub fn rank_service(&mut self, group: usize, candidates: &[Candidate]) {
        let limit = self.service_limit(group);
        let healthy = candidates.iter().filter_map(|c| {
            let score = self.history.get(&c.key)?.confirmed_score()?;
            (score <= limit).then_some((c, score))
        });
        let previous = self.service.as_ref();
        let chat = healthy.clone().min_by_key(|&(c, chat)| {
            let plain = c.codex.map_or(chat, |ms| (3 * chat + ms.min(2 * chat)) / 4);
            let score = c.mux.as_ref().map_or(plain, |&(ms, _)| {
                let max_mux_discount = plain / 5;
                ms.clamp(plain - max_mux_discount, plain)
            });
            let retention_discount = if previous.is_some_and(|p| p.chat == c.member) {
                score / 20
            } else {
                0
            };
            (c.codex.is_none(), score - retention_discount)
        });
        let next = chat.map(|(chat, _)| {
            let primary = &self.service_entry(group, chat.member).endpoint;
            let website = healthy
                .filter_map(|(c, _)| {
                    let [_, median, worst] = sorted_successes(&c.website)?;
                    let score = median.midpoint(worst);
                    let endpoint = &self.service_entry(group, c.member).endpoint;
                    let shared_ingress_penalty = if endpoint.0 != primary.0 {
                        0
                    } else if endpoint != primary {
                        score / 40
                    } else {
                        score / 20
                    };
                    Some((score + shared_ingress_penalty, c.member))
                })
                .min()
                .map(|(_, member)| member);
            ServicePlan {
                group,
                chat: chat.member,
                website,
                page: Arc::new(Semaphore::new(1)),
                spares: Slots::default(),
                mux: chat.mux.as_ref().map(|(_, pool)| pool.clone()),
            }
        });
        if next.is_some() || self.service.is_some() {
            self.service = next;
            self.revision += 1;
        }
    }

    pub fn check_service_health(&mut self) {
        let Some(plan) = &self.service else {
            return;
        };
        let group = &self.groups[&self.profile.groups[plan.group].config.name];
        let limit = self.service_limit(plan.group);
        let healthy = |i: usize| {
            let key = group.members[i].probe.as_ref().unwrap();
            self.history[key].score().is_some_and(|ms| ms <= limit)
        };
        if !healthy(plan.chat) {
            self.clear_service();
        } else if plan.website.is_some_and(|i| !healthy(i)) {
            let plan = self.service.as_mut().unwrap();
            plan.website = None;
            plan.spares = Slots::default();
        }
    }

    pub fn routes_for(
        &self,
        target: &Target,
        destination: &Destination,
        routes: &mut ArrayVec<Route, ROUTE_ATTEMPTS>,
    ) -> Option<Lane> {
        self.routes(target, routes);
        let plan = self.service.as_ref()?;
        let name = &self.profile.groups[plan.group].config.name;
        if !matches!(target, Target::Named(selected) if selected == name) {
            return None;
        }
        let lane = Lane::for_destination(destination)?;
        let member = match lane {
            Lane::Chat => plan.chat,
            Lane::Website => plan.website?,
        };
        let entry = self.service_entry(plan.group, member);
        routes.retain(|route| !matches!(route, Route::Node(node) if node.id == entry.id));
        if routes.is_full() {
            routes.pop();
        }
        routes.insert(0, Route::Node(entry.clone()));
        Some(lane)
    }
}
