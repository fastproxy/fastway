use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, RwLock, Weak},
    time::Duration,
};

use serde::Serialize;
use tokio::time::Instant;

use super::{Choice, Controller, Session};
use crate::{
    config::OPENAI_DOMAINS,
    outbound::Destination,
    private_transport::Transport,
    state::{Catalog, adaptive::Observation, public_target},
};

const THRESHOLD: usize = 8 * 1024 * 1024;
const LIFETIME: Duration = Duration::from_secs(10 * 60);
const CAPACITY: usize = 128;

const AI: &[&str] = &[
    "anthropic.com",
    "claude.ai",
    "claude.com",
    "claudeusercontent.com",
    "gemini.google.com",
    "ai.google.dev",
    "aistudio.google.com",
    "generativelanguage.googleapis.com",
    "perplexity.ai",
    "grok.com",
    "x.ai",
    "copilot.microsoft.com",
    "githubcopilot.com",
    "cursor.com",
    "cursor.sh",
    "mistral.ai",
    "deepseek.com",
];
const VIDEO: &[&str] = &[
    "googlevideo.com",
    "nflxvideo.net",
    "ttvnw.net",
    "video.twimg.com",
    "vimeocdn.com",
    "tiktokcdn.com",
];
const DOWNLOAD: &[&str] = &[
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
    "github-releases.githubusercontent.com",
    "codeload.github.com",
    "downloads.sourceforge.net",
    "dl.google.com",
    "download.microsoft.com",
    "download.visualstudio.microsoft.com",
    "files.pythonhosted.org",
    "releases.ubuntu.com",
    "cdn.kernel.org",
    "download.docker.com",
    "download.jetbrains.com",
    "steamcontent.com",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(in crate::state) enum TrafficClass {
    General,
    Ai,
    Video,
    Download,
    Learned,
}

impl TrafficClass {
    pub(in crate::state) fn transport(self) -> Transport {
        match self {
            Self::General | Self::Ai => Transport::H2,
            Self::Video | Self::Download | Self::Learned => Transport::WireGuard,
        }
    }
}

fn web(target: &Destination) -> bool {
    matches!(target.port, 80 | 443) && target.ip.is_none() && public_target(target)
}

#[derive(Clone, Default)]
pub(in crate::state) struct Downloads(VecDeque<(Destination, Instant)>);

impl Downloads {
    pub(in crate::state) fn classify(&self, target: &Destination) -> TrafficClass {
        if !web(target) {
            return TrafficClass::General;
        }
        let host = target.host.as_str();
        let matches = |domains: &[&str]| {
            domains.iter().any(|&suffix| {
                host == suffix || host.strip_suffix(suffix).is_some_and(|s| s.ends_with('.'))
            })
        };
        if matches(OPENAI_DOMAINS) || matches(AI) {
            return TrafficClass::Ai;
        }
        if matches(VIDEO) {
            return TrafficClass::Video;
        }
        if matches(DOWNLOAD) {
            return TrafficClass::Download;
        }
        if self
            .0
            .iter()
            .any(|(entry, expires)| entry == target && *expires > Instant::now())
        {
            TrafficClass::Learned
        } else {
            TrafficClass::General
        }
    }

    pub(super) fn expire(&mut self) {
        while self
            .0
            .front()
            .is_some_and(|(_, expires)| *expires <= Instant::now())
        {
            self.0.pop_front();
        }
    }

    pub(in crate::state) fn remember(&mut self, target: Destination) {
        let now = Instant::now();
        self.0
            .retain(|(entry, expires)| *entry != target && *expires > now);
        if self.0.len() == CAPACITY {
            self.0.pop_front();
        }
        self.0.push_back((target, now + LIFETIME));
    }
}

enum Observer {
    Private {
        session: Weak<Mutex<Session>>,
        epoch: u64,
    },
    Adaptive {
        catalog: Weak<RwLock<Catalog>>,
        observation: Observation,
        started: Option<Instant>,
    },
}

struct Transfer {
    observer: Observer,
    target: Destination,
    remaining: usize,
}

#[derive(Default)]
pub(crate) struct DownloadWatch(Option<Box<Transfer>>);

impl Controller {
    pub(in crate::state) fn watch(&self, choice: Choice, target: &Destination) -> DownloadWatch {
        DownloadWatch(
            (choice.traffic == Some(TrafficClass::General) && web(target)).then(|| {
                Box::new(Transfer {
                    observer: Observer::Private {
                        session: Arc::downgrade(&self.0),
                        epoch: choice.epoch,
                    },
                    target: target.clone(),
                    remaining: THRESHOLD,
                })
            }),
        )
    }
}

impl DownloadWatch {
    #[cfg(target_os = "linux")]
    pub(crate) fn active(&self) -> bool {
        self.0.is_some()
    }

    pub(in crate::state) fn adaptive(
        catalog: &Arc<RwLock<Catalog>>,
        observation: Observation,
        target: &Destination,
    ) -> Self {
        Self(
            (web(target) && observation.traffic != TrafficClass::Ai).then(|| {
                Box::new(Transfer {
                    observer: Observer::Adaptive {
                        catalog: Arc::downgrade(catalog),
                        observation,
                        started: None,
                    },
                    target: target.clone(),
                    remaining: THRESHOLD,
                })
            }),
        )
    }

    pub(crate) fn received(&mut self, count: usize) {
        let Some(pending) = self.0.as_mut() else {
            return;
        };
        if let Observer::Adaptive { started, .. } = &mut pending.observer {
            started.get_or_insert_with(Instant::now);
        }
        if count < pending.remaining {
            pending.remaining -= count;
            return;
        }
        let transfer = self.0.take().unwrap();
        match transfer.observer {
            Observer::Private { session, epoch } => {
                if let Some(session) = session.upgrade() {
                    let mut session = session.lock().unwrap();
                    if session.choice.epoch == epoch {
                        session.downloads.remember(transfer.target);
                    }
                }
            }
            Observer::Adaptive {
                catalog,
                observation,
                started,
            } => {
                let elapsed = started.unwrap().elapsed();
                if let Some(catalog) = catalog.upgrade() {
                    catalog.write().unwrap().record_download(
                        observation,
                        transfer.target,
                        elapsed,
                        THRESHOLD,
                    );
                }
            }
        }
    }
}
