use std::time::Duration;

use tokio::time::Instant;

use super::{Sample, Transport};

const FRESH: Duration = Duration::from_secs(30 * 60);
pub(super) const HOLD: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Objective {
    Smart,
    Fastest,
    Latency,
    Stable,
}

pub(super) struct Comparison {
    finished: Instant,
    candidates: Vec<Candidate>,
}

struct Candidate {
    transport: Transport,
    download: f64,
    upload: f64,
    latency: f64,
    jitter: f64,
    reliability: f64,
}

impl Candidate {
    fn measured(transport: Transport, sample: Sample) -> Option<Self> {
        if transport == Transport::Socks4 || sample.successes < 4 {
            return None;
        }
        Some(Self {
            transport,
            download: sample.download_mbps?,
            upload: sample.upload_mbps?,
            latency: sample.ttfb_ms?.max(0.01),
            jitter: sample.jitter_ms?,
            reliability: f64::from(sample.successes) / f64::from(sample.attempts),
        })
    }
}

impl Comparison {
    pub(super) fn new(samples: Vec<(Transport, Sample)>) -> Self {
        Self {
            finished: Instant::now(),
            candidates: samples
                .into_iter()
                .filter_map(|(kind, sample)| Candidate::measured(kind, sample))
                .collect(),
        }
    }

    pub(super) fn expires(&self) -> Instant {
        self.finished + FRESH
    }

    pub(super) fn pick(&self, objective: Objective, incumbent: Transport) -> Option<Transport> {
        if Instant::now() >= self.expires()
            || !self.candidates.iter().any(|c| c.transport == Transport::H2)
        {
            return None;
        }
        let current = self.candidates.iter().find(|c| c.transport == incumbent)?;
        let mut down = current.download;
        let mut up = current.upload;
        let mut first = current.latency;
        for c in &self.candidates {
            down = down.max(c.download);
            up = up.max(c.upload);
            first = first.min(c.latency);
        }
        let score = |candidate: &Candidate| {
            let throughput = 0.8 * candidate.download / down + 0.2 * candidate.upload / up;
            let latency = first / candidate.latency;
            let stability = candidate.reliability.powi(2) * first / (first + candidate.jitter);
            match objective {
                Objective::Fastest => throughput,
                Objective::Latency => latency,
                Objective::Stable => stability,
                Objective::Smart => 0.45 * throughput + 0.35 * latency + 0.20 * stability,
            }
        };
        let mut winner = current;
        for candidate in &self.candidates {
            if score(candidate) > score(winner) {
                winner = candidate;
            }
        }
        Some(if score(winner) > 1.05 * score(current) {
            winner.transport
        } else {
            incumbent
        })
    }
}
