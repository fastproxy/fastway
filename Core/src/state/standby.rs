use super::{
    DialError, Entry, dial,
    providers::{USAGE_HEADER, Usage},
    quality::Attempt,
};
use crate::{
    config::{MAX_PROFILE, NodeList, StandbyPolicy},
    egress::Egress,
    outbound::{BoxStream, Connector, Destination},
};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    ffi::CString,
    fs::File,
    future::poll_fn,
    io::{self, Read},
    net::{IpAddr, Ipv4Addr},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::Poll,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::{sleep, timeout};

pub(super) struct Standby {
    until: u64,
    nodes: Vec<Arc<Entry>>,
    active: AtomicUsize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Status {
    state: &'static str,
    until: u64,
    active_count: usize,
}

impl Standby {
    pub(super) fn load(policy: &StandbyPolicy, dir: &Path) -> Arc<Self> {
        let mut standby = Self {
            until: policy.until,
            nodes: Vec::new(),
            active: AtomicUsize::new(0),
        };
        standby.nodes = standby.read_nodes(policy, dir).unwrap_or_default();
        Arc::new(standby)
    }

    fn read_nodes(&mut self, policy: &StandbyPolicy, dir: &Path) -> Result<Vec<Arc<Entry>>> {
        let directory = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(dir)?;
        let name = CString::new(format!("{}.yaml", policy.cache))?;
        let flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
        let fd = unsafe { libc::openat(directory.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error().into());
        }
        // SAFETY: openat returned a fresh descriptor and File takes sole ownership.
        let file = unsafe { File::from_raw_fd(fd) };
        let meta = file.metadata()?;
        const LIMIT: u64 = MAX_PROFILE as u64 + 256;
        ensure!(
            meta.is_file()
                && meta.len() <= LIMIT
                && meta.nlink() == 1
                && meta.uid() == unsafe { libc::geteuid() }
                && matches!(meta.mode() & 0o7777, 0o400 | 0o600),
            "unsafe cache"
        );
        let mut bytes = Vec::new();
        file.take(LIMIT + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= LIMIT && format!("{:x}", Sha256::digest(&bytes)) == policy.sha256,
            "cache mismatch"
        );
        let data = bytes.strip_prefix(USAGE_HEADER).context("missing usage")?;
        let end = data
            .iter()
            .position(|b| *b == b'\n')
            .context("missing usage")?;
        let usage: Usage = serde_json::from_slice(&data[..end])?;
        ensure!(usage.expire != 0, "missing expiry");
        self.until = self.until.min(usage.expire);
        ensure!(!self.remaining().is_zero(), "expired");
        let mut list = NodeList::parse_standby(&data[end + 1..])?;
        policy
            .indices
            .iter()
            .enumerate()
            .map(|(rank, &index)| {
                let node = list
                    .proxies
                    .get_mut(index)
                    .context("invalid standby index")?;
                ensure!(!node.uses_local_identity(), "invalid standby type");
                node.name = format!("Standby {}", rank + 1);
                let entry = Entry::new(node, Some("standby".into()));
                ensure!(entry.connector.is_some(), "unsupported standby");
                Ok(entry)
            })
            .collect()
    }

    pub(super) fn status(&self) -> Status {
        let active_count = self.active.load(Ordering::Relaxed);
        let state = if self.remaining().is_zero() {
            "expired"
        } else if self.nodes.is_empty() {
            "unavailable"
        } else if active_count > 0 {
            "active"
        } else {
            "ready"
        };
        Status {
            state,
            until: self.until,
            active_count,
        }
    }

    fn remaining(&self) -> Duration {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::MAX);
        Duration::from_secs(self.until).saturating_sub(now)
    }

    // Recheck wall time on every wake before polling a dial. A monotonic
    // sleep alone can leave time on the clock after laptop suspend.
    async fn expired(&self) {
        let mut timer = std::pin::pin!(sleep(Duration::ZERO));
        poll_fn(|cx| {
            loop {
                let left = self.remaining();
                if left.is_zero() {
                    return Poll::Ready(());
                }
                std::task::ready!(timer.as_mut().poll(cx));
                timer.set(sleep(left.min(Duration::from_secs(1))));
            }
        })
        .await
    }

    pub(super) async fn connect_for_user_request<'a>(
        policy: Option<&'a Arc<Self>>,
        primary: &'a Entry,
        destination: &Destination,
        egress: &Egress,
        attempt: &mut Attempt,
    ) -> Result<(&'a Entry, BoxStream, Option<Lease>), DialError> {
        let Some(Connector::FastwayMtls(client)) = &primary.connector else {
            return Err(DialError::Unavailable);
        };
        let ready = policy
            .filter(|p| !p.nodes.is_empty() && !p.remaining().is_zero() && eligible(destination));
        let result = client
            .connect(
                destination,
                &egress.dialer,
                egress.resolver.as_ref(),
                ready.map(|_| Duration::from_secs(3)),
                &mut attempt.waited,
            )
            .await;
        let reason = match result {
            Ok(stream) => return Ok((primary, stream, None)),
            Err(reason) => reason,
        };
        attempt.failure = Some(reason);
        let standby = ready
            .filter(|_| reason.unreachable())
            .ok_or(DialError::Unavailable)?;
        for node in &standby.nodes {
            let open = dial::dial_node(node, destination, egress);
            tokio::select! {
                biased;
                _ = standby.expired() => break,
                result = timeout(Duration::from_millis(1250), open) => {
                    if let Ok(Some(stream)) = result && !standby.remaining().is_zero() {
                        standby.active.fetch_add(1, Ordering::Relaxed);
                        return Ok((node, stream, Some(Lease(standby.clone()))));
                    }
                }
            }
        }
        Err(DialError::Unavailable)
    }
}

pub(crate) struct Lease(Arc<Standby>);

impl Lease {
    pub(crate) fn expired(&self) -> impl Future<Output = ()> + use<> {
        let standby = self.0.clone();
        async move { standby.expired().await }
    }

    pub(crate) fn check(&self) -> io::Result<()> {
        if self.0.remaining().is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::Relaxed);
    }
}

fn eligible(target: &Destination) -> bool {
    matches!(target.port, 80 | 443) && public_target(target)
}

pub(crate) fn public_target(target: &Destination) -> bool {
    if !target.canonical_host {
        return false;
    }
    if let Some(ip) = target.ip {
        let IpAddr::V4(ip) = ip else {
            return false;
        };
        return public_ipv4(ip);
    }
    let Some((_, suffix)) = target.host.rsplit_once('.') else {
        return false;
    };
    target.host.split('.').all(|label| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
    }) && (suffix.len() >= 2 && suffix.bytes().all(|c| c.is_ascii_alphabetic())
        || suffix.starts_with("xn--") && suffix.len() > 4)
        && !matches!(
            suffix,
            "localhost"
                | "local"
                | "internal"
                | "localdomain"
                | "lan"
                | "home"
                | "arpa"
                | "onion"
                | "invalid"
                | "example"
                | "test"
                | "corp"
                | "private"
                | "intranet"
                | "alt"
        )
}

pub(crate) fn public_ipv4(ip: Ipv4Addr) -> bool {
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_documentation()
        || matches!(
            ip.octets(),
            [0 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [192, 0, 0, _]
                | [192, 31, 196, _]
                | [192, 52, 193, _]
                | [192, 88, 99, _]
                | [192, 175, 48, _]
                | [198, 18 | 19, ..]
                | [168, 63, 129, 16]
        ))
}

#[cfg(test)]
mod tests;
