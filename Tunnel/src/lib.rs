//! Packet forwarding only. The host owns routes and DNS registration.
mod dns;
mod packets;
pub use packets::UdpFlow;
#[path = "../../Shared/tun_flow.rs"]
pub mod wire;

use ipstack::{IpStack, IpStackConfig, IpStackStream, IpStackTcpStream, TcpConfig, TcpOptions};
use std::{
    io,
    num::NonZeroU16,
    pin::Pin,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf, copy_bidirectional},
    net::UnixStream,
    sync::Notify,
    task::JoinSet,
    time::timeout,
};
pub use tokio_util::sync::CancellationToken;
use wire::{HANDSHAKE, Header, MAGIC};

pub const MTU: u16 = 1500;
pub const DNS_ADDRESS: &str = "198.18.0.1";
const HALF_CLOSED_IDLE: Duration = Duration::from_secs(60);
const UDP_IDLE: Duration = Duration::from_secs(60);
const IO_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
pub struct Engine {
    pub pid: i32,
    pub uid: u32,
    pub port: NonZeroU16,
}

impl Engine {
    async fn connect(self) -> io::Result<UnixStream> {
        let stream = UnixStream::connect(wire::socket_path(self.pid, self.port.get())).await?;
        let credentials = stream.peer_cred()?;
        if credentials.pid() != Some(self.pid) || credentials.uid() != self.uid {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(stream)
    }

    pub async fn register(self) -> io::Result<UnixStream> {
        timeout(HANDSHAKE, async {
            let mut connection = self.connect().await?;
            connection.write_all(MAGIC).await?;
            wire::check_version(&mut connection).await?;
            Ok(connection)
        })
        .await?
    }

    async fn open(self, header: Header) -> io::Result<UnixStream> {
        timeout(HANDSHAKE, async {
            let mut stream = self.connect().await?;
            let mut bytes = Vec::with_capacity(256);
            bytes.extend_from_slice(MAGIC);
            bytes.extend_from_slice(&[0; 2]);
            serde_json::to_writer(&mut bytes, &header)?;
            let size = (bytes.len() - 6) as u16;
            bytes[4..6].copy_from_slice(&size.to_be_bytes());
            stream.write_all(&bytes).await?;
            Ok(stream)
        })
        .await?
    }
}

pub fn packet_runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
}

pub trait TcpRelay: Clone + Send + 'static {
    /// Unless the relay opts in, only local DNS handles UDP.
    fn udp(self) -> Option<impl UdpRelay> {
        None::<Engine>
    }

    fn relay(
        self,
        header: Header,
        stream: impl AsyncRead + AsyncWrite + Unpin + Send,
    ) -> impl Future<Output = io::Result<()>> + Send;
}

pub trait UdpRelay: Clone + Send + Unpin + 'static {
    fn relay_udp(
        self,
        header: Header,
        flow: UdpFlow,
    ) -> impl Future<Output = io::Result<()>> + Send;
}

impl TcpRelay for Engine {
    fn udp(self) -> Option<impl UdpRelay> {
        Some(self)
    }

    async fn relay(
        self,
        header: Header,
        mut stream: impl AsyncRead + AsyncWrite + Unpin + Send,
    ) -> io::Result<()> {
        let mut core = self.open(header).await?;
        copy_bidirectional(&mut stream, &mut core).await?;
        Ok(())
    }
}

impl UdpRelay for Engine {
    async fn relay_udp(self, header: Header, flow: UdpFlow) -> io::Result<()> {
        flow.forward(self.open(header).await?).await
    }
}

pub async fn run_packets<D>(device: D, engine: Engine, stop: CancellationToken) -> io::Result<()>
where
    D: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    run_packets_with(device, engine, stop).await
}

/// Run on raw IP packets. Without a UDP engine, only DNS gets UDP replies.
pub async fn run_packets_with<D>(
    device: D,
    relay: impl TcpRelay,
    stop: CancellationToken,
) -> io::Result<()>
where
    D: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    PacketSession::default().run(device, relay, stop).await
}

/// Virtual addresses belong to the lifetime of the OS interface. A restarted
/// packet worker must never reassign an address an app may still have cached.
#[derive(Default)]
pub struct PacketSession {
    dns: Arc<Mutex<dns::Dns>>,
}

impl PacketSession {
    pub async fn run<D>(
        &mut self,
        device: D,
        relay: impl TcpRelay,
        stop: CancellationToken,
    ) -> io::Result<()>
    where
        D: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        if tokio::runtime::Handle::current().runtime_flavor()
            != tokio::runtime::RuntimeFlavor::MultiThread
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "TUN requires a multithreaded runtime",
            ));
        }
        let mut tcp = TcpConfig::default();
        tcp.timeout = Duration::from_secs(600);
        tcp.max_unacked_bytes = 64 * 1024;
        tcp.read_buffer_size = 64 * 1024;
        tcp.options = Some(vec![TcpOptions::MaximumSegmentSize(MTU - 60)]);
        let mut config = IpStackConfig::default();
        config.mtu(MTU)?.with_tcp_config(tcp);
        let dns = &self.dns;
        let failure = Arc::new(OnceLock::new());
        let device = packets::Device::new(
            device,
            relay.clone().udp(),
            dns.clone(),
            stop.clone(),
            failure.clone(),
        );
        let mut stack = IpStack::new(config, device);
        let mut sessions = JoinSet::new();
        let result = loop {
            tokio::select! {
                biased;
                _ = stop.cancelled() => break Ok(()),
                result = sessions.join_next(), if !sessions.is_empty() => {
                    if let Some(Err(error)) = result {
                        break Err(io::Error::other(error));
                    }
                }
                stream = stack.accept() => {
                    let stream = match stream {
                        Ok(stream) => stream,
                        Err(error) => break Err(error.into()),
                    };
                    if sessions.len() < 512 {
                        sessions.spawn(forward(stream, relay.clone(), dns.clone()));
                    }
                }
            }
        };
        sessions.abort_all();
        while let Some(result) = sessions.join_next().await {
            if let Err(error) = result
                && !error.is_cancelled()
            {
                return Err(io::Error::other(error));
            }
        }
        match failure.get() {
            Some(kind) => Err((*kind).into()),
            None => result,
        }
    }
}

async fn forward(
    stream: IpStackStream,
    relay: impl TcpRelay,
    dns: Arc<Mutex<dns::Dns>>,
) -> io::Result<()> {
    match stream {
        IpStackStream::Tcp(tcp) if tcp.peer_addr().port() == 53 => {
            serve_tcp_dns(tcp, &dns).await?;
        }
        IpStackStream::Tcp(tcp) => {
            let remote = tcp.peer_addr();
            let domain = dns.lock().unwrap().lookup(remote.ip())?;
            let header = Header {
                local: tcp.local_addr(),
                remote,
                udp: false,
                domain,
            };
            let packets = tcp.stream_sender();
            let draining = AtomicBool::new(false);
            let progress = Notify::new();
            let stream = RelayStream {
                tcp,
                draining: &draining,
                half_closed: false,
                progress: &progress,
            };
            let idle = async {
                progress.notified().await;
                while timeout(HALF_CLOSED_IDLE, progress.notified()).await.is_ok() {}
            };
            let transfer = async {
                tokio::select! {
                    biased;
                    result = relay.relay(header, stream) => result,
                    _ = idle => Ok(()),
                }
            };
            tokio::pin!(transfer);
            tokio::select! {
                biased;
                result = &mut transfer => result?,
                // A reset must release a relay waiting on a silent upstream.
                // A normal close can still have uploads buffered for that upstream.
                _ = packets.closed() => {
                    if draining.load(Ordering::Relaxed) {
                        transfer.await?;
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

struct RelayStream<'a> {
    tcp: IpStackTcpStream,
    draining: &'a AtomicBool,
    half_closed: bool,
    progress: &'a Notify,
}

impl RelayStream<'_> {
    fn half_close(&mut self) {
        if !self.half_closed {
            self.half_closed = true;
            self.progress.notify_one();
        }
    }
}

impl AsyncRead for RelayStream<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let remaining = buf.remaining();
        std::task::ready!(Pin::new(&mut self.tcp).poll_read(cx, buf))?;
        if buf.remaining() < remaining {
            if self.half_closed {
                self.progress.notify_one();
            }
        } else if remaining > 0 {
            self.half_close();
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for RelayStream<'_> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        // ipstack copies the input before trimming it to one TCP segment.
        let buf = &buf[..buf.len().min(usize::from(MTU))];
        let n = std::task::ready!(Pin::new(&mut self.tcp).poll_write(cx, buf))?;
        if n > 0 && self.half_closed {
            self.progress.notify_one();
        }
        Poll::Ready(Ok(n))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.tcp).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.half_close();
        self.draining.store(true, Ordering::Relaxed);
        Pin::new(&mut self.tcp).poll_shutdown(cx)
    }
}

async fn serve_tcp_dns(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    dns: &Mutex<dns::Dns>,
) -> io::Result<()> {
    // DNS over TCP can carry several length-prefixed requests on one stream.
    let mut packet = Vec::new();
    loop {
        timeout(IO_TIMEOUT, async {
            packet.resize(usize::from(stream.read_u16().await?), 0);
            stream.read_exact(&mut packet).await?;
            let reply = dns
                .lock()
                .unwrap()
                .answer(&packet)
                .ok_or(io::ErrorKind::InvalidData)?;
            stream
                .write_u16(u16::try_from(reply.len()).map_err(|_| io::ErrorKind::InvalidData)?)
                .await?;
            stream.write_all(&reply).await?;
            stream.flush().await
        })
        .await??;
    }
}

#[cfg(test)]
mod tests;
