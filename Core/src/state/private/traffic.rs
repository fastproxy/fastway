use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use serde::Serialize;
use tokio::time::Instant;

use super::{Choice, Controller, Session};
use crate::{
    config::OPENAI_DOMAINS, outbound::Destination, private_transport::Transport,
    state::public_target,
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

#[derive(Default)]
pub(super) struct Downloads(VecDeque<(Destination, Instant)>);

impl Downloads {
    pub(super) fn classify(&self, target: &Destination) -> TrafficClass {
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
        if self.0.iter().any(|(entry, _)| entry == target) {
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

    fn remember(&mut self, target: Destination) {
        let now = Instant::now();
        self.0
            .retain(|(entry, expires)| *entry != target && *expires > now);
        if self.0.len() == CAPACITY {
            self.0.pop_front();
        }
        self.0.push_back((target, now + LIFETIME));
    }
}

struct Transfer {
    session: Weak<Mutex<Session>>,
    epoch: u64,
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
                    session: Arc::downgrade(&self.0),
                    epoch: choice.epoch,
                    target: target.clone(),
                    remaining: THRESHOLD,
                })
            }),
        )
    }
}

impl DownloadWatch {
    pub(crate) fn received(&mut self, count: usize) {
        let Some(pending) = self.0.as_mut() else {
            return;
        };
        if count < pending.remaining {
            pending.remaining -= count;
            return;
        }
        let transfer = self.0.take().unwrap();
        if let Some(session) = transfer.session.upgrade() {
            let mut session = session.lock().unwrap();
            if session.choice.epoch == transfer.epoch {
                session.downloads.remember(transfer.target);
            }
        }
    }
}
