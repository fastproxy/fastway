use crate::{gateway::Gateway, packets, relay::Relay};
use anyhow::Result;
use fastway_core::mobile::{self, Engine};
use std::{
    os::fd::RawFd,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::{
    io::AsyncReadExt,
    net::unix::pipe::Receiver,
    runtime::{Builder, Handle},
    sync::{Semaphore, oneshot},
};

const BUSY: &str = r#"{"error":"正在更新配置或切换 VPN，请稍后重试。"}"#;
const CLOSED: &str = r#"{"error":"VPN 会话已结束。"}"#;

struct Online {
    generation: i64,
    root: PathBuf,
    engine: Arc<Engine>,
    runtime: Handle,
    permits: Arc<Semaphore>,
}

enum Slot {
    Idle,
    Reserved,
    Live(Online),
}

#[cfg(test)]
pub(crate) static SESSION_TEST: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

static SESSION: Mutex<Slot> = Mutex::new(Slot::Idle);

struct Reservation;

impl Drop for Reservation {
    fn drop(&mut self) {
        *SESSION.lock().unwrap() = Slot::Idle;
    }
}

impl Reservation {
    fn acquire() -> Result<Self> {
        let mut slot = SESSION.lock().unwrap();
        if matches!(*slot, Slot::Idle) {
            *slot = Slot::Reserved;
            Ok(Self)
        } else {
            anyhow::bail!("busy")
        }
    }
}

pub(crate) fn traffic(generation: i64) -> Option<[i64; 2]> {
    let slot = SESSION.try_lock().ok()?;
    let Slot::Live(online) = &*slot else {
        return None;
    };
    (online.generation == generation).then(|| {
        let (up, down) = online.engine.traffic();
        [up as i64, down as i64]
    })
}

pub(crate) fn command(
    root: &Path,
    generation: i64,
    request: String,
    data: Vec<u8>,
) -> Result<String> {
    let mut slot = SESSION.lock().unwrap();
    match &*slot {
        Slot::Reserved => Ok(BUSY.into()),
        Slot::Live(online) => {
            if online.root != root || online.generation != generation {
                return Ok(CLOSED.into());
            }
            let Ok(permit) = online.permits.clone().try_acquire_owned() else {
                return Ok(BUSY.into());
            };
            let (tx, rx) = oneshot::channel();
            let engine = online.engine.clone();
            let root = online.root.clone();
            online.runtime.spawn(async move {
                let _permit = permit;
                let reply = mobile::command(&root, Some(&engine), &request, &data).await;
                let _ = tx.send(reply);
            });
            drop(slot);
            Ok(rx.blocking_recv().unwrap_or_else(|_| CLOSED.into()))
        }
        Slot::Idle if generation != 0 => Ok(CLOSED.into()),
        Slot::Idle => {
            *slot = Slot::Reserved;
            drop(slot);
            let _reservation = Reservation;
            let runtime = Builder::new_current_thread().enable_all().build()?;
            Ok(runtime.block_on(mobile::command(root, None, &request, &data)))
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Exit {
    Stopped = 0,
    Expired = 2,
}

pub(crate) fn run(
    root: &Path,
    generation: i64,
    gateway: Option<Gateway>,
    tun: RawFd,
    cancel: RawFd,
    progress: impl FnMut(i32) -> Result<bool>,
) -> Result<Exit> {
    let _reservation = Reservation::acquire()?;
    let runtime = Builder::new_multi_thread()
        .worker_threads(2)
        .thread_stack_size(4 << 20)
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        let mut cancel = Receiver::from_owned_fd(crate::duplicate(cancel)?)?;
        let mut byte = [0];
        let start = async {
            if let Some(gateway) = gateway {
                let private = gateway.start(root).await?;
                Ok::<_, anyhow::Error>((private.engine.clone(), Some(private)))
            } else {
                Ok((Arc::new(Engine::start(root).await?), None))
            }
        };
        let (engine, private) = tokio::select! {
            biased;
            stopped = cancel.read(&mut byte) => return stopped.map(|_| Exit::Stopped).map_err(Into::into),
            started = start => started?,
        };
        *SESSION.lock().unwrap() = Slot::Live(Online {
            generation,
            root: root.to_owned(),
            engine: engine.clone(),
            runtime: Handle::current(),
            permits: Arc::new(Semaphore::new(4)),
        });
        if let Some(relay) = private {
            tokio::select! {
                biased;
                _ = relay.expired() => return Ok(Exit::Expired),
                result = packets::run(relay.clone(), tun, cancel, progress) => result?,
            }
        } else {
            packets::run(Relay(engine), tun, cancel, progress).await?;
        }
        Ok(Exit::Stopped)
    });
    *SESSION.lock().unwrap() = Slot::Reserved;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_current_vpn_can_serve_live_commands() {
        let _serial = SESSION_TEST.blocking_lock();
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        std::fs::create_dir(path.join("assets")).unwrap();
        let status = || r#"{"op":"status"}"#.to_string();
        let profile = b"proxies: [{name: local, type: http, server: 127.0.0.1, port: 9}]\nproxy-groups: [{name: Pick, type: select, proxies: [local]}]\nrules: ['MATCH,Pick']";
        assert_eq!(command(path, 13, status(), vec![]).unwrap(), CLOSED);
        let imported = command(path, 0, r#"{"op":"import"}"#.into(), profile.to_vec()).unwrap();
        assert!(!imported.contains("error"), "{imported}");

        {
            let _reservation = Reservation::acquire().unwrap();
            assert!(Reservation::acquire().is_err());
            assert_eq!(command(path, 0, status(), vec![]).unwrap(), BUSY);
            let runtime = fastway_tunnel::packet_runtime().unwrap();
            let engine = runtime.block_on(Engine::start(path)).unwrap();
            *SESSION.lock().unwrap() = Slot::Live(Online {
                generation: 14,
                root: path.into(),
                engine: Arc::new(engine),
                runtime: runtime.handle().clone(),
                permits: Arc::new(Semaphore::new(1)),
            });
            assert_eq!(command(path, 13, status(), vec![]).unwrap(), CLOSED);
            assert_eq!(
                command(path, 0, r#"{"op":"delete"}"#.into(), vec![]).unwrap(),
                CLOSED
            );
            assert_eq!(traffic(13), None);
            assert_eq!(traffic(14), Some([0, 0]));
            let response = command(path, 14, status(), vec![]).unwrap();
            assert!(response.contains(r#""configured":true"#), "{response}");
            *SESSION.lock().unwrap() = Slot::Reserved;
        }
        assert_eq!(command(path, 14, status(), vec![]).unwrap(), CLOSED);
        assert!(command(path, 0, status(), vec![]).unwrap().contains("Pick"));
    }
}
