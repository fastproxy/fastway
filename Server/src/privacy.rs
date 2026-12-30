use std::{
    io::Read,
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use rustls::pki_types::{CertificateDer, pem::PemObject};
use tokio::{
    sync::watch,
    task::spawn_blocking,
    time::{Instant, sleep, sleep_until},
};

const REFRESH: Duration = Duration::from_millis(200);
const LEASE: Duration = Duration::from_secs(1);
const PIN: &str = "privacy-client.crt";

fn pinned(dir: &Path) -> Result<CertificateDer<'static>> {
    let file = crate::credential(dir, PIN)?;
    let mut certs = CertificateDer::pem_reader_iter(file.take(64 * 1024));
    let cert = certs.next().context("Missing paired device")??;
    ensure!(certs.next().is_none(), "Expected one paired device");
    Ok(cert)
}

fn validity(cert: &CertificateDer<'_>) -> Result<(SystemTime, SystemTime)> {
    let (rest, cert) = x509_parser::parse_x509_certificate(cert)
        .map_err(|_| anyhow::anyhow!("Invalid certificate"))?;
    ensure!(rest.is_empty(), "Trailing certificate bytes");
    let time = |seconds: i64| {
        UNIX_EPOCH
            .checked_add(Duration::from_secs(seconds.max(0) as u64))
            .context("Invalid validity period")
    };
    Ok((
        time(cert.validity().not_before.timestamp())?,
        time(cert.validity().not_after.timestamp())?,
    ))
}

struct Authorization {
    device: CertificateDer<'static>,
    start: SystemTime,
    end: SystemTime,
    deadline: Instant,
    lease: watch::Sender<Instant>,
}

#[derive(Clone)]
pub(crate) struct Grant(Arc<Authorization>);

impl Grant {
    pub(crate) fn load(dir: &Path, server: &CertificateDer<'_>) -> Result<Self> {
        let device = pinned(dir)?;
        let (from, until) = validity(&device)?;
        let (server_from, server_until) = validity(server)?;
        let start = from.max(server_from);
        let end = until.min(server_until);
        let now = Instant::now();
        let wall = SystemTime::now();
        ensure!(
            wall >= start && wall < end,
            "Certificate outside validity period"
        );
        let deadline = now
            .checked_add(end.duration_since(wall)?)
            .context("Invalid expiry")?;
        Ok(Self(Arc::new(Authorization {
            device,
            start,
            end,
            deadline,
            lease: watch::channel(now + LEASE).0,
        })))
    }

    pub(crate) fn check(&self, cert: &CertificateDer<'_>) -> Result<()> {
        ensure!(
            *cert == self.0.device && self.valid(),
            "Unauthorized device"
        );
        Ok(())
    }

    pub(crate) fn deadline(&self) -> Instant {
        self.0.deadline
    }

    pub(crate) fn valid(&self) -> bool {
        let lease = *self.0.lease.borrow();
        let wall = SystemTime::now();
        wall >= self.0.start && wall < self.0.end && Instant::now() < self.deadline().min(lease)
    }

    pub(crate) async fn ended(&self) {
        let mut lease = self.0.lease.subscribe();
        loop {
            let until = (*lease.borrow_and_update()).min(self.deadline());
            if !self.valid() {
                return;
            }
            tokio::select! {
                _ = sleep_until(until) => {}
                _ = lease.changed() => {}
            }
        }
    }

    pub(crate) fn revoke(&self) {
        self.0.lease.send_replace(Instant::now());
    }

    fn extend(&self, checked: Instant) -> bool {
        self.0.lease.send_if_modified(|until| {
            let now = Instant::now();
            if now >= *until || now >= checked + LEASE {
                return false;
            }
            *until = checked + LEASE;
            true
        })
    }

    async fn renew(&self, dir: &Path) {
        loop {
            sleep(REFRESH).await;
            let checked = Instant::now();
            let path = dir.to_owned();
            let cert = spawn_blocking(move || pinned(&path)).await;
            if !matches!(cert, Ok(Ok(cert)) if self.check(&cert).is_ok()) || !self.extend(checked) {
                return;
            }
        }
    }

    pub(crate) async fn run(
        &self,
        dir: &Path,
        service: impl Future<Output = Result<()>>,
    ) -> Result<()> {
        let result = tokio::select! {
            biased;
            _ = self.ended() => Ok(()),
            _ = self.renew(dir) => Ok(()),
            result = service => result,
        };
        self.revoke();
        result
    }

    #[cfg(test)]
    pub(crate) fn for_test(device: CertificateDer<'static>, deadline: Instant) -> Self {
        Self(Arc::new(Authorization {
            device,
            start: UNIX_EPOCH,
            end: SystemTime::now() + Duration::from_secs(3600),
            deadline,
            lease: watch::channel(deadline).0,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn expired_devices_are_denied_even_if_the_sleeper_has_not_run() {
        let cert = CertificateDer::from(vec![1]);
        let grant = Grant::for_test(cert.clone(), Instant::now() + LEASE);
        assert!(grant.check(&cert).is_ok());
        assert!(grant.check(&CertificateDer::from(vec![2])).is_err());
        tokio::time::advance(LEASE).await;
        assert!(!grant.valid());
        assert!(grant.check(&cert).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_renewal_cannot_revive_a_lapsed_or_revoked_lease() {
        let grant = Grant::for_test(CertificateDer::from(vec![1]), Instant::now() + LEASE * 5);
        assert!(grant.extend(Instant::now()));
        tokio::time::advance(REFRESH).await;
        let checked = Instant::now();
        tokio::time::advance(LEASE - REFRESH).await;
        assert!(!grant.extend(checked));
        assert!(!grant.valid());
        let grant = Grant::for_test(CertificateDer::from(vec![1]), Instant::now() + LEASE);
        let checked = Instant::now();
        grant.revoke();
        assert!(!grant.extend(checked));
        assert!(!grant.valid());
    }

    #[tokio::test(start_paused = true)]
    async fn revocation_closes_active_and_future_grants() {
        let grant = Grant::for_test(CertificateDer::from(vec![1]), Instant::now() + LEASE);
        let active = grant.clone();
        let task = tokio::spawn(async move { active.ended().await });
        tokio::task::yield_now().await;
        let before = Instant::now();
        grant.revoke();
        task.await.unwrap();
        grant.ended().await;
        assert_eq!(Instant::now(), before);
        assert!(!grant.valid());
    }
}
