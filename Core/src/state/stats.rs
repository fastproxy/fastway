use super::timestamp_at;
use crate::outbound::{BoxStream, Destination};
use serde::{Serialize, Serializer};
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Connections {
    upload_total: u64,
    download_total: u64,
    connections: Vec<ActiveFlow>,
}

struct ActiveFlow(u64, Arc<FlowInfo>);

impl Serialize for ActiveFlow {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Record<'a> {
            id: String,
            metadata: Metadata<'a>,
            upload: u64,
            download: u64,
            start: String,
            chains: &'a [String],
            rule: &'a str,
            rule_payload: &'a str,
        }

        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Metadata<'a> {
            host: &'a str,
            #[serde(rename = "destinationIP")]
            destination_ip: &'a str,
            destination_port: String,
            network: &'static str,
            multiplexed: bool,
            preconnected: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            private_transport: Option<&'static str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            traffic_class: Option<super::private::TrafficClass>,
        }

        let Self(id, info) = self;
        let destination = &info.destination;
        let trace = &info.trace;
        let (host, destination_ip) = match destination.ip {
            Some(_) => ("", destination.host.as_str()),
            None => (destination.host.as_str(), ""),
        };
        Record {
            id: id.to_string(),
            metadata: Metadata {
                host,
                destination_ip,
                destination_port: destination.port.to_string(),
                network: match trace.network {
                    crate::config::Network::Tcp => "tcp",
                    crate::config::Network::Udp => "udp",
                },
                multiplexed: trace.multiplexed,
                preconnected: trace.preconnected,
                private_transport: trace.private_transport.map(|transport| transport.id()),
                traffic_class: trace.traffic,
            },
            upload: info.upload.load(Ordering::Relaxed),
            download: info.download.load(Ordering::Relaxed),
            start: timestamp_at(info.started),
            chains: &trace.chain,
            rule: &trace.rule,
            rule_payload: &trace.payload,
        }
        .serialize(serializer)
    }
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

    #[cfg(any(test, feature = "mobile"))]
    pub fn connections(&self) -> serde_json::Value {
        serde_json::json!(self.connection_snapshot())
    }

    pub(crate) fn connection_snapshot(&self) -> impl Serialize + use<> {
        let (upload_total, download_total, _) = self.totals();
        let connections = self
            .flows
            .as_ref()
            .map(|flows| {
                flows
                    .read()
                    .unwrap()
                    .iter()
                    .map(|(&id, info)| ActiveFlow(id, info.clone()))
                    .collect()
            })
            .unwrap_or_default();
        Connections {
            upload_total,
            download_total,
            connections,
        }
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
