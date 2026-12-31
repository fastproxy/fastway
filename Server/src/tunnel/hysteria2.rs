use std::{
    io::{self, ErrorKind},
    net::UdpSocket,
    sync::Arc,
};

use anyhow::{Context, Result, bail, ensure};
use bytes::Bytes;
use http::{Method, Request, Response, StatusCode, header};
use quinn::{
    Connection, Endpoint, Incoming, RecvStream, SendStream, ServerConfig,
    crypto::rustls::{HandshakeData, QuicServerConfig},
};
use rustls::pki_types::CertificateDer;
use tokio::{
    io::{AsyncRead, AsyncReadExt, join},
    sync::Semaphore,
    task::JoinSet,
    time::{Instant, sleep, sleep_until, timeout, timeout_at},
};

use super::{DIAL, HEADER, IDLE, MAX_HEADER, PARENT_IDLE, Target, Upstream};
use crate::quic::Quic;
use crate::{HANDSHAKE, Identity, admission::Sources, tls_config};

const STREAMS: u32 = 64;
const AUTH_WINDOW: u32 = 64 * 1024;
const SESSION_WINDOW: u32 = 4 * 1024 * 1024;
const TCP_REQUEST: u64 = 0x401;
const MAX_ADDRESS: u64 = 2048;
const MAX_PADDING: u64 = 4096;

pub struct Listener {
    quic: Quic,
    endpoint: Endpoint,
    expires: Instant,
}

struct Session {
    connection: Connection,
    expires: Instant,
    // Dropping HTTP/3 closes the connection that owns the raw TCP streams.
    _http: h3::server::Connection<h3_quinn::Connection, Bytes>,
}

pub(crate) fn deadline(cert: &CertificateDer<'_>) -> Result<Instant> {
    let (_, cert) = x509_parser::parse_x509_certificate(cert)
        .map_err(|_| anyhow::anyhow!("Invalid certificate"))?;
    let remaining = cert
        .validity()
        .time_to_expiration()
        .context("Certificate outside validity period")?;
    Instant::now()
        .checked_add(remaining.try_into()?)
        .context("Invalid certificate expiry")
}

impl Listener {
    pub fn bind(socket: UdpSocket, identity: Identity, quic: Quic) -> Result<Self> {
        let expires = deadline(&identity.cert)?;
        let mut tls = tls_config(identity).context("Cannot load server credentials")?;
        tls.alpn_protocols = vec![b"h3".to_vec()];
        tls.max_early_data_size = 0;
        let mut transport = quic.transport();
        transport
            .max_concurrent_bidi_streams(1u32.into())
            .max_concurrent_uni_streams(4u32.into())
            .stream_receive_window((1024u32 * 1024).into())
            .receive_window(AUTH_WINDOW.into())
            .send_window(SESSION_WINDOW.into())
            .max_idle_timeout(Some(IDLE.try_into()?))
            .datagram_receive_buffer_size(Some(16 * 1024));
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
            tokio::spawn(async move {
                let _session = session;
                let auth = authenticate(incoming, self.expires);
                let Ok(Ok(authenticated)) = timeout(HANDSHAKE, auth).await else {
                    return;
                };
                drop(handshake);
                quic.monitor(
                    crate::private_transport::Transport::Hy2,
                    authenticated.connection.clone(),
                    authenticated.serve(sessions),
                )
                .await;
            });
        }
        Ok(())
    }
}

fn auth_request(request: &Request<()>) -> bool {
    let headers = request.headers();
    let mut markers = headers.get_all("hysteria-auth").iter();
    request.method() == Method::POST
        && request.uri() == "https://hysteria/auth"
        && markers.next().is_some_and(|value| value == "fastway-mtls")
        && markers.next().is_none()
        && !headers.contains_key(header::TRANSFER_ENCODING)
        && headers
            .get_all(header::CONTENT_LENGTH)
            .iter()
            .all(|length| length == "0")
}

async fn authenticate(incoming: Incoming, server_expiry: Instant) -> Result<Session> {
    let connection = incoming.await?;
    let handshake = connection
        .handshake_data()
        .and_then(|data| data.downcast::<HandshakeData>().ok())
        .context("Missing handshake")?;
    ensure!(handshake.protocol.as_deref() == Some(b"h3"), "Expected h3");
    let chain = connection
        .peer_identity()
        .and_then(|identity| identity.downcast::<Vec<CertificateDer<'static>>>().ok())
        .context("Missing device certificate")?;
    let expires = deadline(chain.first().context("Empty certificate chain")?)?.min(server_expiry);
    ensure!(Instant::now() < expires, "Certificate expired");
    // Bound incomplete HTTP/3 frames by withholding new credit until auth succeeds.
    connection.set_receive_window(0u32.into());
    let http = timeout_at(expires, authorize(&connection)).await??;
    connection.set_receive_window(SESSION_WINDOW.into());
    connection.set_max_concurrent_bi_streams(STREAMS.into());
    Ok(Session {
        connection,
        expires,
        _http: http,
    })
}

async fn authorize(
    connection: &Connection,
) -> Result<h3::server::Connection<h3_quinn::Connection, Bytes>> {
    let mut http = h3::server::builder()
        .max_field_section_size(MAX_HEADER)
        .build(h3_quinn::Connection::new(connection.clone()))
        .await?;
    let (request, mut reply) = http
        .accept()
        .await?
        .context("Missing authentication")?
        .resolve_request()
        .await?;
    if !auth_request(&request)
        || reply.recv_data().await?.is_some()
        || reply.recv_trailers().await?.is_some()
    {
        reply
            .send_response(Response::builder().status(StatusCode::FORBIDDEN).body(())?)
            .await?;
        reply.finish().await?;
        // Let the peer read the denial within the handshake deadline.
        tokio::select! {
            _ = connection.closed() => (),
            _ = connection.accept_bi() => (),
        }
        bail!("Authentication denied");
    }
    reply
        .send_response(
            Response::builder()
                .status(233)
                .header("hysteria-udp", "false")
                .header("hysteria-cc-rx", "0")
                .body(())?,
        )
        .await?;
    reply.finish().await?;
    Ok(http)
}

impl Session {
    async fn serve(self, sessions: Arc<Semaphore>) {
        let mut children = JoinSet::new();
        loop {
            tokio::select! {
                biased;
                _ = sleep_until(self.expires) => return,
                _ = children.join_next(), if !children.is_empty() => continue,
                _ = sleep(PARENT_IDLE), if children.is_empty() => return,
                incoming = self.connection.accept_bi() => {
                    let Ok((mut send, recv)) = incoming else { return };
                    let Ok(permit) = sessions.clone().try_acquire_owned() else {
                        let _ = send.reset(1u32.into());
                        continue;
                    };
                    if children.len() >= STREAMS as usize {
                        let _ = send.reset(1u32.into());
                        continue;
                    }
                    children.spawn(async move {
                        let _permit = permit;
                        let _ = stream(send, recv, async |target| target.connect().await).await;
                    });
                }
            }
        }
    }
}

pub(super) async fn varint(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<u64> {
    let first = reader.read_u8().await?;
    let width = 1usize << (first >> 6);
    let mut bytes = [0; 8];
    bytes[8 - width] = first & 0x3f;
    reader.read_exact(&mut bytes[9 - width..]).await?;
    Ok(u64::from_be_bytes(bytes))
}

async fn address(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<String> {
    if varint(reader).await? != TCP_REQUEST {
        return Err(ErrorKind::InvalidData.into());
    }
    let length = varint(reader).await?;
    if !(1..=MAX_ADDRESS).contains(&length) {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; length as usize];
    reader.read_exact(&mut bytes).await?;
    let padding = varint(reader).await?;
    if padding > MAX_PADDING {
        return Err(ErrorKind::InvalidData.into());
    }
    reader
        .read_exact(&mut [0; MAX_PADDING as usize][..padding as usize])
        .await?;
    String::from_utf8(bytes).map_err(|_| ErrorKind::InvalidData.into())
}

async fn stream(
    mut send: SendStream,
    mut recv: RecvStream,
    dial: impl AsyncFnOnce(Target<'_>) -> io::Result<Upstream>,
) -> Result<()> {
    let address = timeout(HEADER, address(&mut recv)).await?;
    let Some(target) = address.as_deref().ok().and_then(Target::parse) else {
        return deny(send).await;
    };
    let dial = tokio::select! {
        biased;
        _ = send.stopped() => return Ok(()),
        result = timeout(DIAL, dial(target)) => result,
    };
    let Ok(Ok(upstream)) = dial else {
        return deny(send).await;
    };
    timeout(HEADER, send.write_all(&[0, 0, 0])).await??;
    Ok(upstream.pipe(join(recv, send)).await?)
}

async fn deny(mut send: SendStream) -> Result<()> {
    timeout(HEADER, send.write_all(&[1, 0, 0])).await??;
    send.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests;
