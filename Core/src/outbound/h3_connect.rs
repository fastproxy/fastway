use anyhow::{Result, ensure};
use bytes::{Buf, Bytes};
use futures_util::{Sink, sink};
use quinn::{crypto::rustls::HandshakeData, rustls::RootCertStore};
use std::{
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    time::{Instant, timeout},
};
use tokio_util::task::AbortOnDropHandle;
use xray_proxy::outbound::Http2ConnectRequest;
use xray_transport::{DnsResolver, TransportDialer};

use super::{BoxStream, Destination, Node, h2_connect::ConnectRequest, no_transport_options, quic};

mod headers;

pub(crate) struct Client {
    server: quic::Server,
    request: ConnectRequest,
}

impl Client {
    pub(super) fn new(node: &Node) -> Result<Self> {
        Self::with_roots(node, quic::roots())
    }

    fn with_roots(node: &Node, roots: Arc<RootCertStore>) -> Result<Self> {
        ensure!(
            no_transport_options(node)
                && matches!(node.network.as_deref(), None | Some("quic"))
                && !node.disable_sni
                && node.reality_opts.is_none()
                && node.flow.as_deref().is_none_or(str::is_empty)
                && node.client_fingerprint.is_none()
                && node.alpn.as_ref().is_none_or(|alpn| alpn == &["h3"]),
            "HTTP/3 CONNECT requires verified QUIC and h3"
        );
        let mut transport = quic::transport();
        transport.max_idle_timeout(Some(Duration::from_secs(60).try_into()?));
        Ok(Self {
            server: quic::Server::new(node, roots, b"h3", transport)?,
            request: ConnectRequest::new(node)?,
        })
    }

    pub(super) async fn connect(
        &self,
        destination: &Destination,
        dialer: &TransportDialer,
        resolver: &dyn DnsResolver,
    ) -> Result<BoxStream> {
        let request = self.request.encode(destination)?;
        timeout(Duration::from_secs(8), async {
            let connection = self.server.connect(dialer, resolver).await?;
            ensure!(
                connection
                    .handshake_data()
                    .and_then(|d| d.downcast::<HandshakeData>().ok())
                    .is_some_and(|d| d.protocol.as_deref() == Some(b"h3")),
                "proxy did not negotiate HTTP/3"
            );
            Session::new(connection)
                .await?
                .open(&self.request, request)
                .await
        })
        .await?
    }
}

type Sender = h3::client::SendRequest<headers::Connect<h3_quinn::OpenStreams>, Bytes>;

pub(super) struct Session {
    connection: quinn::Connection,
    driver: AbortOnDropHandle<()>,
    activity: Activity,
    retired: AtomicBool,
    sender: tokio::sync::Mutex<Sender>,
    pending: headers::Pending,
}

struct Activity {
    started: Instant,
    last_second: AtomicU64,
}

impl Activity {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            last_second: AtomicU64::new(0),
        }
    }

    fn record(&self) {
        let now = self.started.elapsed().as_secs();
        if now > self.last_second.load(Ordering::Relaxed) {
            self.last_second.fetch_max(now, Ordering::Relaxed);
        }
    }

    fn idle(&self) -> Duration {
        self.started.elapsed().saturating_sub(Duration::from_secs(
            self.last_second.load(Ordering::Relaxed),
        ))
    }
}

struct PendingRequest<'a>(&'a headers::Pending);

impl Drop for PendingRequest<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().take();
    }
}

impl Session {
    pub(super) async fn new(connection: quinn::Connection) -> Result<Arc<Self>> {
        let pending = headers::Pending::default();
        let adapter = headers::Connect::new(connection.clone(), pending.clone());
        let (mut driver, sender) = h3::client::builder()
            .send_grease(false)
            .max_field_section_size(32 * 1024)
            .build(adapter)
            .await?;
        let driver = AbortOnDropHandle::new(tokio::spawn(async move {
            driver.wait_idle().await;
        }));
        Ok(Arc::new(Self {
            connection,
            driver,
            activity: Activity::new(),
            retired: AtomicBool::new(false),
            sender: tokio::sync::Mutex::new(sender),
            pending,
        }))
    }

    pub(super) fn reusable(&self, idle_limit: Duration) -> bool {
        !self.driver.is_finished()
            && !self.retired.load(Ordering::Acquire)
            && self.activity.idle() < idle_limit
    }

    pub(super) fn retire(&self) {
        self.retired.store(true, Ordering::Release);
    }

    async fn send_connect(
        &self,
        request: &Http2ConnectRequest,
    ) -> Result<h3::client::RequestStream<headers::Stream, Bytes>> {
        let http = ConnectRequest::http(request)?.body(())?;
        let opening = headers::Stream::new(&self.connection, request).await?;
        let mut sender = self.sender.lock().await;
        *self.pending.lock().unwrap() = Some(opening);
        let _request = PendingRequest(&self.pending);
        Ok(sender.send_request(http).await?)
    }

    pub(super) async fn open(
        self: &Arc<Self>,
        policy: &ConnectRequest,
        request: Http2ConnectRequest,
    ) -> Result<BoxStream> {
        let mut stream = self.send_connect(&request).await?;
        let response = stream.recv_response().await?;
        policy.check(&response)?;
        self.activity.record();
        let (send, recv) = stream.split();
        let upload = sink::unfold(send, |mut send, data| async move {
            match data {
                Some(data) => send.send_data(data).await,
                None => send.finish().await,
            }
            .map_err(io::Error::other)?;
            Ok::<_, io::Error>(send)
        });
        Ok(policy.tunnel(Box::new(Tunnel {
            session: self.clone(),
            recv,
            buffer: Bytes::new(),
            upload: Box::pin(upload),
            closed: false,
            eof: false,
        })))
    }
}

struct Tunnel {
    session: Arc<Session>,
    recv: h3::client::RequestStream<headers::Receive, Bytes>,
    buffer: Bytes,
    upload: Pin<Box<dyn Sink<Option<Bytes>, Error = io::Error> + Send>>,
    closed: bool,
    eof: bool,
}

impl Tunnel {
    fn advance_upload_without_waiting(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        match self.upload.as_mut().poll_flush(cx) {
            Poll::Ready(result) => result,
            Poll::Pending => Ok(()),
        }
    }
}

impl AsyncRead for Tunnel {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.eof || buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        self.advance_upload_without_waiting(cx)?;
        if self.buffer.is_empty() {
            let Some(mut data) = ready!(self.recv.poll_recv_data(cx)).map_err(io::Error::other)?
            else {
                self.eof = true;
                return Poll::Ready(Ok(()));
            };
            self.buffer = data.copy_to_bytes(data.remaining());
            if self.buffer.is_empty() {
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
        }
        let take = self.buffer.len().min(buf.remaining());
        buf.put_slice(&self.buffer.split_to(take));
        self.session.activity.record();
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Tunnel {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.closed {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        ready!(self.upload.as_mut().poll_ready(cx))?;
        let len = buf.len().min(32 * 1024);
        self.upload
            .as_mut()
            .start_send(Some(Bytes::copy_from_slice(&buf[..len])))?;
        self.advance_upload_without_waiting(cx)?;
        self.session.activity.record();
        Poll::Ready(Ok(len))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.upload.as_mut().poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if !self.closed {
            ready!(self.upload.as_mut().poll_ready(cx))?;
            self.upload.as_mut().start_send(None)?;
            self.closed = true;
        }
        self.poll_flush(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbound::Connector;
    use anyhow::Context;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use xray_transport::SystemDnsResolver;

    fn fixture(port: u16, kind: &str) -> Node {
        serde_json::from_value(json!({
            "name":"test","type":kind,"port":port,"server":"127.0.0.1","sni":"certificate.test",
            "username":"test","password":"pass","h3":kind=="trust-tunnel"
        }))
        .unwrap()
    }

    #[test]
    fn refuses_insecure_or_incomplete_profiles() {
        for kind in ["trust-tunnel", "masque"] {
            let mut node = fixture(443, kind);
            assert!(matches!(
                Connector::from_node(&node),
                Ok(Connector::H3Connect(_))
            ));
            node.alpn = Some(vec!["h2".into()]);
            assert!(Connector::from_node(&node).is_err());
            node.alpn = None;
            node.skip_cert_verify = true;
            assert!(Connector::from_node(&node).is_err());
            node.skip_cert_verify = false;
            node.password = None;
            assert!(Connector::from_node(&node).is_err());
            node.username = None;
            assert_eq!(Connector::from_node(&node).is_ok(), kind == "masque");
            if kind == "trust-tunnel" {
                node.h3 = false;
                assert!(Connector::from_node(&node).is_err());
            }
        }
    }

    #[tokio::test]
    async fn verifies_tls_and_requires_h3() -> Result<()> {
        for (alpn, name) in [(&b"h2"[..], "certificate.test"), (b"h3", "wrong.test")] {
            let (endpoint, roots) = quic::test_server(&[alpn])?;
            let mut node = fixture(endpoint.local_addr()?.port(), "masque");
            node.servername = Some(name.into());
            let client = Client::with_roots(&node, roots)?;
            let target = Destination::new("target.test", 443)?;
            let dialer = TransportDialer::system()?;
            let (result, accepted) = timeout(Duration::from_secs(5), async {
                tokio::join!(
                    client.connect(&target, &dialer, &SystemDnsResolver),
                    async { endpoint.accept().await.unwrap().await }
                )
            })
            .await?;
            assert!(result.is_err());
            assert!(accepted.is_err());
        }
        Ok(())
    }

    #[tokio::test]
    async fn authority_only_connect_authenticates_and_preserves_both_half_closes() -> Result<()> {
        for (kind, status, anonymous) in [
            ("masque", 200, true),
            ("masque", 200, false),
            ("trust-tunnel", 200, false),
            ("trust-tunnel", 407, false),
        ] {
            let (endpoint, roots) = quic::test_server(&[b"h3"])?;
            let mut node = fixture(endpoint.local_addr()?.port(), kind);
            if anonymous {
                node.username = None;
                node.password = None;
            }
            let client = Client::with_roots(&node, roots)?;
            let payload: Vec<_> = (0..100_003).map(|i| (i % 251) as u8).collect();
            let server = async {
                let connection = endpoint
                    .accept()
                    .await
                    .context("missing QUIC connection")?
                    .await?;
                let mut server = h3::server::Connection::<_, Bytes>::new(
                    h3_quinn::Connection::new(connection.clone()),
                )
                .await?;
                let (request, mut stream) = server
                    .accept()
                    .await?
                    .context("missing CONNECT")?
                    .resolve_request()
                    .await?;
                assert_eq!(request.method(), http::Method::CONNECT);
                assert_eq!(request.uri().authority().unwrap(), "[2001:db8::1]:8443");
                assert!(request.uri().scheme().is_none());
                assert!(request.uri().path_and_query().is_none());
                assert!(request.extensions().get::<h3::ext::Protocol>().is_none());
                if kind == "trust-tunnel" {
                    assert!(
                        request.headers()["user-agent"]
                            .to_str()?
                            .ends_with(" Fastway")
                    );
                }
                if anonymous {
                    assert!(!request.headers().contains_key("proxy-authorization"));
                } else {
                    assert_eq!(
                        request.headers()["proxy-authorization"],
                        "Basic dGVzdDpwYXNz"
                    );
                }
                stream
                    .send_response(http::Response::builder().status(status).body(())?)
                    .await?;
                if status == 200 {
                    if anonymous {
                        stream.send_data(Bytes::copy_from_slice(&payload)).await?;
                        stream.finish().await?;
                    }
                    let mut received = Vec::new();
                    while let Some(mut chunk) = stream.recv_data().await? {
                        received.extend_from_slice(&chunk.copy_to_bytes(chunk.remaining()));
                    }
                    assert!(received == payload);
                    if !anonymous {
                        stream.send_data(Bytes::from(received)).await?;
                        stream.finish().await?;
                    }
                }
                connection.closed().await;
                Ok::<_, anyhow::Error>(())
            };
            let run = async {
                let target = Destination::new("2001:db8::1", 8443)?;
                let result = client
                    .connect(&target, &TransportDialer::system()?, &SystemDnsResolver)
                    .await;
                if status != 200 {
                    ensure!(result.is_err(), "proxy denial accepted");
                } else {
                    let mut stream = result?;
                    let mut response = Vec::new();
                    if anonymous {
                        stream.read_to_end(&mut response).await?;
                    }
                    stream.write_all(&payload).await?;
                    stream.shutdown().await?;
                    if !anonymous {
                        stream.read_to_end(&mut response).await?;
                    }
                    assert!(response == payload);
                }
                Ok::<_, anyhow::Error>(())
            };
            timeout(Duration::from_secs(5), async {
                tokio::try_join!(run, server)
            })
            .await??;
        }
        Ok(())
    }
}
