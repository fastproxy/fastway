use std::{
    io::{self, ErrorKind},
    pin::Pin,
    sync::{Arc, Weak},
    task::{Context, Poll, ready},
    time::Duration,
};

use bytes::Bytes;
use futures_util::FutureExt;
use h2::{RecvStream, SendStream, client};
use http::{Request, StatusCode, Version};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::{Mutex, Notify, OwnedSemaphorePermit, Semaphore},
    time::{Instant, Sleep, sleep, timeout, timeout_at},
};
use tokio_util::task::AbortOnDropHandle;
use xray_transport::{DnsResolver, TransportDialer};

use super::{BoxStream, Client, Destination, Failure, Kind, http1};
use crate::private_transport::{H2_CONNECTION_WINDOW, H2_STREAM_WINDOW};

const STREAMS: usize = 96;
const PARENTS: usize = 2;
const PARENT_IDLE: Duration = Duration::from_secs(60);
const STREAM_IDLE: Duration = Duration::from_secs(300);
const CONNECT: Duration = Duration::from_millis(5900);

#[derive(Default)]
pub(super) struct Pool {
    cache: std::sync::Mutex<Cache>,
    setup: Mutex<()>,
}

#[derive(Default)]
struct Cache {
    network: Weak<TransportDialer>,
    parents: arrayvec::ArrayVec<Arc<Session>, PARENTS>,
    failed: Option<(Instant, Failure)>,
    legacy_until: Option<Instant>,
}

enum Plan {
    Use(Lease),
    Wait,
    Start,
    Legacy,
}

impl Cache {
    fn most_available(&self) -> Option<&Arc<Session>> {
        self.parents.iter().max_by_key(|s| s.available_streams())
    }

    fn auth_failed(
        &mut self,
        network: &Weak<TransportDialer>,
        reason: Failure,
    ) -> Result<Lease, Failure> {
        if !self.network.ptr_eq(network) {
            return Err(reason);
        }
        if let Some(parent) = self.most_available() {
            return if reason.unreachable() {
                parent.lease()
            } else {
                Err(reason)
            };
        }
        self.failed = Some((Instant::now(), reason));
        Err(reason)
    }

    fn plan(
        &mut self,
        network: &Weak<TransportDialer>,
        started: Instant,
        can_start: bool,
    ) -> Result<Plan, Failure> {
        if !self.network.ptr_eq(network) {
            *self = Self {
                network: network.clone(),
                ..Self::default()
            };
        }
        self.parents.retain(|session| session.accepting());
        if let Some(parent) = self.most_available() {
            let lease = parent.lease();
            if lease.is_ok() || self.parents.is_full() {
                return lease.map(Plan::Use);
            }
        } else {
            if let Some((at, reason)) = self.failed
                && started <= at
            {
                return Err(reason);
            }
            if self.legacy_until.is_some_and(|t| t > Instant::now()) {
                return Ok(Plan::Legacy);
            }
        }
        Ok(if can_start { Plan::Start } else { Plan::Wait })
    }

    fn remember(
        &mut self,
        network: &Weak<TransportDialer>,
        session: Arc<Session>,
    ) -> Result<Lease, Failure> {
        if self.network.ptr_eq(network) {
            self.legacy_until = None;
            if self.parents.is_full() {
                return self.most_available().ok_or(Failure::Unavailable)?.lease();
            }
            self.parents.push(session.clone());
        }
        session.lease()
    }
}

impl Pool {
    pub(super) async fn open(
        &self,
        client: &Client,
        target: &Destination,
        dialer: &Arc<TransportDialer>,
        resolver: &dyn DnsResolver,
        auth_budget: Option<Duration>,
        waited: &mut bool,
    ) -> Result<BoxStream, Failure> {
        let started = Instant::now();
        let deadline = started + CONNECT;
        let network = Arc::downgrade(dialer);
        let mut setup = self.setup.try_lock().ok();
        let lease = loop {
            let plan = self
                .cache
                .lock()
                .unwrap()
                .plan(&network, started, setup.is_some())?;
            match plan {
                Plan::Use(lease) => break lease,
                Plan::Wait => {
                    setup = Some(
                        timeout_at(deadline, self.setup.lock())
                            .await
                            .map_err(|_| Failure::Unavailable)?,
                    );
                    continue;
                }
                Plan::Legacy => drop(setup.take()),
                Plan::Start => {}
            }
            let tls = match client
                .authenticate(dialer, resolver, auth_budget, deadline, waited)
                .await
            {
                Ok(socket) => socket,
                Err(reason) => break self.cache.lock().unwrap().auth_failed(&network, reason)?,
            };
            match tls.get_ref().1.alpn_protocol() {
                Some(b"h2") => (),
                Some(b"http/1.1") | None => {
                    {
                        let mut cache = self.cache.lock().unwrap();
                        if cache.network.ptr_eq(&network) && cache.parents.is_empty() {
                            cache.legacy_until = Some(Instant::now() + PARENT_IDLE);
                        }
                    }
                    drop(setup);
                    return http1(tls, target, deadline).await;
                }
                Some(_) => return Err(Failure::Tls(Kind::Rejected)),
            }
            let session = timeout_at(deadline, Session::start(tls))
                .await
                .map_err(|_| Failure::Connect)?
                .map_err(|_| Failure::Connect)?;
            break self.cache.lock().unwrap().remember(&network, session)?;
        };
        drop(setup);
        lease.open(target, deadline).await
    }
}

struct Session {
    sender: client::SendRequest<Bytes>,
    driver: AbortOnDropHandle<()>,
    slots: Arc<Semaphore>,
    released: Arc<Notify>,
}

impl Session {
    fn accepting(&self) -> bool {
        // GOAWAY stops new streams even while the driver drains existing ones.
        !self.driver.is_finished()
            && !self.slots.is_closed()
            && !matches!(self.sender.clone().ready().now_or_never(), Some(Err(_)))
    }

    async fn start(
        socket: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    ) -> Result<Arc<Self>, h2::Error> {
        let (sender, connection) = client::Builder::new()
            .enable_push(false)
            .initial_max_send_streams(STREAMS)
            .max_header_list_size(8192)
            .initial_window_size(H2_STREAM_WINDOW)
            .initial_connection_window_size(H2_CONNECTION_WINDOW)
            .max_send_buffer_size(64 * 1024)
            .handshake(socket)
            .await?;
        let slots = Arc::new(Semaphore::new(STREAMS));
        let released = Arc::new(Notify::new());
        let driver = {
            let slots = slots.clone();
            let released = released.clone();
            tokio::spawn(async move {
                let idle = async {
                    loop {
                        if timeout(PARENT_IDLE, released.notified()).await.is_err()
                            && let Ok(_all) = slots.try_acquire_many(STREAMS as u32)
                        {
                            slots.close();
                            return;
                        }
                    }
                };
                tokio::select! {
                    _ = connection => slots.close(),
                    _ = idle => {}
                }
            })
        };
        Ok(Arc::new(Self {
            sender,
            driver: AbortOnDropHandle::new(driver),
            slots,
            released,
        }))
    }

    fn available_streams(&self) -> usize {
        let leased = STREAMS - self.slots.available_permits();
        STREAMS
            .min(self.sender.current_max_send_streams())
            .saturating_sub(leased)
    }

    fn lease(self: &Arc<Self>) -> Result<Lease, Failure> {
        if self.available_streams() == 0 {
            return Err(Failure::Unavailable);
        }
        Ok(Lease {
            _permit: self
                .slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| Failure::Unavailable)?,
            session: self.clone(),
        })
    }
}

struct Lease {
    _permit: OwnedSemaphorePermit,
    session: Arc<Session>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.session.released.notify_one();
    }
}

impl Lease {
    async fn open(self, target: &Destination, deadline: Instant) -> Result<BoxStream, Failure> {
        let session = self.session.clone();
        match timeout_at(deadline, self.connect(target)).await {
            Ok(Ok(stream)) => Ok(Box::new(stream)),
            Ok(Err(_)) => Err(Failure::Connect),
            Err(_) => {
                // CONNECT may have arrived. Retire for future dials, never replay this one.
                session.slots.close();
                Err(Failure::Connect)
            }
        }
    }

    async fn connect(self, target: &Destination) -> anyhow::Result<Tunnel> {
        let request = Request::connect(format!("{}:{}", target.host, target.port))
            .version(Version::HTTP_2)
            .body(())?;
        let mut sender = self
            .session
            .sender
            .clone()
            .ready()
            .await
            .inspect_err(|_| self.session.slots.close())?;
        let (response, send) = sender
            .send_request(request, false)
            .inspect_err(|_| self.session.slots.close())?;
        let response = response.await?;
        anyhow::ensure!(response.status() == StatusCode::OK, "CONNECT rejected");
        Ok(Tunnel {
            reused: send.stream_id().as_u32() > 1,
            recv: response.into_body(),
            chunk: Bytes::new(),
            send: Some(send),
            idle: Box::pin(sleep(STREAM_IDLE)),
            _lease: self,
        })
    }
}

pub(in crate::outbound) struct Tunnel {
    pub(in crate::outbound) reused: bool,
    recv: RecvStream,
    chunk: Bytes,
    send: Option<SendStream<Bytes>>,
    idle: Pin<Box<Sleep>>,
    _lease: Lease,
}

impl Tunnel {
    fn check_idle(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        if self.idle.as_mut().poll(cx).is_ready() {
            Err(ErrorKind::TimedOut.into())
        } else {
            Ok(())
        }
    }
}

impl AsyncRead for Tunnel {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        self.check_idle(cx)?;
        while self.chunk.is_empty() {
            match ready!(self.recv.poll_data(cx)) {
                Some(data) => self.chunk = data.map_err(io::Error::other)?,
                None => return Poll::Ready(Ok(())),
            }
        }
        let n = self.chunk.len().min(buf.remaining());
        buf.put_slice(&self.chunk.split_to(n));
        self.recv
            .flow_control()
            .release_capacity(n)
            .map_err(io::Error::other)?;
        self.idle.as_mut().reset(Instant::now() + STREAM_IDLE);
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Tunnel {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        if data.is_empty() {
            return Poll::Ready(Ok(0));
        }
        self.check_idle(cx)?;
        let send = self.send.as_mut().ok_or(ErrorKind::BrokenPipe)?;
        let want = data.len().min(16 * 1024);
        send.reserve_capacity(want);
        while send.capacity() == 0 {
            ready!(send.poll_capacity(cx))
                .ok_or(ErrorKind::BrokenPipe)?
                .map_err(io::Error::other)?;
        }
        let n = want.min(send.capacity());
        send.send_data(Bytes::copy_from_slice(&data[..n]), false)
            .map_err(io::Error::other)?;
        self.idle.as_mut().reset(Instant::now() + STREAM_IDLE);
        Poll::Ready(Ok(n))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        // The connection driver flushes each batch independently.
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(mut send) = self.send.take() {
            send.send_data(Bytes::new(), true)
                .map_err(io::Error::other)?;
        }
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::Response;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

    #[tokio::test(start_paused = true)]
    async fn network_change_and_idle_retirement_leave_live_leases_alone() -> anyhow::Result<()> {
        let first = Arc::new(TransportDialer::system()?);
        let second = Arc::new(TransportDialer::system()?);
        let network = Arc::downgrade(&first);
        let mut cache = Cache::default();
        let now = Instant::now();
        assert!(matches!(cache.plan(&network, now, false)?, Plan::Wait));
        assert!(matches!(cache.plan(&network, now, true)?, Plan::Start));
        let (socket, _peer) = duplex(16384);
        let parent = Session::start(socket).await?;
        let mut held = vec![cache.remember(&network, parent.clone())?];
        for _ in 1..STREAMS {
            let Plan::Use(lease) = cache.plan(&network, now, true)? else {
                panic!()
            };
            held.push(lease);
        }
        assert!(matches!(cache.plan(&network, now, true)?, Plan::Start));
        assert!(matches!(cache.plan(&network, now, false)?, Plan::Wait));
        assert!(matches!(
            cache.auth_failed(&network, Failure::Tcp(Kind::Unreachable)),
            Err(Failure::Unavailable)
        ));
        held.pop();
        assert!(
            cache
                .auth_failed(&network, Failure::Tcp(Kind::Unreachable))
                .is_ok()
        );
        assert!(matches!(cache.plan(&network, now, false)?, Plan::Use(_)));
        assert!(matches!(
            cache.plan(&Arc::downgrade(&second), now, true)?,
            Plan::Start
        ));
        assert!(cache.parents.is_empty());
        sleep(PARENT_IDLE * 2).await;
        assert!(!parent.driver.is_finished());
        drop(held);
        sleep(PARENT_IDLE * 2).await;
        assert!(parent.driver.is_finished());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_connect_retires_the_parent_without_request_replay() -> anyhow::Result<()> {
        let (socket, _peer) = duplex(16384);
        let parent = Session::start(socket).await?;
        let target = Destination::new("silent.example", 443)?;
        let result = parent
            .lease()?
            .open(&target, Instant::now() + CONNECT)
            .await;
        assert!(matches!(result, Err(Failure::Connect)));
        assert!(parent.slots.is_closed());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn only_waiters_on_the_failed_network_share_its_failure() -> anyhow::Result<()> {
        let first = Arc::new(TransportDialer::system()?);
        let second = Arc::new(TransportDialer::system()?);
        let network = Arc::downgrade(&first);
        let now = Instant::now();
        let mut cache = Cache {
            network: network.clone(),
            failed: Some((now, Failure::Tcp(Kind::Unreachable))),
            ..Cache::default()
        };
        assert!(matches!(
            cache.plan(&network, now, true),
            Err(Failure::Tcp(Kind::Unreachable))
        ));
        sleep(Duration::from_millis(1)).await;
        assert!(matches!(
            cache.plan(&network, Instant::now(), true)?,
            Plan::Start
        ));
        assert!(matches!(
            cache.plan(&Arc::downgrade(&second), now, true)?,
            Plan::Start
        ));
        Ok(())
    }

    #[tokio::test]
    async fn leases_bound_opening_and_active_streams() -> anyhow::Result<()> {
        let (socket, _peer) = duplex(16384);
        let session = Session::start(socket).await?;
        let mut leases = Vec::new();
        for _ in 0..STREAMS {
            leases.push(session.lease()?);
        }
        assert!(matches!(session.lease(), Err(Failure::Unavailable)));
        leases.pop();
        let _last = session.lease()?;
        assert!(session.lease().is_err());
        Ok(())
    }

    #[tokio::test]
    async fn denied_and_cancelled_streams_do_not_interrupt_another_tunnel() -> anyhow::Result<()> {
        timeout(Duration::from_secs(5), async {
            let (socket, peer) = duplex(16384);
            let server = tokio::spawn(async move {
                let mut conn = h2::server::Builder::new()
                    .initial_window_size(8192)
                    .handshake::<_, Bytes>(peer)
                    .await?;
                let (request, mut respond) = conn.accept().await.unwrap()?;
                assert_eq!(request.method(), http::Method::CONNECT);
                assert_eq!(request.uri().authority().unwrap(), "one.example:443");
                let mut send = respond.send_response(Response::new(()), false)?;
                let mut recv = request.into_body();
                let (denied, mut reject) = conn.accept().await.unwrap()?;
                assert_eq!(denied.uri().authority().unwrap(), "two.example:80");
                reject.send_response(Response::builder().status(403).body(())?, true)?;
                let (_cancelled, mut pending) = conn.accept().await.unwrap()?;
                let mut child = pending.send_response(Response::new(()), false)?;
                let transfer = tokio::spawn(async move {
                    std::future::poll_fn(|cx| child.poll_reset(cx)).await?;
                    let mut total = 0;
                    while let Some(data) = recv.data().await {
                        let data = data?;
                        assert!(data.iter().all(|&v| v == 42));
                        total += data.len();
                        recv.flow_control().release_capacity(data.len())?;
                    }
                    assert_eq!(total, 256 * 1024);
                    send.send_data(Bytes::from_static(b"reply after end"), true)?;
                    Ok::<_, anyhow::Error>(())
                });
                if let Some(next) = conn.accept().await {
                    panic!("unexpected extra CONNECT: {:?}", next.err());
                }
                transfer.await?
            });

            let session = Session::start(socket).await?;
            let one = Destination::new("one.example", 443)?;
            let two = Destination::new("two.example", 80)?;
            let mut stream = session.lease()?.connect(&one).await?;
            assert!(session.lease()?.connect(&two).await.is_err());
            let cancelled = session.lease()?.connect(&two).await?;
            drop(cancelled);
            assert_eq!(session.slots.available_permits(), STREAMS - 1);
            drop(session);
            stream.write_all(&vec![42; 256 * 1024]).await?;
            stream.shutdown().await?;
            let mut reply = Vec::new();
            stream.read_to_end(&mut reply).await?;
            assert_eq!(reply, b"reply after end");
            drop(stream);
            server.await??;
            Ok(())
        })
        .await?
    }
}
