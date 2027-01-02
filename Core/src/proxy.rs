use std::{
    io::{self, IoSlice},
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use anyhow::{Result, ensure};
use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full, combinators::UnsyncBoxBody};
use hyper::{body::Incoming, client::conn::http1, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::{
    io::{
        AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf, copy_bidirectional_with_sizes,
    },
    net::{TcpListener, TcpStream},
    sync::{OwnedSemaphorePermit, Semaphore},
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use crate::{
    outbound::{BoxStream, Destination},
    process::Source,
    state::{DialError, Dialed, DownloadWatch, FlowStats, Lease, Refill, State, Stats},
};

mod udp;
#[cfg(any(target_os = "macos", feature = "mobile"))]
pub(crate) use udp::tunnel as tun_udp;

type ResponseBody = UnsyncBoxBody<Bytes, hyper::Error>;

pub async fn serve(
    listener: TcpListener,
    state: Arc<State>,
    permits: Arc<Semaphore>,
    buffer: usize,
) -> io::Result<()> {
    let remote = listener.local_addr()?;
    loop {
        let (socket, local) = listener.accept().await?;
        let permit = permits
            .clone()
            .acquire_owned()
            .await
            .expect("listener owns semaphore");
        let state = state.clone();
        tokio::spawn(async move {
            let _ = handle(socket, state, permit, buffer, Source { local, remote }).await;
        });
    }
}

async fn handle(
    socket: TcpStream,
    state: Arc<State>,
    permit: OwnedSemaphorePermit,
    buffer: usize,
    source: Source,
) -> Result<()> {
    socket.set_nodelay(true)?;
    let mut version = [0];
    let count = timeout(Duration::from_secs(8), socket.peek(&mut version)).await??;
    if count == 0 {
        return Ok(());
    }
    if version[0] == 5 {
        let _permit = permit;
        return socks(socket, state, buffer, source).await;
    }

    let permit = Arc::new(permit);
    let handler = service_fn(move |request| {
        let state = state.clone();
        let permit = permit.clone();
        async move {
            Ok::<_, std::convert::Infallible>(forward(request, state, permit, buffer, source).await)
        }
    });
    hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(10))
        .max_buf_size(32 * 1024)
        .serve_connection(TokioIo::new(socket), handler)
        .with_upgrades()
        .await?;
    Ok(())
}

async fn socks(
    mut socket: TcpStream,
    state: Arc<State>,
    buffer: usize,
    source: Source,
) -> Result<()> {
    let request = timeout(Duration::from_secs(8), socks_handshake(&mut socket)).await??;
    let destination = match request {
        Command::Connect(destination) => destination,
        Command::Associate(client) => {
            return udp::associate(socket, state, source.local.ip(), client).await;
        }
    };
    let outbound = match state.connect_from(&destination, Some(source)).await {
        Ok(stream) => stream,
        Err(error) => {
            let code = match error {
                DialError::Denied => 2,
                DialError::Unavailable => 4,
            };
            socket.write_all(&[5, code, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            return Ok(());
        }
    };
    socket.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    let mut tracked = TrackedStream::new(outbound, &state.stats, destination);
    let cancel = tracked.cancelled();
    #[cfg(target_os = "linux")]
    if tracked.standby.is_none()
        && !tracked.watch.active()
        && let Some(remote) = tracked.stream.as_ref().raw_tcp()
        && let Ok(relay) = crate::splice::Relay::new()
    {
        tokio::select! {
            result = relay.run(&socket, remote, &tracked.stats) => { result?; },
            _ = cancel => {},
        }
        return Ok(());
    }
    tokio::select! {
        result = copy_bidirectional_with_sizes(&mut socket, &mut tracked, buffer, buffer) => { result?; },
        _ = cancel => {},
    }
    Ok(())
}

enum Command {
    Connect(Destination),
    Associate(SocketAddr),
}

enum SocksHost<'a> {
    Ip(IpAddr),
    Domain(&'a str),
}

impl SocksHost<'_> {
    fn destination(self, port: u16) -> Result<Destination> {
        match self {
            Self::Ip(ip) => Destination::from_ip(ip, port),
            Self::Domain(name) => Destination::new(name, port),
        }
    }
}

async fn socks_handshake(socket: &mut TcpStream) -> Result<Command> {
    let mut greeting = [0; 2];
    socket.read_exact(&mut greeting).await?;
    ensure!(
        greeting[0] == 5 && greeting[1] != 0,
        "invalid SOCKS greeting"
    );
    let mut methods = [0; 255];
    let methods = &mut methods[..greeting[1] as usize];
    socket.read_exact(methods).await?;
    if !methods.contains(&0) {
        socket.write_all(&[5, 255]).await?;
        anyhow::bail!("SOCKS client did not offer no-auth");
    }
    socket.write_all(&[5, 0]).await?;
    let mut request = [0; 4];
    socket.read_exact(&mut request).await?;
    ensure!(request[0] == 5 && request[2] == 0, "invalid SOCKS request");
    if !matches!(request[1], 1 | 3) {
        socket.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        anyhow::bail!("SOCKS command is unsupported");
    }
    let mut domain = [0; 255];
    let host = match request[3] {
        1 => {
            let mut octets = [0; 4];
            socket.read_exact(&mut octets).await?;
            SocksHost::Ip(octets.into())
        }
        4 => {
            let mut octets = [0; 16];
            socket.read_exact(&mut octets).await?;
            SocksHost::Ip(octets.into())
        }
        3 => {
            let length = socket.read_u8().await? as usize;
            socket.read_exact(&mut domain[..length]).await?;
            SocksHost::Domain(std::str::from_utf8(&domain[..length])?)
        }
        _ => {
            socket.write_all(&[5, 8, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            anyhow::bail!("unsupported SOCKS address");
        }
    };
    let port = socket.read_u16().await?;
    if request[1] == 3 {
        let ip = match host {
            SocksHost::Ip(ip) => ip,
            SocksHost::Domain(name) => match name.parse() {
                Ok(ip) => ip,
                Err(_) => {
                    socket.write_all(&[5, 8, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
                    anyhow::bail!("SOCKS UDP requires a client IP");
                }
            },
        };
        return Ok(Command::Associate(SocketAddr::new(ip, port)));
    }
    host.destination(port).map(Command::Connect)
}

#[cfg(target_os = "macos")]
pub(crate) async fn tun_flow(
    stream: tokio::net::UnixStream,
    state: Arc<State>,
    source: Source,
    host: String,
    udp: bool,
    buffer: usize,
) -> Result<()> {
    let destination = Destination::new(&host, source.remote.port())?;
    if udp {
        return tun_udp(stream, &state, source, destination).await;
    }
    tun_tcp(stream, &state, source, destination, buffer, |_| {}).await
}

#[cfg(any(target_os = "macos", feature = "mobile"))]
pub(crate) async fn tun_tcp(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    state: &State,
    source: Source,
    destination: Destination,
    buffer: usize,
    on_dial: impl FnOnce(bool),
) -> Result<()> {
    let outbound = state.connect_from(&destination, Some(source)).await;
    on_dial(outbound.is_ok());
    let outbound = outbound?;
    let mut tracked = TrackedStream::new(outbound, &state.stats, destination);
    let cancel = tracked.cancelled();
    tokio::select! {
        result = copy_bidirectional_with_sizes(&mut stream, &mut tracked, buffer, buffer) => { result?; },
        _ = cancel => {},
    }
    Ok(())
}

async fn forward(
    mut request: Request<Incoming>,
    state: Arc<State>,
    permit: Arc<OwnedSemaphorePermit>,
    buffer: usize,
    source: Source,
) -> Response<ResponseBody> {
    let is_connect = request.method() == Method::CONNECT;
    let authority = request.uri().authority().cloned().or_else(|| {
        if is_connect {
            return None;
        }
        request
            .headers()
            .get(header::HOST)?
            .to_str()
            .ok()?
            .parse()
            .ok()
    });
    let Some(authority) = authority else {
        return empty(StatusCode::BAD_REQUEST);
    };
    if authority.as_str().contains('@')
        || (!is_connect
            && request
                .uri()
                .scheme_str()
                .is_some_and(|scheme| scheme != "http"))
    {
        return empty(StatusCode::BAD_REQUEST);
    }
    let port = authority
        .port_u16()
        .unwrap_or(if is_connect { 0 } else { 80 });
    let Ok(destination) = Destination::new(authority.host(), port) else {
        return empty(StatusCode::BAD_REQUEST);
    };
    let stream = match state.connect_from(&destination, Some(source)).await {
        Ok(stream) => stream,
        Err(DialError::Denied) => return empty(StatusCode::FORBIDDEN),
        Err(DialError::Unavailable) => return empty(StatusCode::BAD_GATEWAY),
    };
    let mut outbound = TrackedStream::new(stream, &state.stats, destination);
    let cancel = outbound.cancelled();
    if is_connect {
        let upgrade = hyper::upgrade::on(&mut request);
        tokio::spawn(async move {
            let _permit = permit;
            tokio::select! {
                _ = async {
                    if let Ok(Ok(upgraded)) = timeout(Duration::from_secs(8), upgrade).await {
                        let mut client = TokioIo::new(upgraded);
                        let _ = copy_bidirectional_with_sizes(&mut client, &mut outbound, buffer, buffer).await;
                    }
                } => {},
                _ = cancel => {},
            }
        });
        return empty(StatusCode::OK);
    }

    let path = request
        .uri()
        .path_and_query()
        .map_or("/", |path| path.as_str());
    let Ok(path) = path.parse::<http::Uri>() else {
        return empty(StatusCode::BAD_REQUEST);
    };
    *request.uri_mut() = path;
    strip_hop_headers(request.headers_mut());
    let Ok(host) = HeaderValue::from_str(authority.as_str()) else {
        return empty(StatusCode::BAD_REQUEST);
    };
    request.headers_mut().insert(header::HOST, host);
    request
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    let Ok((mut sender, connection)) = http1::handshake(TokioIo::new(outbound)).await else {
        return empty(StatusCode::BAD_GATEWAY);
    };
    tokio::spawn(async move {
        let _permit = permit;
        tokio::select! {
            _ = connection => {},
            _ = cancel => {},
        }
    });
    let mut response = match timeout(Duration::from_secs(60), sender.send_request(request)).await {
        Ok(Ok(response)) => response,
        _ => return empty(StatusCode::BAD_GATEWAY),
    };
    strip_hop_headers(response.headers_mut());
    response.map(|body| body.boxed_unsync())
}

fn strip_hop_headers(headers: &mut HeaderMap) {
    let mut named = Vec::new();
    for header in headers.get_all(header::CONNECTION) {
        if let Ok(text) = header.to_str() {
            named
                .extend(text.split(',').filter_map(|part| {
                    header::HeaderName::from_bytes(part.trim().as_bytes()).ok()
                }));
        }
    }
    for name in named {
        headers.remove(name);
    }
    for name in [
        "connection",
        "proxy-connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        headers.remove(name);
    }
}

fn empty(status: StatusCode) -> Response<ResponseBody> {
    let body = Full::new(Bytes::new())
        .map_err(|never| match never {})
        .boxed_unsync();
    let mut response = Response::new(body);
    *response.status_mut() = status;
    response
}

struct TrackedStream {
    stream: BoxStream,
    watch: DownloadWatch,
    standby: Option<Lease>,
    stats: FlowStats,
    refill: Option<Refill>,
    _page_permit: Option<OwnedSemaphorePermit>,
    sent: bool,
}

impl TrackedStream {
    fn cancelled(&self) -> impl Future<Output = ()> + use<> {
        let token = self.stats.canceller();
        let standby = self.standby.as_ref().map(Lease::expired);
        async move {
            if let Some(standby) = standby {
                tokio::select! {
                    _ = cancelled(token) => {},
                    _ = standby => {},
                }
            } else {
                cancelled(token).await
            }
        }
    }

    fn check_deadline(&self) -> io::Result<()> {
        self.standby.as_ref().map_or(Ok(()), Lease::check)
    }

    fn new(outbound: Dialed, stats: &Arc<Stats>, destination: Destination) -> Self {
        Self {
            stream: outbound.stream,
            watch: outbound.watch,
            standby: outbound.standby,
            stats: stats.begin(destination, outbound.trace),
            refill: outbound.refill,
            _page_permit: outbound.page_permit,
            sent: false,
        }
    }
}

impl AsyncRead for TrackedStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.check_deadline()?;
        let before = buffer.filled().len();
        let result = Pin::new(&mut self.stream).poll_read(cx, buffer);
        let count = buffer.filled().len() - before;
        if count != 0 {
            self.stats.download(count);
            self.watch.received(count);
            if self.sent
                && let Some(refill) = self.refill.take()
            {
                refill.start();
            }
        }
        result
    }
}

impl AsyncWrite for TrackedStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.check_deadline()?;
        let result = Pin::new(&mut self.stream).poll_write(cx, buffer);
        if let Poll::Ready(Ok(count)) = result
            && count != 0
        {
            self.sent = true;
            self.stats.upload(count);
        }
        result
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffers: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.check_deadline()?;
        let result = Pin::new(&mut self.stream).poll_write_vectored(cx, buffers);
        if let Poll::Ready(Ok(count)) = result
            && count != 0
        {
            self.sent = true;
            self.stats.upload(count);
        }
        result
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check_deadline()?;
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check_deadline()?;
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

async fn cancelled(token: Option<CancellationToken>) {
    if let Some(token) = token {
        token.cancelled().await;
    } else {
        std::future::pending::<()>().await;
    }
}

#[tokio::test]
async fn page_permit_lives_with_the_unmonitored_relay_without_refill() -> Result<()> {
    let page = Arc::new(Semaphore::new(1));
    let (stream, mut peer) = tokio::io::duplex(8);
    let outbound = Dialed {
        stream: Box::new(stream),
        watch: DownloadWatch::default(),
        standby: None,
        trace: None,
        refill: None,
        page_permit: Some(page.clone().try_acquire_owned()?),
    };
    let mut relay = TrackedStream::new(
        outbound,
        &Arc::new(Stats::default()),
        Destination::new("chatgpt.com", 443)?,
    );
    relay.write_all(b"C").await?;
    peer.write_all(b"S").await?;
    assert_eq!(relay.read_u8().await?, b'S');
    assert_eq!(page.available_permits(), 0);
    drop(relay);
    assert_eq!(page.available_permits(), 1);
    Ok(())
}
