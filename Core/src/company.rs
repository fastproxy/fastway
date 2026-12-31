#[cfg(test)]
pub(crate) mod fixtures;
pub(crate) mod routes;

use std::{
    io::{BufRead, Read},
    sync::{Arc, RwLock},
};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::{
    egress::Egress,
    openconnect::{self, Failure, Login},
};
use routes::{Routes, Tunnel};

pub(crate) struct Company {
    pub(crate) routes: Routes,
    session: RwLock<Session>,
}

struct Session {
    physical: Option<Arc<Egress>>,
    revision: u64,
    phase: Phase,
}

enum Phase {
    Disconnected,
    Connecting(CancellationToken),
    Connected(Arc<Tunnel>),
    Stopping,
    NetworkChanged,
    Failed(Failure),
}

impl Phase {
    fn busy(&self) -> bool {
        matches!(
            self,
            Self::Connecting(_) | Self::Connected(_) | Self::Stopping
        )
    }

    fn close(&self) {
        match self {
            Self::Connecting(stop) => stop.cancel(),
            Self::Connected(tunnel) => tunnel.close(),
            _ => {}
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Status {
    #[serde(rename = "companyVPN")]
    state: &'static str,
    #[serde(rename = "companyVPNRevision")]
    revision: u64,
}

#[derive(Deserialize)]
#[serde(tag = "command", rename_all = "lowercase", deny_unknown_fields)]
enum Command {
    Connect(Login),
    Disconnect,
    #[serde(skip)]
    Invalid,
}

impl Company {
    pub(crate) fn from_environment(physical: Option<Arc<Egress>>) -> Result<Option<Self>> {
        let Some(json) = std::env::var_os("FASTWAY_COMPANY_ROUTES") else {
            return Ok(None);
        };
        let routes = Routes::parse(json.to_str().unwrap_or_default())
            .map_err(|_| anyhow::anyhow!("invalid company VPN destinations"))?;
        Ok(Some(Self {
            routes,
            session: RwLock::new(Session {
                physical,
                revision: 0,
                phase: Phase::Disconnected,
            }),
        }))
    }

    #[cfg(test)]
    pub(crate) fn test(routes: Routes, tunnel: Option<Arc<Tunnel>>) -> Self {
        Self {
            routes,
            session: RwLock::new(Session {
                physical: None,
                revision: 0,
                phase: tunnel.map_or(Phase::Disconnected, Phase::Connected),
            }),
        }
    }

    pub(crate) fn tunnel(&self) -> Option<Arc<Tunnel>> {
        match &self.session.read().unwrap().phase {
            Phase::Connected(tunnel) => Some(tunnel.clone()),
            _ => None,
        }
    }

    pub(crate) fn status(&self) -> Status {
        let session = self.session.read().unwrap();
        Status {
            state: match session.phase {
                Phase::Disconnected => "disconnected",
                Phase::Connecting(_) => "connecting",
                Phase::Connected(ref tunnel)
                    if !self.routes.domains.is_empty() && tunnel.dns.is_none() =>
                {
                    "connectedNoDNS"
                }
                Phase::Connected(_) => "connected",
                Phase::Stopping => "stopping",
                Phase::NetworkChanged => "networkChanged",
                Phase::Failed(Failure::Missing) => "missing",
                Phase::Failed(Failure::Timeout) => "timeout",
                Phase::Failed(Failure::Invalid) => "invalid",
                Phase::Failed(Failure::Failed) => "failed",
            },
            revision: session.revision,
        }
    }

    pub(crate) fn set_egress(&self, physical: Option<Arc<Egress>>) -> Result<()> {
        let mut session = self.session.write().unwrap();
        if session.phase.busy() {
            ensure!(
                session.physical.is_some() == physical.is_some(),
                "company VPN active"
            );
            if physical.is_some() {
                session.phase.close();
                session.phase = Phase::Stopping;
            }
        }
        session.physical = physical;
        Ok(())
    }

    pub(crate) async fn supervise(&self, shutdown: CancellationToken) {
        let (tx, mut input) = mpsc::channel(2);
        std::thread::spawn(move || read_commands(std::io::stdin().lock(), tx));
        while let Some(command) = receive(&mut input, &shutdown).await {
            let stop = CancellationToken::new();
            let (login, physical) = {
                let mut session = self.session.write().unwrap();
                session.revision += 1;
                match command {
                    Command::Connect(login) => {
                        session.phase = Phase::Connecting(stop.clone());
                        (login, session.physical.clone())
                    }
                    Command::Disconnect => {
                        session.phase = Phase::Disconnected;
                        continue;
                    }
                    Command::Invalid => {
                        session.phase = Phase::Failed(Failure::Invalid);
                        continue;
                    }
                }
            };
            let active = self.connect(login, stop.clone(), physical);
            tokio::pin!(active);
            loop {
                tokio::select! {
                    failure = &mut active => {
                        let mut session = self.session.write().unwrap();
                        session.phase.close();
                        session.phase = match session.phase {
                            Phase::Stopping => Phase::NetworkChanged,
                            _ => Phase::Failed(failure),
                        };
                        break;
                    }
                    next = receive(&mut input, &shutdown) => {
                        {
                            let mut session = self.session.write().unwrap();
                            if let Some(command) = &next {
                                session.revision += 1;
                                if !matches!(command, Command::Disconnect) {
                                    continue;
                                }
                            }
                            session.phase.close();
                            session.phase = Phase::Stopping;
                        }
                        stop.cancel();
                        active.await;
                        self.session.write().unwrap().phase = Phase::Disconnected;
                        if next.is_none() {
                            return;
                        }
                        break;
                    }
                }
            }
        }
    }

    async fn connect(
        &self,
        login: Login,
        stop: CancellationToken,
        physical: Option<Arc<Egress>>,
    ) -> Failure {
        let (send, ready) = oneshot::channel();
        let child = openconnect::run(login, stop.clone(), send, physical);
        tokio::pin!(child);
        let link = tokio::select! {
            result = &mut child => return result.err().unwrap_or(Failure::Failed),
            link = ready => link,
        };
        let Ok(link) = link else {
            return child.await.err().unwrap_or(Failure::Failed);
        };
        if let Ok(tunnel) = Tunnel::start(link) {
            {
                let mut session = self.session.write().unwrap();
                if !stop.is_cancelled() {
                    session.phase = Phase::Connected(tunnel.clone());
                }
            }
            tokio::select! {
                result = &mut child => return result.err().unwrap_or(Failure::Failed),
                _ = tunnel.closed() => {}
            }
        }
        stop.cancel();
        let _ = child.await;
        Failure::Failed
    }
}

async fn receive(
    input: &mut mpsc::Receiver<Command>,
    shutdown: &CancellationToken,
) -> Option<Command> {
    tokio::select! {
        biased;
        _ = shutdown.cancelled() => None,
        next = input.recv() => next,
    }
}

fn read_commands(mut input: impl BufRead, tx: mpsc::Sender<Command>) {
    let mut line = Zeroizing::new(Vec::with_capacity(8193));
    loop {
        line.clear();
        if input
            .by_ref()
            .take(8193)
            .read_until(b'\n', &mut line)
            .is_err()
            || !line.ends_with(b"\n")
        {
            return;
        }
        let command = serde_json::from_slice(&line).unwrap_or(Command::Invalid);
        zeroize::Zeroize::zeroize(&mut *line);
        if tx.blocking_send(command).is_err() {
            return;
        }
    }
}
