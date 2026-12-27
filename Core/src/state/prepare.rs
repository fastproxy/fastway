use super::{Entry, dial};
use crate::{
    egress::Egress,
    outbound::{BoxStream, Destination, MuxConnector},
};
use futures_util::FutureExt;
use std::{
    sync::{Arc, Mutex, OnceLock, Weak},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    sync::oneshot,
    time::{Instant, sleep_until, timeout_at},
};
use tokio_util::task::AbortOnDropHandle;

const HOSTS: [&str; 3] = ["chatgpt.com", "api.openai.com", "openai.com"];

#[derive(Default)]
pub(super) struct Slots([OnceLock<Arc<Slot>>; HOSTS.len()]);

struct Slot {
    node: Arc<Entry>,
    destination: Destination,
    egress: Arc<Egress>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    mux: Option<Weak<MuxConnector>>,
    task: Option<AbortOnDropHandle<()>>,
    ready: Option<(BoxStream, Instant)>,
    last_reply: Option<Instant>,
    sparse_gap: Option<Duration>,
    private_expiries: u8,
    wake: Option<oneshot::Sender<()>>,
    sparse_checkout: Option<Instant>,
}

impl State {
    fn refill_delay(&mut self, now: Instant, idle: Duration) -> Duration {
        let Some(last) = self.last_reply.replace(now) else {
            return Duration::ZERO;
        };
        let gap = now - last;
        if gap <= idle || gap > idle * 3 {
            self.sparse_gap = None;
            return Duration::ZERO;
        }
        match self.sparse_gap.replace(gap) {
            Some(prev) if prev.abs_diff(gap) <= idle / 2 => {
                let combined_gap = prev + gap;
                (combined_gap - idle) / 2
            }
            _ => Duration::ZERO,
        }
    }

    fn plan_refill(&mut self, now: Instant, idle: Duration) -> Option<Duration> {
        let burst = self.last_reply.is_some_and(|last| now - last <= idle);
        let delay = self.refill_delay(now, idle);
        match self.private_expiries {
            0 | 1 => Some(delay),
            2 if !delay.is_zero() => Some(delay),
            _ if burst => Some(Duration::ZERO),
            _ => None,
        }
    }

    fn cancel_refill(&mut self) {
        self.task = None;
        self.wake = None;
        self.ready = None;
    }

    fn owns_refill(&self) -> bool {
        self.task
            .as_ref()
            .is_some_and(|task| task.abort_handle().id() == tokio::task::id())
    }

    fn wake_or_keep_pending_refill(&mut self, sparse_only: bool) -> bool {
        (!sparse_only && self.wake.take().is_some_and(|wake| wake.send(()).is_ok()))
            || self.task.as_ref().is_some_and(|task| !task.is_finished())
    }
}

pub(crate) struct Refill {
    slot: Weak<Slot>,
    sparse_checkout: Option<Instant>,
}

impl Slots {
    pub fn checkout(
        &self,
        destination: &Destination,
        node: &Arc<Entry>,
        egress: &Arc<Egress>,
        mux: Option<&Arc<MuxConnector>>,
    ) -> Option<(Refill, Option<BoxStream>)> {
        if destination.port != 443 || destination.ip.is_some() {
            return None;
        }
        let i = HOSTS.iter().position(|host| *host == destination.host)?;
        let slot = self.0[i].get_or_init(|| {
            Arc::new(Slot {
                node: node.clone(),
                destination: destination.clone(),
                egress: egress.clone(),
                state: Mutex::default(),
            })
        });
        if !Arc::ptr_eq(node, &slot.node) || !Arc::ptr_eq(egress, &slot.egress) {
            return None;
        }
        let sparse_checkout = mux.map(|_| Instant::now());
        let refill = Refill {
            slot: Arc::downgrade(slot),
            sparse_checkout,
        };
        Some((refill, slot.take(sparse_checkout, mux)))
    }
}

impl Slot {
    fn idle(&self) -> Duration {
        Duration::from_secs(match self.node.kind.as_str() {
            "vmess" | "vless" => 10,
            "ssr" => 8,
            _ => 6,
        })
    }

    fn record_expiry(&self, state: &mut State) {
        if self.node.kind == "fastway-mtls" {
            state.private_expiries = state.private_expiries.saturating_add(1);
        }
    }

    fn take(
        &self,
        sparse_checkout: Option<Instant>,
        mux: Option<&Arc<MuxConnector>>,
    ) -> Option<BoxStream> {
        let mut state = self.state.lock().unwrap();
        let (mut stream, deadline) = {
            if state.mux.as_ref().map(Weak::as_ptr) != mux.map(Arc::as_ptr)
                || mux.is_some_and(|pool| !pool.healthy())
            {
                *state = State {
                    mux: mux.map(Arc::downgrade),
                    ..State::default()
                };
            }
            if let Some(now) = sparse_checkout
                && (state.sparse_checkout.is_some()
                    || state
                        .last_reply
                        .is_some_and(|last| now - last <= self.idle()))
            {
                state.last_reply = None;
                state.sparse_gap = None;
            }
            state.sparse_checkout = sparse_checkout;
            let ready = state.ready.take();
            if sparse_checkout.is_some() || ready.is_some() {
                state.cancel_refill();
            }
            ready?
        };
        if Instant::now() >= deadline {
            self.record_expiry(&mut state);
            return None;
        }
        // Before client TLS, even a single unsolicited byte, EOF or error
        // makes the stream unusable. Never wait on a speculative socket.
        if stream.read(&mut [0]).now_or_never().is_some() {
            return None;
        }
        state.private_expiries = 0;
        Some(stream)
    }
}

impl Refill {
    async fn dial(&self) -> Option<BoxStream> {
        let (node, destination, egress, mux) = {
            let slot = self.slot.upgrade()?;
            let state = slot.state.lock().unwrap();
            if !state.owns_refill() {
                return None;
            }
            (
                slot.node.clone(),
                slot.destination.clone(),
                slot.egress.clone(),
                state.mux.clone(),
            )
        };
        match mux {
            Some(pool) => pool.upgrade()?.prepare_idle(&destination, &egress).await,
            None => dial::dial_node(&node, &destination, &egress).await,
        }
    }

    pub(crate) fn start(self) {
        let Some(slot) = self.slot.upgrade() else {
            return;
        };
        let mut state = slot.state.lock().unwrap();
        if state.sparse_checkout != self.sparse_checkout
            || state.mux.is_some() != self.sparse_checkout.is_some()
        {
            return;
        }
        state.sparse_checkout = None;
        let sparse_only = self.sparse_checkout.is_some();
        let idle = slot.idle();
        let now = Instant::now();
        let Some(delay) = state.plan_refill(now, idle) else {
            return;
        };
        if sparse_only && delay.is_zero() {
            state.cancel_refill();
            return;
        }
        if state.wake_or_keep_pending_refill(sparse_only) {
            return;
        }
        let wait = (!delay.is_zero()).then(|| {
            let (wake, wait) = oneshot::channel();
            state.wake = Some(wake);
            wait
        });
        state.task = Some(AbortOnDropHandle::new(tokio::spawn(async move {
            if let Some(wait) = wait {
                let due = now + delay;
                if matches!(timeout_at(due, wait).await, Ok(Err(_)))
                    || Instant::now() > due + idle / 2
                {
                    return;
                }
            }
            let Some(stream) = self.dial().await else {
                return;
            };
            let deadline = Instant::now() + idle;
            if let Some(slot) = self.slot.upgrade() {
                let mut state = slot.state.lock().unwrap();
                // A cancelled task may already have finished the dial.
                if !state.owns_refill() {
                    return;
                }
                state.ready = Some((stream, deadline));
            } else {
                return;
            }
            sleep_until(deadline).await;
            if let Some(slot) = self.slot.upgrade() {
                let mut state = slot.state.lock().unwrap();
                if state.owns_refill() && state.ready.take().is_some() {
                    slot.record_expiry(&mut state);
                }
            }
        })));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex};

    #[test]
    fn only_repeated_similar_sparse_gaps_defer_a_refill() {
        let delays = |gaps: &[u64]| {
            let mut now = Instant::now();
            let mut state = State::default();
            let idle = Duration::from_secs(8);
            assert_eq!(state.refill_delay(now, idle), Duration::ZERO);
            gaps.iter()
                .map(|&gap| {
                    now += Duration::from_secs(gap);
                    state.refill_delay(now, idle).as_secs()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(delays(&[2, 2, 2, 8, 8]), [0; 5]);
        assert_eq!(delays(&[16, 16, 18, 2, 16]), [0, 12, 13, 0, 0]);
        assert_eq!(delays(&[11, 20, 12, 22]), [0; 4]);
        assert_eq!(delays(&[24, 24, 25, 24, 24]), [0, 20, 0, 0, 20]);
    }

    fn slot(port: u16) -> anyhow::Result<Arc<Slot>> {
        let node = serde_json::from_value(serde_json::json!({
            "name": "test", "type": "http", "server": "127.0.0.1", "port": port
        }))?;
        Ok(Arc::new(Slot {
            node: Entry::new(&node, None),
            destination: Destination::new("chatgpt.com", 443)?,
            egress: Arc::new(crate::egress::configure(None)?),
            state: Mutex::default(),
        }))
    }

    fn http_slot_with_private_scheduling(port: u16) -> anyhow::Result<Arc<Slot>> {
        let mut private = slot(port)?;
        let node = &mut Arc::get_mut(&mut private).unwrap().node;
        Arc::get_mut(node).unwrap().kind = "fastway-mtls".into();
        Ok(private)
    }

    #[tokio::test(start_paused = true)]
    async fn private_spares_allow_one_predictable_retry_before_waiting_for_a_burst()
    -> anyhow::Result<()> {
        for (slot, expected) in [
            (http_slot_with_private_scheduling(1)?, None),
            (slot(1)?, Some(Duration::from_millis(10_500))),
        ] {
            let reply = || {
                slot.state
                    .lock()
                    .unwrap()
                    .plan_refill(Instant::now(), slot.idle())
            };
            let mut delay = reply();
            for _ in 0..2 {
                assert_eq!(delay, Some(Duration::ZERO));
                let (stream, _peer) = duplex(1);
                slot.state.lock().unwrap().ready =
                    Some((Box::new(stream), Instant::now() + slot.idle()));
                tokio::time::advance(Duration::from_secs(12)).await;
                assert!(slot.take(None, None).is_none());
                delay = reply();
            }
            assert_eq!(delay, Some(Duration::from_secs(9)));
            tokio::time::advance(delay.unwrap()).await;
            let (stream, _peer) = duplex(1);
            slot.state.lock().unwrap().ready =
                Some((Box::new(stream), Instant::now() + slot.idle()));
            tokio::time::advance(Duration::from_secs(6)).await;
            assert!(slot.take(None, None).is_none());
            assert_eq!(reply(), expected);
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn private_spares_pause_after_expiry_and_recover_on_demand() -> anyhow::Result<()> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let private = http_slot_with_private_scheduling(listener.local_addr()?.port())?;
        let reply = || {
            Refill {
                slot: Arc::downgrade(&private),
                sparse_checkout: None,
            }
            .start()
        };
        let accept = || async {
            tokio::time::resume();
            let peer = tokio::time::timeout(Duration::from_secs(2), async {
                let mut peer = BufReader::new(listener.accept().await?.0);
                loop {
                    let mut line = String::new();
                    assert_ne!(peer.read_line(&mut line).await?, 0);
                    if line == "\r\n" {
                        break;
                    }
                }
                peer.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await?;
                while private.state.lock().unwrap().ready.is_none() {
                    tokio::task::yield_now().await;
                }
                Ok::<_, anyhow::Error>(peer)
            })
            .await??;
            tokio::time::pause();
            Ok::<_, anyhow::Error>(peer)
        };
        let gap = Duration::from_secs(30);
        for _ in 0..2 {
            reply();
            let mut spare = accept().await?;
            tokio::time::advance(gap).await;
            tokio::time::resume();
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(2), spare.read(&mut [0])).await??,
                0
            );
            tokio::time::pause();
        }
        for _ in 0..2 {
            reply();
            assert!(tokio::time::timeout(gap, listener.accept()).await.is_err());
        }
        reply();
        tokio::time::advance(Duration::from_secs(1)).await;
        reply();
        let mut peer = accept().await?;
        let mut hit = private.take(None, None).unwrap();
        hit.write_all(b"x").await?;
        assert!(private.take(None, None).is_none());
        tokio::time::advance(gap).await;
        reply();
        let _next = accept().await?;
        tokio::time::resume();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), peer.read_u8()).await??,
            b'x'
        );
        Ok(())
    }

    #[tokio::test]
    async fn deferred_dial_is_cancelled_with_plan_or_woken_by_burst() -> anyhow::Result<()> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        for burst in [false, true] {
            let slot = slot(listener.local_addr()?.port())?;
            let refill = || Refill {
                slot: Arc::downgrade(&slot),
                sparse_checkout: None,
            };
            let gap = Duration::from_secs(12);
            let now = Instant::now();
            for at in [now - gap * 2, now - gap] {
                slot.state.lock().unwrap().refill_delay(at, gap / 2);
            }
            refill().start();
            let task = {
                let state = slot.state.lock().unwrap();
                assert!(state.wake.is_some());
                state.task.as_ref().unwrap().abort_handle()
            };
            tokio::task::yield_now().await;
            assert!(!task.is_finished());
            if burst {
                refill().start();
                let _peer =
                    tokio::time::timeout(Duration::from_secs(1), listener.accept()).await??;
                let state = slot.state.lock().unwrap();
                assert_eq!(state.task.as_ref().unwrap().abort_handle().id(), task.id());
            }
            drop(slot);
            tokio::time::timeout(Duration::from_secs(1), async {
                while !task.is_finished() {
                    tokio::task::yield_now().await;
                }
            })
            .await?;
        }
        Ok(())
    }

    fn mux_node(port: u16) -> crate::config::Node {
        serde_json::from_value(serde_json::json!({
            "name": "api", "type": "vless", "server": "127.0.0.1",
            "port": port, "uuid": "00aabbcc-ddee-4477-8800-112233445566"
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn prepared_child_cannot_cross_pool_changes_or_retirement() -> anyhow::Result<()> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let config = mux_node(listener.local_addr()?.port());
        let make_pool = || MuxConnector::new(&config, Duration::from_millis(500)).unwrap();
        let pool = make_pool();
        let slot = slot(1)?;
        let api = Destination::new("api.openai.com", 443)?;
        for current in [None, Some(make_pool()), Some(pool.clone())] {
            let child = pool.prepare_idle(&api, &slot.egress).await.unwrap();
            {
                let mut state = slot.state.lock().unwrap();
                state.mux = Some(Arc::downgrade(&pool));
                state.ready = Some((child, Instant::now() + slot.idle()));
            }
            if current.as_ref().is_some_and(|p| Arc::ptr_eq(p, &pool)) {
                let mut active = pool
                    .connect(&api, &slot.egress.dialer, slot.egress.resolver.as_ref())
                    .await?;
                let (peer, _) = listener.accept().await?;
                active.write_all(b"request").await?;
                drop(peer);
                let _ = tokio::time::timeout(Duration::from_secs(1), active.read_u8()).await?;
                assert!(!pool.healthy());
            }
            assert!(
                slot.take(current.as_ref().map(|_| Instant::now()), current.as_ref())
                    .is_none()
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn sparse_mux_replies_prime_one_child_and_a_burst_cancels_the_next() -> anyhow::Result<()>
    {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let config = mux_node(listener.local_addr()?.port());
        let pool = MuxConnector::new(&config, Duration::from_millis(500)).unwrap();
        let node = Entry::new(&config, None);
        let api = Destination::new("api.openai.com", 443)?;
        let egress = Arc::new(crate::egress::configure(None)?);
        let slots = Slots::default();
        let checkout = || slots.checkout(&api, &node, &egress, Some(&pool)).unwrap();
        let (first, ready) = checkout();
        assert!(ready.is_none());
        let slot = first.slot.upgrade().unwrap();
        let after_gap = || {
            slot.state.lock().unwrap().last_reply = Some(Instant::now() - Duration::from_secs(15));
            checkout()
        };
        first.start();
        assert!(slot.state.lock().unwrap().task.is_none());
        after_gap().0.start();
        assert!(slot.state.lock().unwrap().task.is_none());
        after_gap().0.start();
        let wake = slot.state.lock().unwrap().wake.take().unwrap();
        wake.send(()).unwrap();
        let mut peer = tokio::time::timeout(Duration::from_secs(1), listener.accept())
            .await??
            .0;
        drop(listener);
        tokio::time::timeout(Duration::from_secs(1), async {
            while slot.state.lock().unwrap().ready.is_none() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        let (hit, ready) = after_gap();
        let mut prepared = ready.unwrap();
        assert!(pool.prepare_idle(&api, &egress).await.is_none());
        let mut fresh = pool
            .connect(&api, &egress.dialer, egress.resolver.as_ref())
            .await?;
        prepared.write_all(b"one").await?;
        fresh.write_all(b"two").await?;
        peer.write_all(&[
            0, 0, 0, 4, 0, 1, 2, 1, 0, 1, b'a', 0, 4, 0, 2, 2, 1, 0, 1, b'b',
        ])
        .await?;
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), prepared.read_u8()).await??,
            b'a'
        );
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), fresh.read_u8()).await??,
            b'b'
        );
        drop((prepared, fresh));
        hit.start();
        assert!(slot.state.lock().unwrap().wake.is_some());
        let (burst, ready) = checkout();
        assert!(ready.is_none());
        assert!(slot.state.lock().unwrap().task.is_none());
        burst.start();
        after_gap().0.start();
        assert!(slot.state.lock().unwrap().task.is_none());

        let (first, _) = after_gap();
        let (sibling, _) = checkout();
        drop(sibling);
        first.start();
        assert!(slot.state.lock().unwrap().task.is_none());
        assert!(slot.state.lock().unwrap().sparse_gap.is_none());
        checkout().0.start();
        after_gap().0.start();
        assert!(slot.state.lock().unwrap().task.is_none());
        after_gap().0.start();
        assert!(slot.state.lock().unwrap().wake.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn checkout_rejects_expired_closed_or_talking_streams() -> anyhow::Result<()> {
        let slot = slot(1)?;
        let fill = |deadline| {
            let (stream, peer) = duplex(8);
            slot.state.lock().unwrap().ready = Some((Box::new(stream), deadline));
            peer
        };
        let _late = fill(Instant::now());
        assert!(slot.take(None, None).is_none());
        drop(fill(Instant::now() + Duration::from_secs(6)));
        assert!(slot.take(None, None).is_none());
        let mut noisy = fill(Instant::now() + Duration::from_secs(6));
        noisy.write_all(b"X").await?;
        assert!(slot.take(None, None).is_none());
        let _idle = fill(Instant::now() + Duration::from_secs(6));
        assert!(slot.take(None, None).is_some());
        assert!(slot.take(None, None).is_none());
        Ok(())
    }
}
