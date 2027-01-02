use std::{
    io::{self, ErrorKind},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    ops::RangeInclusive,
    sync::{Mutex, OnceLock},
    time::Duration,
};

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, duplex, split},
    net::UdpSocket,
    sync::{Notify, Semaphore, SemaphorePermit},
    time::{Instant, sleep_until, timeout},
};

use super::{DIAL, HEADER};
use crate::{private_udp as wire, target::Target};

const IDLE: Duration = Duration::from_secs(60);
const MIN_PACKET_CHARGE: u64 = 1024;
const RATE: u64 = 64 * 1024 * 1024;
const BURST: u64 = RATE / 8;
static SERVICE: OnceLock<Service> = OnceLock::new();

pub(crate) struct Ports(Vec<RangeInclusive<u16>>);

impl Ports {
    pub fn parse(list: &str) -> Option<Self> {
        fn port(value: &str) -> Option<u16> {
            if value.starts_with('0') || !value.bytes().all(|v| v.is_ascii_digit()) {
                return None;
            }
            value.parse().ok()
        }
        let mut ranges = Vec::new();
        let mut count = 0usize;
        for item in list.split(',') {
            let (start, end) = item.split_once('-').unwrap_or((item, item));
            let (start, end) = (port(start)?, port(end)?);
            if end < start || (start < 1024 && (start != end || !matches!(start, 80 | 443))) {
                return None;
            }
            count += 1 + usize::from(end - start);
            if ranges.len() == 64 || count > 4096 {
                return None;
            }
            ranges.push(start..=end);
        }
        Some(Self(ranges))
    }

    pub fn enable(self) -> io::Result<()> {
        SERVICE
            .set(Service::new(self))
            .map_err(|_| ErrorKind::AlreadyExists.into())
    }
}

struct Budget {
    last: Instant,
    available: u64,
}

impl Budget {
    fn reserve(&mut self, now: Instant, size: usize) -> Instant {
        let elapsed = now
            .saturating_duration_since(self.last)
            .min(Duration::from_secs(1));
        self.available =
            (self.available + elapsed.as_nanos() as u64 * RATE / 1_000_000_000).min(BURST);
        let cost = (size as u64).max(MIN_PACKET_CHARGE);
        let delay = (cost.saturating_sub(self.available) * 1_000_000_000).div_ceil(RATE);
        self.available = self.available.saturating_sub(cost);
        self.last = self.last.max(now) + Duration::from_nanos(delay);
        self.last
    }
}

pub(super) struct Service {
    ports: Ports,
    slots: Semaphore,
    budget: Mutex<Budget>,
}

pub(super) struct Flow<'a> {
    service: &'a Service,
    _slot: SemaphorePermit<'a>,
}

impl Service {
    fn new(ports: Ports) -> Self {
        Self {
            ports,
            slots: Semaphore::new(128),
            budget: Mutex::new(Budget {
                last: Instant::now(),
                available: BURST,
            }),
        }
    }

    pub(super) fn enabled() -> Option<&'static Self> {
        SERVICE.get()
    }

    pub(super) fn get(authority: &str) -> Option<&'static Self> {
        Self::enabled().filter(|_| authority == wire::SERVICE)
    }

    pub(super) fn acquire(&self) -> io::Result<Flow<'_>> {
        Ok(Flow {
            service: self,
            _slot: self
                .slots
                .try_acquire()
                .map_err(|_| ErrorKind::WouldBlock)?,
        })
    }

    pub(super) async fn connect(&self, authority: &str) -> io::Result<UdpSocket> {
        let target = Target::parse_for(authority, |port| {
            self.ports.0.iter().any(|r| r.contains(&port))
        })
        .ok_or(ErrorKind::PermissionDenied)?;
        let addresses = target.vetted_addresses().await?;
        let result = connect_peer(addresses.preferred[0]).await;
        match (result, addresses.alternate.first()) {
            (Err(_), Some(&peer)) => connect_peer(peer).await,
            (result, _) => result,
        }
    }

    pub(super) async fn pace(&self, size: usize) {
        let now = Instant::now();
        let ready = self.budget.lock().unwrap().reserve(now, size);
        if ready > now {
            sleep_until(ready).await;
        }
    }
}

async fn connect_peer(peer: SocketAddr) -> io::Result<UdpSocket> {
    let socket = match peer {
        SocketAddr::V4(_) => UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?,
        SocketAddr::V6(_) => UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).await?,
    };
    #[cfg(target_os = "macos")]
    socket2::SockRef::from(&socket).set_send_buffer_size(65535)?;
    socket.connect(peer).await?;
    Ok(socket)
}

async fn request(client: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> io::Result<String> {
    client.write_all(wire::MAGIC).await?;
    client.flush().await?;
    wire::check_version(client).await?;
    let size = usize::from(client.read_u16().await?);
    if !(1..=wire::MAX_AUTHORITY).contains(&size) {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; size];
    client.read_exact(&mut bytes).await?;
    String::from_utf8(bytes).map_err(|_| ErrorKind::InvalidData.into())
}

impl Flow<'_> {
    pub(super) async fn serve(
        self,
        mut client: impl AsyncRead + AsyncWrite + Unpin,
    ) -> io::Result<()> {
        let authority = timeout(HEADER, request(&mut client)).await??;
        let socket = timeout(DIAL, self.service.connect(&authority))
            .await
            .ok()
            .and_then(Result::ok);
        timeout(HEADER, async {
            client.write_u8(u8::from(socket.is_none())).await?;
            client.flush().await
        })
        .await??;
        match socket {
            Some(socket) => self.relay(client, socket).await,
            None => timeout(HEADER, client.shutdown()).await?,
        }
    }

    pub(super) async fn serve_framed_stream(
        self,
        run: impl AsyncFnOnce(DuplexStream) -> io::Result<()>,
    ) -> io::Result<()> {
        let (client, peer) = duplex(16 * 1024);
        let carrier = run(peer);
        tokio::pin!(carrier);
        tokio::select! {
            result = &mut carrier => result,
            result = self.serve(client) => {
                result?;
                timeout(HEADER, carrier).await?
            }
        }
    }

    async fn relay(
        &self,
        client: impl AsyncRead + AsyncWrite + Unpin,
        socket: UdpSocket,
    ) -> io::Result<()> {
        let (mut reader, mut writer) = split(client);
        let progress = Notify::new();
        let upload = async {
            let mut buffer = Vec::new();
            loop {
                wire::read_packet(&mut reader, &mut buffer).await?;
                self.service.pace(buffer.len()).await;
                if socket.send(&buffer).await? != buffer.len() {
                    return Err(ErrorKind::WriteZero.into());
                }
                progress.notify_one();
            }
        };
        let download = async {
            let mut frame = vec![0; wire::MAX_PACKET + 2];
            loop {
                let size = socket.recv(&mut frame[2..]).await?;
                wire::write_packet(&mut writer, &mut frame[..2 + size]).await?;
                progress.notify_one();
            }
        };
        let idle = async {
            while timeout(IDLE, progress.notified()).await.is_ok() {}
            Err(ErrorKind::TimedOut.into())
        };
        tokio::select! {
            result = idle => result,
            result = upload => result,
            result = download => result,
        }
    }
}

#[cfg(test)]
mod tests;
