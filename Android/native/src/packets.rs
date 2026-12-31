use anyhow::{Result, bail};
use fastway_tunnel::{CancellationToken, MTU, PacketSession, TcpRelay};
use std::{
    os::fd::{IntoRawFd, RawFd},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite},
    net::unix::pipe::Receiver,
    time::{Instant, sleep},
};

const RECOVERY_PROBATION: Duration = Duration::from_millis(250);

pub(crate) async fn run(
    relay: impl TcpRelay,
    tun: RawFd,
    cancel: Receiver,
    progress: impl FnMut(i32) -> Result<bool>,
) -> Result<()> {
    supervise(
        relay,
        cancel,
        progress,
        || {
            let mut cfg = tun::Configuration::default();
            cfg.mtu(MTU).raw_fd(crate::duplicate(tun)?.into_raw_fd());
            #[cfg(target_os = "macos")]
            cfg.platform_config(|config| {
                config.packet_information(false);
            });
            Ok(tun::create_as_async(&cfg)?)
        },
        Duration::from_secs(5),
        Duration::from_secs(60),
    )
    .await
}

async fn supervise<D>(
    relay: impl TcpRelay,
    mut cancel: Receiver,
    mut progress: impl FnMut(i32) -> Result<bool>,
    mut open: impl FnMut() -> Result<D>,
    delay: Duration,
    healthy: Duration,
) -> Result<()>
where
    D: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut session = PacketSession::default();
    let mut byte = [0];
    let mut attempt = 0;
    while attempt <= 3 {
        if attempt > 0 {
            if !progress(attempt)? {
                bail!("recovery disabled");
            }
            tokio::select! {
                biased;
                signal = cancel.read(&mut byte) => return signal.map(|_| ()).map_err(Into::into),
                _ = sleep(delay * (1 << (attempt - 1))) => {},
            }
        }
        let device = match open() {
            Ok(device) => device,
            Err(_) if attempt > 0 && attempt < 3 => {
                attempt += 1;
                continue;
            }
            Err(error) => return Err(error),
        };
        let stop = CancellationToken::new();
        let _cleanup = stop.clone().drop_guard();
        let packets = session.run(device, relay.clone(), stop.clone());
        tokio::pin!(packets);
        if attempt > 0 {
            tokio::select! {
                biased;
                signal = cancel.read(&mut byte) => return signal.map(|_| ()).map_err(Into::into),
                _ = &mut packets => { attempt += 1; continue; },
                _ = sleep(RECOVERY_PROBATION) => {},
            }
        }
        if !progress(0)? {
            bail!("not authorized");
        }
        let ready = Instant::now();
        tokio::select! {
            biased;
            signal = cancel.read(&mut byte) => {
                stop.cancel();
                let _ = packets.await;
                signal?;
                return Ok(());
            }
            _ = &mut packets => attempt = if ready.elapsed() >= healthy { 1 } else { attempt + 1 },
        }
    }
    bail!("packet loop stopped")
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastway_tunnel::Engine;
    use tokio::io::duplex;
    use tokio::net::unix::pipe;
    use tokio::time::timeout;

    fn unused() -> Engine {
        Engine {
            pid: 0,
            uid: 0,
            port: 1.try_into().unwrap(),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn retries_only_after_a_running_packet_loop_fails() {
        for (start, recover, expected) in [
            (false, true, vec![]),
            (true, false, vec![0, 1]),
            (true, true, vec![0, 1, 2, 3]),
        ] {
            let (_writer, reader) = pipe::pipe().unwrap();
            let mut stages = Vec::new();
            let mut opens = 0;
            let result = supervise(
                unused(),
                reader,
                |attempt| {
                    stages.push(attempt);
                    Ok(attempt == 0 || recover)
                },
                || {
                    opens += 1;
                    if !start || opens == 3 {
                        bail!("could not open")
                    }
                    Ok(duplex(512).0)
                },
                Duration::from_millis(1),
                Duration::from_secs(60),
            );
            assert!(
                timeout(Duration::from_secs(2), result)
                    .await
                    .unwrap()
                    .is_err()
            );
            assert_eq!(opens, if start && recover { 4 } else { 1 });
            assert_eq!(stages, expected);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn pipe_eof_cancels_pending_recovery_and_restored_workers() {
        for stop_during_retry in [true, false] {
            let (writer, reader) = pipe::pipe().unwrap();
            let mut writer = Some(writer);
            let (device, _peer) = duplex(512);
            let mut devices = [duplex(512).0, device].into_iter();
            let mut stages = Vec::new();
            let result = supervise(
                unused(),
                reader,
                |attempt| {
                    stages.push(attempt);
                    if stages.len() == if stop_during_retry { 2 } else { 3 } {
                        drop(writer.take());
                    }
                    Ok(true)
                },
                || Ok(devices.next().unwrap()),
                if stop_during_retry {
                    Duration::from_secs(5)
                } else {
                    Duration::from_millis(1)
                },
                Duration::from_secs(60),
            );
            timeout(Duration::from_secs(2), result)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                stages,
                if stop_during_retry {
                    vec![0, 1]
                } else {
                    vec![0, 1, 0]
                }
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_healthy_worker_restores_the_retry_budget() {
        let (_writer, reader) = pipe::pipe().unwrap();
        let (device, peer) = duplex(512);
        let mut devices = [duplex(512).0, device].into_iter();
        let mut stages = Vec::new();
        let mut peer = Some(peer);
        let result = supervise(
            unused(),
            reader,
            |attempt| {
                stages.push(attempt);
                if stages.len() == 3 {
                    let closing = peer.take().unwrap();
                    tokio::spawn(async move {
                        sleep(Duration::from_millis(50)).await;
                        drop(closing);
                    });
                }
                Ok(stages.len() < 4)
            },
            || Ok(devices.next().unwrap()),
            Duration::from_millis(1),
            Duration::from_millis(20),
        );
        assert!(
            timeout(Duration::from_secs(2), result)
                .await
                .unwrap()
                .is_err()
        );
        assert_eq!(stages, vec![0, 1, 0, 1]);
    }
}
