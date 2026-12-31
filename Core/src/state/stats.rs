use super::timestamp_at;
use crate::outbound::{BoxStream, Destination};
use std::{
    collections::HashMap,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::SystemTime,
};
use tokio_util::sync::CancellationToken;

const FLOW_SHARDS: usize = 16;

#[derive(Default)]
#[repr(align(64))]
struct Counters {
    upload: AtomicU64,
    download: AtomicU64,
}

#[derive(Default)]
pub struct Stats {
    shards: [Counters; FLOW_SHARDS],
    next_flow: AtomicU64,
    active: AtomicUsize,
    flows: Option<RwLock<HashMap<u64, Arc<FlowInfo>>>>,
}

struct FlowInfo {
    destination: Destination,
    started: SystemTime,
    trace: Trace,
    upload: AtomicU64,
    download: AtomicU64,
    cancel: CancellationToken,
}

pub struct Trace {
    pub(super) network: crate::config::Network,
    pub(super) traffic: Option<super::private::TrafficClass>,
    pub(super) private_transport: Option<crate::private_transport::Transport>,
    pub(super) chain: Vec<String>,
    pub(super) multiplexed: bool,
    pub(super) preconnected: bool,
    pub(super) rule: String,
    pub(super) payload: String,
}

impl Trace {
    pub(super) fn record_private(&mut self, choice: super::private::Choice) {
        if let Some(traffic) = choice.traffic {
            self.traffic = Some(traffic);
            self.private_transport = Some(choice.transport);
        }
    }
}

pub struct Dialed {
    pub stream: BoxStream,
    pub(crate) watch: super::DownloadWatch,
    pub trace: Option<Trace>,
    pub(crate) standby: Option<super::standby::Lease>,
    pub(crate) refill: Option<super::Refill>,
    pub(crate) page_permit: Option<tokio::sync::OwnedSemaphorePermit>,
}

impl Stats {
    pub(super) fn new(monitor: bool) -> Self {
        Self {
            flows: monitor.then(RwLock::default),
            ..Self::default()
        }
    }

    pub(super) fn monitoring(&self) -> bool {
        self.flows.is_some()
    }

    pub fn begin(self: &Arc<Self>, destination: Destination, trace: Option<Trace>) -> FlowStats {
        self.active.fetch_add(1, Ordering::Relaxed);
        let id = self.next_flow.fetch_add(1, Ordering::Relaxed) + 1;
        let info = self.flows.as_ref().zip(trace).map(|(flows, trace)| {
            let info = Arc::new(FlowInfo {
                destination,
                trace,
                started: SystemTime::now(),
                upload: AtomicU64::new(0),
                download: AtomicU64::new(0),
                cancel: CancellationToken::new(),
            });
            flows.write().unwrap().insert(id, info.clone());
            info
        });
        FlowStats {
            shared: self.clone(),
            id,
            index: id as usize % FLOW_SHARDS,
            info,
        }
    }

    pub(crate) fn totals(&self) -> (u64, u64, usize) {
        let (up, down) = self.shards.iter().fold((0, 0), |(up, down), shard| {
            (
                up + shard.upload.load(Ordering::Relaxed),
                down + shard.download.load(Ordering::Relaxed),
            )
        });
        (up, down, self.active.load(Ordering::Relaxed))
    }

    pub fn connections(&self) -> serde_json::Value {
        let (upload, download, _) = self.totals();
        let connections: Vec<_> = self
            .flows
            .as_ref()
            .map(|flows| {
                flows.read().unwrap().iter().map(|(id, info)| {
                let host = &info.destination.host;
                let mut record = serde_json::json!({
                    "id": id.to_string(),
                    "metadata": {
                        "host": if info.destination.ip.is_some() { "" } else { host },
                        "destinationIP": if info.destination.ip.is_some() { host } else { "" },
                        "destinationPort": info.destination.port.to_string(),
                        "network": match info.trace.network { crate::config::Network::Tcp => "tcp", crate::config::Network::Udp => "udp" },
                        "multiplexed": info.trace.multiplexed,
                        "preconnected": info.trace.preconnected,
                    },
                    "upload": info.upload.load(Ordering::Relaxed),
                    "download": info.download.load(Ordering::Relaxed),
                    "start": timestamp_at(info.started),
                    "chains": info.trace.chain,
                    "rule": info.trace.rule,
                    "rulePayload": info.trace.payload,
                });
                if let Some(transport) = info.trace.private_transport {
                    record["metadata"]["privateTransport"] = transport.id().into();
                }
                if let Some(class) = info.trace.traffic {
                    record["metadata"]["trafficClass"] = serde_json::json!(class);
                }
                record
            }).collect()
            })
            .unwrap_or_default();
        serde_json::json!({"uploadTotal":upload,"downloadTotal":download,"connections":connections})
    }

    pub fn close(&self, id: u64) -> bool {
        let Some(flows) = &self.flows else {
            return false;
        };
        let flows = flows.read().unwrap();
        let Some(info) = flows.get(&id) else {
            return false;
        };
        info.cancel.cancel();
        true
    }
}

pub struct FlowStats {
    shared: Arc<Stats>,
    id: u64,
    index: usize,
    info: Option<Arc<FlowInfo>>,
}

impl FlowStats {
    pub fn canceller(&self) -> Option<CancellationToken> {
        self.info.as_ref().map(|info| info.cancel.clone())
    }

    pub fn upload(&self, count: usize) {
        self.shared.shards[self.index]
            .upload
            .fetch_add(count as u64, Ordering::Relaxed);
        if let Some(info) = &self.info {
            info.upload.fetch_add(count as u64, Ordering::Relaxed);
        }
    }

    pub fn download(&self, count: usize) {
        self.shared.shards[self.index]
            .download
            .fetch_add(count as u64, Ordering::Relaxed);
        if let Some(info) = &self.info {
            info.download.fetch_add(count as u64, Ordering::Relaxed);
        }
    }
}

impl Drop for FlowStats {
    fn drop(&mut self) {
        if let Some(flows) = &self.shared.flows {
            flows.write().unwrap().remove(&self.id);
        }
        self.shared.active.fetch_sub(1, Ordering::Relaxed);
    }
}
