use std::{
    collections::BTreeMap,
    net::IpAddr,
    sync::{Arc, Mutex},
};

use tokio::sync::OwnedSemaphorePermit;

const PER_SOURCE: usize = 8;

#[derive(Default)]
pub struct Sources(Mutex<BTreeMap<IpAddr, usize>>);

pub struct Handshake {
    sources: Arc<Sources>,
    ip: IpAddr,
    _slot: OwnedSemaphorePermit,
}

impl Sources {
    pub fn admit(self: &Arc<Self>, ip: IpAddr, slot: OwnedSemaphorePermit) -> Option<Handshake> {
        let mut sources = self.0.lock().unwrap();
        let count = sources.entry(ip).or_default();
        if *count >= PER_SOURCE {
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
        let mut sources = self.sources.0.lock().unwrap();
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
    use tokio::sync::Semaphore;

    #[tokio::test]
    async fn full_source_leaves_capacity_for_others_and_recovers_on_cancellation() {
        let sources = Arc::new(Sources::default());
        let slots = Arc::new(Semaphore::new(32));
        let admit = |ip| sources.admit(ip, slots.clone().try_acquire_owned().unwrap());
        let first = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let second = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
        let mut pending: Vec<_> = (0..8).map(|_| admit(first).unwrap()).collect();
        assert!(admit(first).is_none());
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
        assert!(sources.0.lock().unwrap().is_empty());
    }
}
