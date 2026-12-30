use std::time::Duration;

use tokio::{
    io::{AsyncRead, AsyncReadExt},
    sync::{Mutex, oneshot},
    time::{Instant, sleep_until},
};
use tokio_util::task::AbortOnDropHandle;

pub(super) struct Slot<S>(Mutex<Option<Idle<S>>>);

struct Idle<S> {
    claim: oneshot::Sender<()>,
    task: AbortOnDropHandle<Option<S>>,
}

impl<S: AsyncRead + Send + Unpin + 'static> Slot<S> {
    pub(super) fn new() -> Self {
        Self(Mutex::new(None))
    }

    pub(super) async fn take(&self) -> Option<S> {
        let idle = self.0.try_lock().ok()?.take()?;
        idle.claim.send(()).ok()?;
        idle.task.await.ok()?
    }

    pub(super) fn offer(&self, mut stream: S) {
        let Ok(mut slot) = self.0.try_lock() else {
            return;
        };
        if slot.as_ref().is_some_and(|idle| !idle.task.is_finished()) {
            return;
        }
        let (claim, request) = oneshot::channel();
        let deadline = Instant::now() + Duration::from_secs(5);
        let task = tokio::spawn(async move {
            // A pending close or unsolicited DNS data takes precedence over checkout.
            tokio::select! {
                biased;
                _ = sleep_until(deadline) => None,
                _ = stream.read_u8() => None,
                claimed = request => claimed.ok().map(|_| stream),
            }
        });
        *slot = Some(Idle {
            claim,
            task: AbortOnDropHandle::new(task),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncWriteExt, duplex};

    #[tokio::test(start_paused = true)]
    async fn only_one_caller_can_checkout_and_excess_connections_close() {
        let slot = Slot::new();
        let (first, mut peer) = duplex(8);
        let (second, mut other) = duplex(8);
        slot.offer(first);
        slot.offer(second);
        assert_eq!(other.read(&mut [0]).await.unwrap(), 0);
        let (a, b) = tokio::join!(slot.take(), slot.take());
        assert_ne!(a.is_some(), b.is_some());
        let mut stream = a.or(b).unwrap();
        stream.write_u8(42).await.unwrap();
        assert_eq!(peer.read_u8().await.unwrap(), 42);
        drop(stream);
        assert!(slot.take().await.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn idle_timer_and_owner_drop_release_stream_without_another_query() {
        let slot = Slot::new();
        let (stream, mut peer) = duplex(8);
        slot.offer(stream);
        tokio::time::advance(Duration::from_secs(4)).await;
        assert!(futures_util::poll!(Box::pin(peer.read_u8())).is_pending());
        let eof = tokio::time::timeout(Duration::from_secs(2), peer.read(&mut [0])).await;
        assert_eq!(eof.unwrap().unwrap(), 0);
        assert!(slot.take().await.is_none());
        let (stream, mut peer) = duplex(8);
        slot.offer(stream);
        drop(slot);
        let eof = tokio::time::timeout(Duration::from_secs(1), peer.read(&mut [0])).await;
        assert_eq!(eof.unwrap().unwrap(), 0);
    }

    #[tokio::test]
    async fn data_or_eof_already_waiting_prevents_checkout() {
        let slot = Slot::new();
        let (stream, mut peer) = duplex(8);
        peer.write_u8(1).await.unwrap();
        slot.offer(stream);
        assert!(slot.take().await.is_none());
        let (stream, peer) = duplex(8);
        drop(peer);
        slot.offer(stream);
        assert!(slot.take().await.is_none());
    }

    #[tokio::test]
    async fn cancelled_checkout_does_not_recycle_the_stream() {
        let slot = Slot::new();
        let (stream, mut peer) = duplex(8);
        slot.offer(stream);
        assert!(futures_util::poll!(Box::pin(slot.take())).is_pending());
        assert!(slot.take().await.is_none());
        assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
    }
}
