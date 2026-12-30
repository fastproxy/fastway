//! Packet forwarding only. The host owns routes and DNS registration.
mod dns;
mod packets;
#[path = "../../Shared/tun_flow.rs"]
pub mod wire;

use ipstack::{IpStack, IpStackConfig, IpStackStream, TcpConfig, TcpOptions};
use std::{
    io,
    num::NonZeroU16,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, copy_bidirectional},
    net::UnixStream,
    task::JoinSet,
    time::timeout,
};
pub use tokio_util::sync::CancellationToken;
use wire::{HANDSHAKE, Header, MAGIC};

pub const MTU: u16 = 1500;
pub const DNS_ADDRESS: &str = "198.18.0.1";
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
    // ipstack drains TCP streams with block_in_place on drop. Even with a
    // single worker, the scheduler needs to be able to hand off pending I/O.
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
}

/// Run on a multithreaded runtime with raw IP packets (no utun family prefix).
pub async fn run_packets<D>(device: D, engine: Engine, stop: CancellationToken) -> io::Result<()>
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
    tcp.options = Some(vec![TcpOptions::MaximumSegmentSize(MTU - 60)]);
    let mut config = IpStackConfig::default();
    config.mtu(MTU)?.with_tcp_config(tcp);
    let dns = Arc::new(Mutex::new(dns::Dns::default()));
    let failure = Arc::new(OnceLock::new());
    let device = packets::Device::new(device, engine, dns.clone(), stop.clone(), failure.clone());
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
                    sessions.spawn(forward(stream, engine, dns.clone()));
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

async fn forward(
    stream: IpStackStream,
    engine: Engine,
    dns: Arc<Mutex<dns::Dns>>,
) -> io::Result<()> {
    match stream {
        IpStackStream::Tcp(tcp) if tcp.peer_addr().port() == 53 => {
            serve_tcp_dns(tcp, &dns).await?;
        }
        IpStackStream::Tcp(mut tcp) => {
            let remote = tcp.peer_addr();
            let domain = dns.lock().unwrap().lookup(remote.ip())?;
            let mut core = engine
                .open(Header {
                    local: tcp.local_addr(),
                    remote,
                    udp: false,
                    domain,
                })
                .await?;
            copy_bidirectional(&mut tcp, &mut core).await?;
        }
        _ => {}
    }
    Ok(())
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
