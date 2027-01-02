use std::{
    io,
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    sync::Arc,
};

use anyhow::{Context, Result, bail, ensure};
use bytes::{Buf, Bytes};
use http::{Response, StatusCode};
use quinn::{
    Connection, Endpoint, Incoming, RecvStream, SendStream, ServerConfig,
    crypto::rustls::{HandshakeData, QuicServerConfig},
};
use rustls::pki_types::CertificateDer;
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, join},
    sync::{Notify, Semaphore},
    task::JoinSet,
    time::{Instant, sleep, sleep_until, timeout, timeout_at},
};

use super::{
    DIAL, HEADER, IDLE, MAX_HEADER, PARENT_IDLE, Target, Upstream, hysteria2::deadline, multiplex,
    with_idle,
};
use crate::quic::Quic;
use crate::{
    HANDSHAKE, Identity,
    admission::Sources,
    privacy::Grant,
    private_transport::{Listener as ListenerKind, Transport},
    tls_config,
};

mod connect_udp;
#[path = "../../../Shared/masque.rs"]
mod masque;
#[path = "../../../Shared/private_quic.rs"]
mod wire;

const AUTH_WINDOW: u32 = 64 * 1024;
// Quinn drops older datagrams on overflow. Leave room for a burst of origin replies.
const DOWNLINK_DATAGRAM_BUFFER: usize = 32 * 1024;
type H3 = h3::server::Connection<h3_quinn::Connection, Bytes>;
type H3Request = h3::server::RequestResolver<h3_quinn::Connection, Bytes>;
type H3Stream = h3::server::RequestStream<h3_quinn::BidiStream<Bytes>, Bytes>;

pub struct Listener {
    quic: Quic,
    endpoint: Endpoint,
    expires: Instant,
    grant: Option<Grant>,
}

struct Session {
    kind: Transport,
    connection: Connection,
    expires: Instant,
    protocol: Protocol,
    gateway: Option<Arc<connect_udp::Gateway>>,
}

enum Protocol {
    Http3(Box<H3>),
    Tuic(Transport),
    Hysteria { _control: (SendStream, RecvStream) },
}

enum Request {
    Http3(Box<H3Request>, Option<Arc<connect_udp::Gateway>>),
    Raw(Transport, SendStream, RecvStream),
}

fn protocols() -> impl Iterator<Item = Transport> {
    Transport::ALL
        .iter()
        .copied()
        .filter(|p| p.listener() == ListenerKind::Quic)
}

impl Listener {
    pub fn bind(socket: UdpSocket, identity: Identity, quic: Quic) -> Result<Self> {
        Self::listen(socket, identity, quic, None)
    }

    pub fn bind_privacy(
        address: SocketAddr,
        identity: Identity,
        quic: Quic,
        grant: Grant,
    ) -> Result<Self> {
        Self::listen(
            crate::bind_udp(address).context("Cannot bind UDP listener")?,
            identity,
            quic,
            Some(grant),
        )
    }

    fn listen(
        socket: UdpSocket,
        identity: Identity,
        quic: Quic,
        grant: Option<Grant>,
    ) -> Result<Self> {
        let expires = deadline(&identity.cert)?;
        let mut tls = tls_config(identity).context("Cannot load server credentials")?;
        tls.alpn_protocols = if grant.is_some() {
            vec![Transport::H3.alpn().to_vec()]
        } else {
            protocols().map(|p| p.alpn().to_vec()).collect()
        };
        tls.max_early_data_size = 0;
        let mut transport = quic.transport();
        transport
            .max_concurrent_bidi_streams(1u32.into())
            .max_concurrent_uni_streams(4u32.into())
            .stream_receive_window((1024u32 * 1024).into())
            .receive_window(AUTH_WINDOW.into())
            .send_window(wire::SESSION_WINDOW.into())
            .max_idle_timeout(Some(IDLE.try_into()?))
            .datagram_receive_buffer_size(Some(4096))
            .datagram_send_buffer_size(4096);
        if grant.is_some() {
            transport
                .allow_spin(false)
                .initial_mtu(1252)
                .datagram_receive_buffer_size(Some(masque::RECEIVE_BUFFER))
                .datagram_send_buffer_size(DOWNLINK_DATAGRAM_BUFFER);
        }
        let mut config = ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
        config
            .transport_config(Arc::new(transport))
            .max_incoming(32)
            .incoming_buffer_size(64 * 1024)
            .migration(false);
        let endpoint = Endpoint::new(
            Default::default(),
            Some(config),
            socket,
            Arc::new(quinn::TokioRuntime),
        )
        .context("Cannot bind UDP listener")?;
        Ok(Self {
            quic,
            endpoint,
            expires,
            grant,
        })
    }

    pub async fn serve(
        self,
        sessions: Arc<Semaphore>,
        handshakes: Arc<Semaphore>,
        sources: Arc<Sources>,
    ) -> Result<()> {
        while let Some(incoming) = self.endpoint.accept().await {
            let Ok(session) = sessions.clone().try_acquire_owned() else {
                continue;
            };
            let Ok(slot) = handshakes.clone().try_acquire_owned() else {
                continue;
            };
            let Some(handshake) = sources.admit(incoming.remote_address().ip(), slot) else {
                continue;
            };
            let sessions = sessions.clone();
            let quic = self.quic.clone();
            let grant = self.grant.clone();
            tokio::spawn(async move {
                let _session = session;
                let auth = authenticate(incoming, self.expires, grant);
                let Ok(Ok(authenticated)) = timeout(HANDSHAKE, auth).await else {
                    return;
                };
                drop(handshake);
                quic.monitor(
                    authenticated.kind,
                    authenticated.connection.clone(),
                    authenticated.serve(sessions),
                )
                .await;
            });
        }
        Ok(())
    }
}

async fn authenticate(
    incoming: Incoming,
    server_expiry: Instant,
    grant: Option<Grant>,
) -> Result<Session> {
    let connection = incoming.await?;
    let handshake = connection
        .handshake_data()
        .and_then(|data| data.downcast::<HandshakeData>().ok())
        .context("Missing handshake")?;
    let kind = protocols()
        .find(|p| Some(p.alpn()) == handshake.protocol.as_deref())
        .context("Unexpected private QUIC protocol")?;
    let chain = connection
        .peer_identity()
        .and_then(|id| id.downcast::<Vec<CertificateDer<'static>>>().ok())
        .context("Missing device certificate")?;
    let cert = chain.first().context("Empty certificate chain")?;
    let mut expires = deadline(cert)?.min(server_expiry);
    let gateway = if let Some(grant) = grant {
        ensure!(kind == Transport::H3, "privacy gateway requires HTTP/3");
        grant.check(cert)?;
        expires = expires.min(grant.deadline());
        Some(Arc::new(connect_udp::Gateway::new(
            connection.clone(),
            grant,
        )))
    } else {
        None
    };
    ensure!(Instant::now() < expires, "Certificate expired");
    connection.set_receive_window(0u32.into());
    let protocol = timeout_at(expires, authorize(kind, &connection, gateway.is_some())).await??;
    connection.set_receive_window(wire::SESSION_WINDOW.into());
    let streams = wire::STREAMS + u32::from(kind == Transport::Hysteria);
    connection.set_max_concurrent_bi_streams(streams.into());
    Ok(Session {
        kind,
        connection,
        expires,
        protocol,
        gateway,
    })
}

async fn authorize(kind: Transport, connection: &Connection, privacy: bool) -> Result<Protocol> {
    match kind {
        Transport::H3 => {
            let udp = privacy && super::datagram::Service::enabled().is_some();
            let http = h3::server::builder()
                .enable_extended_connect(udp)
                .enable_datagram(udp)
                .max_field_section_size(MAX_HEADER)
                .build(h3_quinn::Connection::new(connection.clone()))
                .await?;
            Ok(Protocol::Http3(Box::new(http)))
        }
        Transport::Tuic | Transport::Tuic4 => {
            let expected = wire::tuic_auth(kind, connection)?;
            let frame = connection
                .accept_uni()
                .await?
                .read_to_end(expected.len())
                .await?;
            ensure!(
                bool::from(frame.ct_eq(&expected)),
                "TUIC authentication denied"
            );
            Ok(Protocol::Tuic(kind))
        }
        Transport::Hysteria => {
            let (mut send, mut recv) = connection.accept_bi().await?;
            let expected = wire::hysteria_hello(None);
            let mut hello = vec![0; expected.len()];
            recv.read_exact(&mut hello).await?;
            let accepted = hello == expected;
            send.write_all(&wire::hysteria_hello(Some(accepted)))
                .await?;
            ensure!(accepted, "Hysteria authentication denied");
            Ok(Protocol::Hysteria {
                _control: (send, recv),
            })
        }
        _ => bail!("Unsupported QUIC protocol"),
    }
}

impl Session {
    async fn accept(&mut self) -> Result<Request> {
        let kind = match &mut self.protocol {
            Protocol::Http3(http) => {
                let request = http.accept().await?.context("HTTP/3 session closed")?;
                return Ok(Request::Http3(Box::new(request), self.gateway.clone()));
            }
            Protocol::Tuic(kind) => *kind,
            Protocol::Hysteria { .. } => Transport::Hysteria,
        };
        let (send, recv) = self.connection.accept_bi().await?;
        Ok(Request::Raw(kind, send, recv))
    }

    async fn serve(mut self, sessions: Arc<Semaphore>) {
        let mut children = JoinSet::new();
        let gateway = self.gateway.clone();
        let end = async {
            match &gateway {
                Some(gateway) => gateway.run().await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(end);
        loop {
            tokio::select! {
                biased;
                _ = sleep_until(self.expires) => {
                    self.connection.close(0u32.into(), b"");
                    return;
                }
                _ = &mut end => {
                    self.connection.close(0u32.into(), b"");
                    return;
                }
                _ = children.join_next(), if !children.is_empty() => continue,
                _ = sleep(PARENT_IDLE), if children.is_empty() => return,
                request = self.accept() => {
                    let Ok(request) = request else { return };
                    let Ok(permit) = sessions.clone().try_acquire_owned() else { continue };
                    if children.len() >= wire::STREAMS as usize { continue; }
                    children.spawn(async move {
                        let _permit = permit;
                        let _ = request.serve(async |target| target.connect().await).await;
                    });
                }
            }
        }
    }
}

impl Request {
    async fn serve(self, dial: impl AsyncFnOnce(Target<'_>) -> io::Result<Upstream>) -> Result<()> {
        match self {
            Self::Raw(kind, mut send, mut recv) => {
                let authority = timeout(HEADER, address(kind, &mut recv)).await?;
                let upstream = async {
                    let target = Target::parse(authority.as_ref().ok()?)?;
                    timeout(DIAL, dial(target)).await.ok()?.ok()
                };
                let stream = tokio::select! {
                    biased;
                    _ = send.stopped() => return Ok(()),
                    stream = upstream => stream,
                };
                let Some(upstream) = stream else {
                    timeout(HEADER, send.write_all(wire::reply(kind, false))).await??;
                    send.finish()?;
                    return Ok(());
                };
                timeout(HEADER, send.write_all(wire::reply(kind, true))).await??;
                Ok(upstream.pipe(join(recv, send)).await?)
            }
            Self::Http3(resolver, gateway) => {
                let (request, mut stream) = timeout(HEADER, resolver.resolve_request()).await??;
                if request.extensions().get::<h3::ext::Protocol>().is_some() {
                    return match gateway {
                        Some(gateway) => gateway.respond(request, stream).await,
                        None => reject(stream, StatusCode::BAD_REQUEST).await,
                    };
                }
                let Some(target) = multiplex::target(&request) else {
                    return reject(stream, StatusCode::BAD_REQUEST).await;
                };
                if gateway.is_some() && matches!(target, Target::Datagram(_)) {
                    return reject(stream, StatusCode::FORBIDDEN).await;
                }
                let watch = gateway.as_ref().map(|g| g.watch_tcp(&stream)).transpose()?;
                let upstream = match timeout(DIAL, dial(target)).await {
                    Ok(Ok(socket)) => socket,
                    Ok(Err(err)) if err.kind() == io::ErrorKind::PermissionDenied => {
                        return reject(stream, StatusCode::FORBIDDEN).await;
                    }
                    _ => return reject(stream, StatusCode::BAD_GATEWAY).await,
                };
                if let Some((_, grant)) = &watch {
                    ensure!(grant.valid(), "authorization expired");
                }
                timeout(HEADER, stream.send_response(Response::new(()))).await??;
                match upstream {
                    Upstream::Tcp(socket) => {
                        relay_http3(stream, watch, socket.into_split()).await?
                    }
                    Upstream::Udp(flow) => {
                        flow.serve_framed_stream(async |socket| {
                            relay_http3(stream, None, tokio::io::split(socket)).await
                        })
                        .await?
                    }
                }
                Ok(())
            }
        }
    }
}

async fn address(
    kind: Transport,
    recv: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<String> {
    let length = if kind == Transport::Hysteria {
        ensure!(recv.read_u8().await? == 0, "Expected TCP request");
        recv.read_u16().await? as usize
    } else {
        let version = if kind == Transport::Tuic { 5 } else { 4 };
        ensure!(
            recv.read_u8().await? == version && recv.read_u8().await? == 1,
            "Expected TUIC CONNECT"
        );
        match recv.read_u8().await? {
            0 => recv.read_u8().await? as usize,
            1 => {
                let ip = Ipv4Addr::from(recv.read_u32().await?);
                return Ok(format!("{ip}:{}", recv.read_u16().await?));
            }
            2 => {
                let ip = std::net::Ipv6Addr::from(recv.read_u128().await?);
                return Ok(format!("[{ip}]:{}", recv.read_u16().await?));
            }
            _ => bail!("Unsupported TUIC address"),
        }
    };
    ensure!((1..=253).contains(&length), "Invalid host length");
    let mut host = vec![0; length];
    recv.read_exact(&mut host).await?;
    Ok(super::host_port(
        std::str::from_utf8(&host)?,
        recv.read_u16().await?,
    ))
}

async fn reject(mut stream: H3Stream, status: StatusCode) -> Result<()> {
    timeout(HEADER, async {
        stream
            .send_response(Response::builder().status(status).body(())?)
            .await?;
        stream.finish().await?;
        Ok(())
    })
    .await?
}

async fn relay_http3(
    stream: H3Stream,
    watch: Option<(masque::Route, &Grant)>,
    (mut reader, mut writer): (
        impl tokio::io::AsyncRead + Unpin,
        impl tokio::io::AsyncWrite + Unpin,
    ),
) -> io::Result<()> {
    let (mut send, mut recv) = stream.split();
    let progress = Notify::new();
    let (mut watch, grant) = watch.unzip();
    let authorize = || {
        if grant.is_some_and(|g| !g.valid()) {
            return Err(io::ErrorKind::PermissionDenied);
        }
        Ok(())
    };
    let mut unexpected_datagram = false;
    let upload = async {
        loop {
            let received = match &mut watch {
                None => recv.recv_data().await,
                Some(route) => tokio::select! {
                    data = recv.recv_data() => data,
                    _ = route.incoming.recv() => {
                        // RFC 9297 §2: ordinary CONNECT has no datagram semantics.
                        unexpected_datagram = true;
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                },
            };
            let Some(mut data) = received.map_err(io::Error::other)? else {
                break;
            };
            while data.has_remaining() {
                authorize()?;
                let n = writer.write(data.chunk()).await?;
                if n == 0 {
                    return Err(io::ErrorKind::WriteZero.into());
                }
                data.advance(n);
                progress.notify_one();
            }
        }
        writer.shutdown().await
    };
    let download = async {
        let mut buffer = super::RelayBuffer::default();
        loop {
            let chunk = buffer.read(&mut reader).await?;
            if chunk.is_empty() {
                return send.finish().await.map_err(io::Error::other);
            }
            authorize()?;
            send.send_data(Bytes::copy_from_slice(chunk))
                .await
                .map_err(io::Error::other)?;
            progress.notify_one();
        }
    };
    let result = with_idle(
        async {
            tokio::try_join!(upload, download)?;
            Ok(())
        },
        &progress,
    )
    .await;
    if unexpected_datagram {
        // A pending h3-quinn read owns the receive half. Drop it and reset the response.
        send.stop_stream(h3::error::Code::H3_DATAGRAM_ERROR);
    }
    result
}

#[cfg(test)]
mod tests;
