use std::{
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{
    sync::{Mutex as AsyncMutex, OwnedMutexGuard},
    time::{Instant, sleep_until},
};
use xray_transport::TransportDialer;

#[derive(Default)]
pub(super) struct Pacing {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    network: Weak<TransportDialer>,
    failures: u8,
    retry: Option<(Instant, Arc<AsyncMutex<()>>)>,
}

impl Pacing {
    pub(super) async fn enter(
        &self,
        network: &Weak<TransportDialer>,
        waited: &mut bool,
    ) -> Option<OwnedMutexGuard<()>> {
        let retry = {
            let mut state = self.state.lock().unwrap();
            if !state.network.ptr_eq(network) {
                *state = State {
                    network: network.clone(),
                    ..State::default()
                };
            }
            state.retry.as_ref()?.1.clone()
        };

        let permit = match retry.clone().try_lock_owned() {
            Ok(guard) => guard,
            Err(_) => {
                *waited = true;
                retry.lock_owned().await
            }
        };
        let at = {
            let state = self.state.lock().unwrap();
            if !state.network.ptr_eq(network) {
                return None;
            }
            state.retry.as_ref()?.0
        };
        if at > Instant::now() {
            *waited = true;
            sleep_until(at).await;
        }
        Some(permit)
    }

    pub(super) fn finish(&self, network: &Weak<TransportDialer>, unreachable: bool) {
        let mut state = self.state.lock().unwrap();
        if !state.network.ptr_eq(network) {
            return;
        }
        if unreachable {
            state.failures = (state.failures + 1).min(5);
            if state.failures >= 2 {
                let delay = Duration::from_millis(250 << (state.failures - 2));
                let now = Instant::now();
                let (at, _) = state.retry.get_or_insert_with(|| (now, Arc::default()));
                *at = now + delay;
            }
        } else {
            state.failures = 0;
            state.retry = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::timeout;

    #[tokio::test(start_paused = true)]
    async fn retries_are_serialized_capped_and_reset_on_recovery_or_network_change()
    -> anyhow::Result<()> {
        let first = Arc::new(TransportDialer::system()?);
        let second = Arc::new(TransportDialer::system()?);
        let a = Arc::downgrade(&first);
        let b = Arc::downgrade(&second);
        let pacing = Pacing::default();
        for delay in [0, 0, 250, 500, 1000, 2000, 2000] {
            let start = Instant::now();
            let mut waited = false;
            let _permit = pacing.enter(&a, &mut waited).await;
            assert_eq!(waited, delay > 0);
            assert_eq!(start.elapsed(), Duration::from_millis(delay));
            pacing.finish(&a, true);
        }
        let permit = pacing.enter(&a, &mut false).await;
        assert!(
            timeout(Duration::from_secs(3), pacing.enter(&a, &mut false))
                .await
                .is_err()
        );
        pacing.finish(&a, false);
        drop(permit);
        let mut waited = false;
        for _ in 0..2 {
            let _permit = pacing.enter(&a, &mut waited).await;
            pacing.finish(&a, true);
        }
        let _permit = pacing.enter(&b, &mut waited).await;
        pacing.finish(&a, true);
        pacing.finish(&b, true);
        let _permit = pacing.enter(&b, &mut waited).await;
        assert!(!waited);
        Ok(())
    }
}
