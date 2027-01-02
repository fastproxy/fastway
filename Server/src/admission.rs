use std::{
    collections::BTreeMap,
    net::IpAddr,
    sync::{Arc, Mutex},
};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

const PER_SOURCE: usize = 8;

pub struct Sources {
    counts: Mutex<BTreeMap<IpAddr, usize>>,
    limit: usize,
}

impl Default for Sources {
    fn default() -> Self {
        Self {
            counts: Mutex::default(),
            limit: PER_SOURCE,
        }
    }
}

pub fn for_worker(index: usize, workers: usize) -> (Arc<Semaphore>, Arc<Sources>) {
    let share = |total: usize| total / workers + usize::from(index < total % workers);
    let sources = Sources {
        limit: share(PER_SOURCE),
        ..Sources::default()
    };
    (Arc::new(Semaphore::new(share(32))), Arc::new(sources))
}

pub struct Handshake {
    sources: Arc<Sources>,
    ip: IpAddr,
    _slot: OwnedSemaphorePermit,
}

impl Sources {
    pub fn admit(self: &Arc<Self>, ip: IpAddr, slot: OwnedSemaphorePermit) -> Option<Handshake> {
        let ip = ip.to_canonical();
        let mut sources = self.counts.lock().unwrap();
        let count = sources.entry(ip).or_default();
        if *count >= self.limit {
            return None;
        }
        *count += 1;
        Some(Handshake {
            sources: self.clone(),
            ip,
            _slot: slot,
        })
    }
}

impl Drop for Handshake {
    fn drop(&mut self) {
        let mut sources = self.sources.counts.lock().unwrap();
        let count = sources.get_mut(&self.ip).unwrap();
        *count -= 1;
        if *count == 0 {
            sources.remove(&self.ip);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn same_source_and_global_handshakes_are_bounded_across_each_group() {
        for workers in 1..=8 {
            let mut total = 0;
            let mut same_source = 0;
            for index in 0..workers {
                let (slots, sources) = for_worker(index, workers);
                let mut active = Vec::new();
                for host in 1..=32 {
                    let ip = Ipv4Addr::new(127, 0, 0, host);
                    while let Ok(slot) = slots.clone().try_acquire_owned() {
                        let Some(guard) = sources.admit(ip.into(), slot) else {
                            break;
                        };
                        if host == 1 {
                            same_source += 1;
                        }
                        active.push(guard);
                    }
                }
                assert!(!active.is_empty());
                total += active.len();
            }
            assert_eq!(total, 32);
            assert_eq!(same_source, 8);
        }
    }

    #[tokio::test]
    async fn full_source_leaves_capacity_for_others_and_recovers_on_cancellation() {
        let sources = Arc::new(Sources::default());
        let slots = Arc::new(Semaphore::new(32));
        let admit = |ip| sources.admit(ip, slots.clone().try_acquire_owned().unwrap());
        let first = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let second = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
        let mut pending: Vec<_> = (0..8).map(|_| admit(first).unwrap()).collect();
        assert!(admit(first).is_none());
        assert!(admit(Ipv4Addr::LOCALHOST.to_ipv6_mapped().into()).is_none());
        let other = admit(second).unwrap();
        let stalled = pending.pop().unwrap();
        let task = tokio::spawn(async move {
            let _handshake = stalled;
            std::future::pending::<()>().await;
        });
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        pending.push(admit(first).unwrap());
        assert!(admit(first).is_none());
        drop((pending, other));
        assert_eq!(slots.available_permits(), 32);
        assert!(sources.counts.lock().unwrap().is_empty());
    }
}
