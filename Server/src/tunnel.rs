use std::{
    io::{self, ErrorKind},
    time::Duration,
};

use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, split},
    net::TcpStream,
    sync::Notify,
    time::timeout,
};

pub(crate) mod datagram;

mod encrypted;
mod extended_http;
pub mod hysteria2;
mod legacy;
pub mod multi_quic;
mod multi_tcp;
pub mod multiplex;
mod private_ssh;

const HEADER: Duration = Duration::from_secs(5);
const DIAL: Duration = Duration::from_secs(5);
const IDLE: Duration = Duration::from_secs(300);
const PARENT_IDLE: Duration = Duration::from_secs(90);
const MAX_HEADER: u64 = 8192;

fn host_port(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

enum Target<'a> {
    Web(crate::target::Target<'a>),
    Datagram(&'static datagram::Service),
}

enum Upstream {
    Tcp(TcpStream),
    Udp(datagram::Flow<'static>),
}

impl<'a> Target<'a> {
    fn parse(authority: &'a str) -> Option<Self> {
        if let Some(service) = datagram::Service::get(authority) {
            return Some(Self::Datagram(service));
        }
        crate::target::Target::parse(authority).map(Self::Web)
    }

    async fn connect(self) -> io::Result<Upstream> {
        match self {
            Self::Web(target) => Upstream::tcp(target.connect().await?),
            Self::Datagram(service) => Ok(Upstream::Udp(service.acquire()?)),
        }
    }
}

impl Upstream {
    fn tcp(socket: TcpStream) -> io::Result<Self> {
        socket.set_nodelay(true)?;
        Ok(Self::Tcp(socket))
    }

    async fn pipe(self, client: impl AsyncRead + AsyncWrite + Unpin) -> io::Result<()> {
        match self {
            Self::Tcp(socket) => relay(client, socket).await,
            Self::Udp(flow) => flow.serve(client).await,
        }
    }
}

pub(crate) async fn serve_private(
    kind: crate::private_transport::Transport,
    tls: tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
) -> anyhow::Result<()> {
    use crate::private_transport::Transport::*;
    match kind {
        AnyTls | Vless | Trojan | Socks5 | Socks4a | Socks4 => multi_tcp::serve(kind, tls).await,
        Shadowsocks | Ssr | VMess => encrypted::serve(kind, tls).await,
        Naive | TrustTunnel => extended_http::serve(kind, tls).await,
        Snell | Mieru => legacy::serve(kind, tls).await,
        Ssh => private_ssh::serve(tls).await,
        H2 | H1 | Hy2 | H3 | Tuic | Tuic4 | Hysteria | WireGuard => anyhow::bail!("wrong listener"),
    }
}

async fn read_request(stream: &mut BufReader<impl AsyncRead + Unpin>) -> io::Result<Vec<u8>> {
    let mut reader = stream.take(MAX_HEADER);
    let mut bytes = Vec::new();
    loop {
        let n = reader.read_until(b'\n', &mut bytes).await?;
        if n < 2 || !bytes.ends_with(b"\r\n") {
            return Err(ErrorKind::InvalidData.into());
        }
        if n == 2 {
            return Ok(bytes);
        }
    }
}

fn request(header: &[u8]) -> Option<Target<'_>> {
    let mut fields = [httparse::EMPTY_HEADER; 32];
    let mut request = httparse::Request::new(&mut fields);
    if request.parse(header).ok()? != httparse::Status::Complete(header.len())
        || request.method != Some("CONNECT")
        || request.version != Some(1)
    {
        return None;
    }
    let authority = request.path?;
    let mut host = None;
    for field in request.headers {
        if field.name.eq_ignore_ascii_case("host") {
            if host.replace(field.value).is_some() {
                return None;
            }
        } else if field.name.eq_ignore_ascii_case("content-length")
            || field.name.eq_ignore_ascii_case("transfer-encoding")
        {
            return None;
        }
    }
    if !host?.eq_ignore_ascii_case(authority.as_bytes()) {
        return None;
    }
    Target::parse(authority)
}

pub async fn serve(client: impl AsyncRead + AsyncWrite + Unpin) -> io::Result<()> {
    let mut client = BufReader::new(client);
    let header = timeout(HEADER, read_request(&mut client)).await??;
    let Some(target) = request(&header) else {
        return reject(&mut client, "400 Bad Request").await;
    };
    let upstream = match timeout(DIAL, target.connect()).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(error)) if error.kind() == ErrorKind::PermissionDenied => {
            return reject(&mut client, "403 Forbidden").await;
        }
        _ => return reject(&mut client, "502 Bad Gateway").await,
    };
    timeout(HEADER, async {
        client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await?;
        client.flush().await
    })
    .await??;
    upstream.pipe(client).await
}

async fn reject(client: &mut (impl AsyncWrite + Unpin), status: &str) -> io::Result<()> {
    let response = format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
    timeout(HEADER, async {
        client.write_all(response.as_bytes()).await?;
        client.shutdown().await
    })
    .await?
}

const FIRST_READ: usize = 8 * 1024;
const MAX_READ: usize = 32 * 1024;

#[derive(Default)]
struct RelayBuffer {
    bytes: Vec<u8>,
    filled: bool,
}

impl RelayBuffer {
    async fn read(&mut self, reader: &mut (impl AsyncRead + Unpin)) -> io::Result<&[u8]> {
        if self.bytes.is_empty() || self.filled && self.bytes.len() < MAX_READ {
            self.bytes.resize((self.bytes.len() * 2).max(FIRST_READ), 0);
        }
        let count = reader.read(&mut self.bytes).await?;
        self.filled = count == self.bytes.len();
        Ok(&self.bytes[..count])
    }
}

async fn forward(
    mut reader: impl AsyncRead + Unpin,
    mut writer: impl AsyncWrite + Unpin,
    progress: &Notify,
) -> io::Result<()> {
    let mut buffer = RelayBuffer::default();
    loop {
        let data = buffer.read(&mut reader).await?;
        if data.is_empty() {
            return writer.shutdown().await;
        }
        writer.write_all(data).await?;
        writer.flush().await?;
        progress.notify_one();
    }
}

async fn relay(
    a: impl AsyncRead + AsyncWrite + Unpin,
    b: impl AsyncRead + AsyncWrite + Unpin,
) -> io::Result<()> {
    let progress = Notify::new();
    let (ar, aw) = split(a);
    let (br, bw) = split(b);
    let copy = async {
        tokio::try_join!(forward(ar, bw, &progress), forward(br, aw, &progress))?;
        Ok(())
    };
    with_idle(copy, &progress).await
}

async fn with_idle(
    copy: impl Future<Output = io::Result<()>>,
    progress: &Notify,
) -> io::Result<()> {
    tokio::pin!(copy);
    loop {
        tokio::select! {
            result = &mut copy => return result,
            signal = timeout(IDLE, progress.notified()) => signal?,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[tokio::test]
    async fn rejects_malformed_or_forbidden_requests_without_dialing() {
        for (wire, status) in [
            ("GET / HTTP/1.1\r\nHost: a.com\r\n", 400),
            ("CONNECT a.com:443 HTTP/1.0\r\nHost: a.com:443\r\n", 400),
            ("CONNECT a.com:443 HTTP/1.1\r\nHost: b.com:443\r\n", 400),
            (
                "CONNECT a.com:443 HTTP/1.1\r\nHost: a.com:443\r\nHOST: a.com:443\r\n",
                400,
            ),
            (
                "CONNECT a.com:443 HTTP/1.1\r\nHost: a.com:443\r\nContent-Length: 1\r\n",
                400,
            ),
            (
                "CONNECT 127.0.0.1:443 HTTP/1.1\r\nHost: 127.0.0.1:443\r\n",
                403,
            ),
            ("CONNECT [::1]:443 HTTP/1.1\r\nHost: [::1]:443\r\n", 403),
            ("CONNECT ::1:443 HTTP/1.1\r\nHost: ::1:443\r\n", 400),
        ] {
            let (mut client, server) = duplex(512);
            client
                .write_all(format!("{wire}\r\n").as_bytes())
                .await
                .unwrap();
            serve(server).await.unwrap();
            let mut response = String::new();
            client.read_to_string(&mut response).await.unwrap();
            assert!(response.starts_with(&format!("HTTP/1.1 {status} ")));
        }
    }

    #[tokio::test]
    async fn relay_grows_for_full_reads_without_losing_a_partial_tail() -> io::Result<()> {
        let data: Vec<_> = (0..128 * 1024 + 11).map(|i| i as u8).collect();
        let mut reader = data.as_slice();
        let mut buffer = RelayBuffer::default();
        let mut output = Vec::new();
        let mut sizes = Vec::new();
        loop {
            let chunk = buffer.read(&mut reader).await?;
            if chunk.is_empty() {
                break;
            }
            sizes.push(chunk.len());
            output.extend_from_slice(chunk);
        }
        assert_eq!(sizes, [8192, 16384, 32768, 32768, 32768, 8203]);
        assert_eq!(output, data);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn header_and_idle_timeouts_close_stalled_connections() {
        let (mut client, server) = duplex(16384);
        assert_eq!(serve(server).await.unwrap_err().kind(), ErrorKind::TimedOut);
        let (a, b) = duplex(32);
        let (c, _d) = duplex(32);
        assert_eq!(relay(b, c).await.unwrap_err().kind(), ErrorKind::TimedOut);
        assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
        drop(a);
        let (mut client, server) = duplex(16384);
        client.write_all(&[b'x'; 8192]).await.unwrap();
        assert_eq!(
            serve(server).await.unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }

    #[tokio::test(start_paused = true)]
    async fn buffered_data_and_one_way_traffic_survive_half_close() {
        let (mut client, server) = duplex(512);
        let (upstream, mut peer) = duplex(512);
        client
            .write_all(b"CONNECT a.com:80 HTTP/1.1\r\nHost: a.com:80\r\n\r\nearly")
            .await
            .unwrap();
        client.shutdown().await.unwrap();
        let mut server = BufReader::new(server);
        assert!(request(&read_request(&mut server).await.unwrap()).is_some());
        let transfer = tokio::spawn(relay(server, upstream));
        let mut data = Vec::new();
        peer.read_to_end(&mut data).await.unwrap();
        assert_eq!(data, b"early");
        for byte in b"abc" {
            tokio::time::sleep(IDLE / 2).await;
            peer.write_u8(*byte).await.unwrap();
            assert_eq!(client.read_u8().await.unwrap(), *byte);
        }
        peer.shutdown().await.unwrap();
        transfer.await.unwrap().unwrap();
    }
}
