use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    pin::Pin,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    sync::{Semaphore, oneshot},
    task::JoinSet,
    time::{Instant, sleep_until, timeout},
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};

use crate::{HANDSHAKE, Identity, admission::Sources, privacy::Grant, tls_config};

#[path = "../../Shared/privacy_wg.rs"]
mod wire;

const IDLE: Duration = Duration::from_secs(180);

type Control = TlsStream<TcpStream>;

struct Pending {
    ip: IpAddr,
    proof: [u8; wire::TOKEN_LEN],
    observed: Option<oneshot::Sender<SocketAddr>>,
    confirmation: Pin<Box<dyn Future<Output = Result<Session>> + Send>>,
}

struct Session {
    control: Control,
    keys: wire::Keys,
    remote: SocketAddr,
    backend: UdpSocket,
    idle: Instant,
}

pub(crate) async fn serve(
    address: SocketAddr,
    identity: Identity,
    backend_port: u16,
    grant: Grant,
    handshakes: Arc<Semaphore>,
    sources: Arc<Sources>,
) -> Result<()> {
    ensure!(
        backend_port != 0 && backend_port != address.port(),
        "invalid WireGuard backend"
    );
    let listener = Listener::bind(address, identity).await?;
    listener.run(backend_port, grant, handshakes, sources).await
}

struct Listener {
    tcp: TcpListener,
    udp: Arc<UdpSocket>,
    tls: TlsAcceptor,
}

impl Listener {
    async fn bind(address: SocketAddr, identity: Identity) -> Result<Self> {
        let tls = TlsAcceptor::from(Arc::new(tls_config(identity)?));
        let tcp = crate::bind_tcp(address).context("cannot bind device control")?;
        let udp = crate::bind_udp(tcp.local_addr()?).context("cannot bind device UDP")?;
        tcp.set_nonblocking(true)?;
        udp.set_nonblocking(true)?;
        let tcp = TcpListener::from_std(tcp)?;
        let udp = Arc::new(UdpSocket::from_std(udp)?);
        Ok(Self { tcp, udp, tls })
    }

    async fn run(
        self,
        backend_port: u16,
        grant: Grant,
        handshakes: Arc<Semaphore>,
        sources: Arc<Sources>,
    ) -> Result<()> {
        let Self { tcp, udp, tls } = self;
        let mut authenticating = JoinSet::new();
        let mut pending: Option<Pending> = None;
        let mut active: Option<Session> = None;
        let mut network = [0; wire::MAX_PACKET + 1];
        let mut local = [0; wire::MAX_PACKET + 1];
        let ended = grant.ended();
        tokio::pin!(ended);
        loop {
            tokio::select! {
                _ = &mut ended => return Ok(()),
                socket = tcp.accept(), if authenticating.len() < 32 => {
                    let (socket, addr) = match socket {
                        Ok(accepted) => accepted,
                        Err(err) if err.kind() == io::ErrorKind::ConnectionAborted => continue,
                        Err(err) => return Err(err.into()),
                    };
                    let Ok(slot) = handshakes.clone().try_acquire_owned() else { continue };
                    let Some(permit) = sources.admit(addr.ip(), slot) else { continue };
                    let (tls, grant, udp) = (tls.clone(), grant.clone(), udp.clone());
                    authenticating.spawn(async move {
                        let _permit = permit;
                        let _ = socket.set_nodelay(true);
                        let handshake = authenticate(socket, addr.ip(), tls, grant, udp, backend_port);
                        timeout(HANDSHAKE, handshake).await
                    });
                }
                result = authenticating.join_next(), if !authenticating.is_empty() => {
                    if let Some(Ok(Ok(Ok(next)))) = result {
                        pending = Some(next);
                    }
                }
                result = async { pending.as_mut().unwrap().confirmation.as_mut().await }, if pending.is_some() => {
                    pending = None;
                    if let Ok(session) = result {
                        active = Some(session);
                    }
                }
                result = udp.recv_from(&mut network) => {
                    let (size, from) = result?;
                    let packet = &mut network[..size];
                    if let Some(next) = pending.as_mut()
                        && from.ip() == next.ip
                        && bool::from(next.proof.ct_eq(packet))
                        && let Some(observed) = next.observed.take()
                    {
                        let _ = observed.send(from);
                    } else if let Some(session) = active.as_mut()
                        && from == session.remote
                        && session.keys.upload.restore(packet)
                        && session.ready(&grant, None).await
                    {
                        let _ = session.backend.try_send(packet);
                    }
                }
                result = async { active.as_mut().unwrap().receive(&mut local).await }, if active.is_some() => {
                    let Ok(size) = result else {
                        active = None;
                        continue;
                    };
                    let session = active.as_mut().unwrap();
                    let packet = &mut local[..size];
                    if session.keys.download.protect(packet)
                        && session.ready(&grant, Some(&udp)).await
                    {
                        let _ = udp.try_send_to(packet, session.remote);
                    }
                }
            }
        }
    }
}

impl Session {
    async fn ready(&mut self, grant: &Grant, outer: Option<&UdpSocket>) -> bool {
        let socket = outer.unwrap_or(&self.backend);
        tokio::select! {
            biased;
            _ = self.control.read_u8() => {
                self.idle = Instant::now();
                return false;
            }
            ready = timeout(Duration::from_millis(10), socket.writable()) => {
                if !matches!(ready, Ok(Ok(()))) { return false; }
            }
        }
        let now = Instant::now();
        if now >= self.idle || !grant.valid() {
            return false;
        }
        self.idle = now + IDLE;
        true
    }

    async fn receive(&mut self, packet: &mut [u8]) -> io::Result<usize> {
        tokio::select! {
            biased;
            _ = self.control.read_u8() => Err(io::ErrorKind::ConnectionAborted.into()),
            _ = sleep_until(self.idle) => Err(io::ErrorKind::TimedOut.into()),
            result = self.backend.recv(packet) => result,
        }
    }
}

async fn authenticate(
    socket: TcpStream,
    ip: IpAddr,
    tls: TlsAcceptor,
    grant: Grant,
    udp: Arc<UdpSocket>,
    backend_port: u16,
) -> Result<Pending> {
    let mut control = tls.accept(socket).await?;
    let tls = control.get_ref().1;
    grant.check(
        tls.peer_certificates()
            .and_then(|certs| certs.first())
            .context("device certificate required")?,
    )?;
    let keys = wire::Keys::derive(tls)?;
    let mut greeting = [0; wire::OPEN.len()];
    control.read_exact(&mut greeting).await?;
    ensure!(
        greeting == wire::OPEN && grant.valid(),
        "invalid control session"
    );
    let proof = keys.registration;
    let (sender, observed) = oneshot::channel();
    let confirmation = Box::pin(async move {
        timeout(HANDSHAKE, async {
            control.write_all(wire::READY).await?;
            control.flush().await?;
            let remote = observed.await?;
            confirm_udp_return_path(&mut control, &udp, remote, &grant).await?;
            let backend = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
            backend.connect((Ipv4Addr::LOCALHOST, backend_port)).await?;
            ensure!(grant.valid(), "device authorization ended");
            control.write_u8(wire::ACCEPTED).await?;
            control.flush().await?;
            Ok(Session {
                control,
                keys,
                remote,
                backend,
                idle: Instant::now() + IDLE,
            })
        })
        .await?
    });
    Ok(Pending {
        ip,
        proof,
        observed: Some(sender),
        confirmation,
    })
}

async fn confirm_udp_return_path(
    control: &mut Control,
    udp: &UdpSocket,
    remote: SocketAddr,
    grant: &Grant,
) -> Result<()> {
    let challenge = rand::random::<[u8; wire::TOKEN_LEN]>();
    let mut reply = [0; wire::TOKEN_LEN];
    let read = control.read_exact(&mut reply);
    tokio::pin!(read);
    for _ in 0..5 {
        ensure!(grant.valid(), "device authorization ended");
        udp.send_to(&challenge, remote).await?;
        if let Ok(result) = timeout(Duration::from_millis(400), read.as_mut()).await {
            result?;
            ensure!(
                bool::from(challenge.ct_eq(&reply)),
                "invalid address confirmation"
            );
            return Ok(());
        }
    }
    anyhow::bail!("address confirmation timed out")
}

#[cfg(test)]
mod tests;
