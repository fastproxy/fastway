use std::{borrow::Cow, io, net::SocketAddrV4, time::Duration};

use anyhow::{Result, bail, ensure};
use h3::{ConnectionState, ext::Protocol};
use http::{Method, Request, Response, StatusCode, header};
use quinn::{Connection, SendDatagramError};
use tokio::{
    net::UdpSocket,
    sync::Notify,
    time::{sleep, timeout},
};

use super::{DIAL, H3Stream, HEADER, masque, reject};
use crate::{privacy::Grant, private_udp, tunnel::datagram::Service};

const UDP_IDLE: Duration = Duration::from_secs(120);

pub(super) struct Gateway {
    connection: Connection,
    grant: Grant,
    routes: masque::Routes,
}

fn authority(request: &Request<()>) -> Option<String> {
    let uri = request.uri();
    let headers = request.headers();
    if request.method() != Method::CONNECT
        || request.extensions().get::<Protocol>() != Some(&Protocol::CONNECT_UDP)
        || uri.scheme_str() != Some("https")
        || uri
            .authority()?
            .as_str()
            .parse::<SocketAddrV4>()
            .ok()?
            .port()
            == 0
        || uri.query().is_some()
        || !masque::accepts_capsules(headers)
        || headers.len() > 32
        || headers.contains_key(header::CONTENT_LENGTH)
        || headers.contains_key(header::TRANSFER_ENCODING)
        || headers.get_all(header::HOST).iter().count() > 1
    {
        return None;
    }
    let path = uri.path().strip_prefix(masque::PREFIX)?.strip_suffix('/')?;
    let (host, port) = path.split_once('/')?;
    if host.len() > 253
        || host.is_empty()
        || !host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.'))
        || port.starts_with('0')
        || !port.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(format!("{host}:{}", port.parse::<u16>().ok()?))
}

fn no_fragment(socket: &UdpSocket) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    nix::sys::socket::setsockopt(socket, nix::sys::socket::sockopt::IpDontFrag, &true)?;
    #[cfg(target_os = "linux")]
    {
        use nix::{libc, setsockopt_impl, sockopt_impl};
        sockopt_impl!(
            PathMtu,
            SetOnly,
            libc::IPPROTO_IP,
            libc::IP_MTU_DISCOVER,
            libc::c_int
        );
        nix::sys::socket::setsockopt(socket, PathMtu, &libc::IP_PMTUDISC_DO)?;
    }
    Ok(())
}

impl Gateway {
    pub(super) fn new(connection: Connection, grant: Grant) -> Self {
        Self {
            connection,
            grant,
            routes: masque::Routes::default(),
        }
    }

    pub(super) fn watch_tcp(&self, stream: &H3Stream) -> Result<(masque::Route, &Grant)> {
        ensure!(self.grant.valid(), "authorization expired");
        Ok((self.routes.register(stream.id().index())?, &self.grant))
    }

    pub(super) async fn run(&self) {
        tokio::select! {
            _ = self.grant.ended() => {},
            _ = self.routes.receive(&self.connection) => {},
        }
    }

    pub(super) async fn respond(&self, request: Request<()>, stream: H3Stream) -> Result<()> {
        let Some(service) = Service::enabled() else {
            return reject(stream, StatusCode::FORBIDDEN).await;
        };
        self.open(request, stream, service, async |authority| {
            service.connect(authority).await
        })
        .await
    }

    pub(super) async fn open(
        &self,
        request: Request<()>,
        mut stream: H3Stream,
        service: &Service,
        connect: impl AsyncFnOnce(&str) -> io::Result<UdpSocket>,
    ) -> Result<()> {
        let Some(target) = authority(&request) else {
            return reject(stream, StatusCode::BAD_REQUEST).await;
        };
        // HTTP/3 request and control streams can arrive out of order.
        let negotiated = timeout(HEADER, async {
            while matches!(stream.settings(), Cow::Owned(_)) {
                sleep(Duration::from_millis(10)).await;
            }
            stream.settings().enable_datagram()
        })
        .await
        .unwrap_or(false);
        if !negotiated || self.connection.max_datagram_size().is_none() {
            return reject(stream, StatusCode::BAD_REQUEST).await;
        }
        ensure!(self.grant.valid(), "authorization expired");
        let Ok(_slot) = service.acquire() else {
            return reject(stream, StatusCode::SERVICE_UNAVAILABLE).await;
        };
        let socket = match timeout(DIAL, connect(&target)).await {
            Ok(Ok(socket)) => socket,
            Ok(Err(err)) if err.kind() == io::ErrorKind::PermissionDenied => {
                return reject(stream, StatusCode::FORBIDDEN).await;
            }
            _ => return reject(stream, StatusCode::BAD_GATEWAY).await,
        };
        no_fragment(&socket)?;
        let id = stream.id().index();
        let mut route = self.routes.register(id)?;
        ensure!(self.grant.valid(), "authorization expired");
        let response = Response::builder().header(masque::CAPSULE, "?1").body(())?;
        timeout(HEADER, stream.send_response(response)).await??;
        let progress = Notify::new();
        let upload = async {
            while let Some(data) = route.recv_udp().await {
                service.pace(data.len()).await;
                socket.writable().await?;
                ensure!(self.grant.valid(), "authorization expired");
                match socket.try_send(&data) {
                    Ok(n) if n == data.len() => progress.notify_one(),
                    Ok(_) => bail!("partial UDP send"),
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            || e.raw_os_error() == Some(nix::libc::EMSGSIZE) =>
                    {
                        continue;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            Ok(())
        };
        let download = async {
            let mut data = vec![0; private_udp::MAX_PACKET];
            loop {
                let n = socket.recv(&mut data).await?;
                let frame = masque::packet(id, &data[..n]);
                ensure!(self.grant.valid(), "authorization expired");
                match self.connection.send_datagram(frame) {
                    Ok(()) => progress.notify_one(),
                    Err(SendDatagramError::TooLarge) => continue,
                    Err(e) => return Err(e.into()),
                }
            }
        };
        let idle = async { while timeout(UDP_IDLE, progress.notified()).await.is_ok() {} };
        tokio::select! {
            biased;
            _ = self.grant.ended() => Ok(()),
            _ = stream.recv_data() => Ok(()),
            _ = idle => Ok(()),
            result = async { tokio::try_join!(upload, download).map(|_: ((),())| ()) } => result,
        }
    }
}
