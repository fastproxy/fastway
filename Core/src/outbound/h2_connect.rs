use std::{net::SocketAddr, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use bytes::Bytes;
use http_body_util::Empty;
use hyper::client::conn::http2;
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::timeout,
};
use tokio_util::task::AbortOnDropHandle;
use xray_proxy::outbound::{Http2ConnectRequest, HttpAccount, encode_http2_connect_request};
use xray_transport::{
    ConnectorConfig, DnsResolver, TlsClientConfig, TransportDialer, validate_tls_server_name,
};

use crate::private_transport::Transport;

use super::{BoxStream, Destination, Node, SessionStream, naive, raw_tcp};

enum Protocol {
    Connect,
    TrustTunnel,
    Naive,
}

pub(super) struct ConnectRequest {
    account: Option<HttpAccount>,
    protocol: Protocol,
    paired: bool,
}

impl ConnectRequest {
    pub(super) fn new(node: &Node) -> Result<Self> {
        let protocol = match node.kind.as_str() {
            "trust-tunnel" => Protocol::TrustTunnel,
            "naive" => Protocol::Naive,
            _ => Protocol::Connect,
        };
        let anonymous = matches!(protocol, Protocol::Connect);
        let account = match (&node.username, &node.password) {
            (Some(user), Some(pass)) if anonymous || !pass.is_empty() => {
                Some(HttpAccount::new(user, pass).context("invalid CONNECT credentials")?)
            }
            (None, None) if anonymous => None,
            _ => bail!("CONNECT requires both username and password"),
        };
        Ok(Self {
            account,
            protocol,
            paired: false,
        })
    }

    pub(super) fn paired(kind: Transport, password: &str) -> Result<Self> {
        let protocol = match kind {
            Transport::Naive => Protocol::Naive,
            Transport::TrustTunnel => Protocol::TrustTunnel,
            _ => bail!("invalid paired HTTP transport"),
        };
        let account =
            HttpAccount::new(kind.id(), password).context("invalid CONNECT credentials")?;
        Ok(Self {
            account: Some(account),
            protocol,
            paired: true,
        })
    }

    pub(super) async fn open_h2(
        &self,
        tls: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
        request: &Http2ConnectRequest,
    ) -> Result<BoxStream> {
        let (mut sender, driver) = http2::Builder::new(TokioExecutor::new())
            .max_header_list_size(32 * 1024)
            .max_concurrent_streams(0)
            .handshake(TokioIo::new(tls))
            .await?;
        let driver = AbortOnDropHandle::new(tokio::spawn(driver));
        let http = Self::http(request)?.body(Empty::<Bytes>::new())?;
        let response = sender.send_request(http).await?;
        self.check(&response)?;
        let stream = hyper::upgrade::on(response).await?;
        Ok(self.tunnel(Box::new(SessionStream {
            inner: TokioIo::new(stream),
            _session: (driver, sender),
        })))
    }

    pub(super) fn encode(&self, destination: &Destination) -> Result<Http2ConnectRequest> {
        let padding;
        let headers: &[(&str, &str)] = match self.protocol {
            Protocol::Connect => &[],
            Protocol::Naive => {
                padding = naive::header();
                &[("padding", &padding)]
            }
            Protocol::TrustTunnel => {
                #[cfg(target_os = "macos")]
                let platform = "macOS Fastway";
                #[cfg(not(target_os = "macos"))]
                let platform = "Linux Fastway";
                &[("user-agent", platform)]
            }
        };
        Ok(encode_http2_connect_request(
            &destination.xray_target(),
            self.account.as_ref(),
            headers,
        )?)
    }

    pub(super) fn http(request: &Http2ConnectRequest) -> Result<http::request::Builder> {
        let mut builder = http::Request::builder().method(http::Method::CONNECT).uri(
            http::Uri::builder()
                .authority(request.authority())
                .build()?,
        );
        for (key, value) in request.fields() {
            let mut value = http::HeaderValue::from_str(value)?;
            value.set_sensitive(key == "proxy-authorization");
            builder = builder.header(key, value);
        }
        Ok(builder)
    }

    pub(super) fn check<B>(&self, response: &http::Response<B>) -> Result<()> {
        ensure!(response.status() == http::StatusCode::OK, "CONNECT denied");
        let padded = matches!(self.protocol, Protocol::Naive);
        if self.paired {
            let headers = response.headers();
            ensure!(
                headers.get_all("padding").iter().count() == usize::from(padded)
                    && !headers.contains_key("padding-type-reply"),
                "unexpected private CONNECT framing"
            );
        }
        if padded {
            ensure!(
                response
                    .headers()
                    .get("padding")
                    .is_some_and(|v| !v.is_empty()),
                "missing NaiveProxy padding"
            );
        }
        Ok(())
    }

    pub(super) fn tunnel(&self, stream: BoxStream) -> BoxStream {
        match self.protocol {
            Protocol::Naive => naive::tunnel(stream),
            _ => stream,
        }
    }
}

pub(crate) struct Client {
    endpoint: Destination,
    tls: ConnectorConfig,
    request: ConnectRequest,
}

impl Client {
    pub(super) fn new(node: &Node) -> Result<Self> {
        ensure!(
            raw_tcp(node)
                && !node.skip_cert_verify
                && !node.disable_sni
                && node.reality_opts.is_none()
                && node.flow.as_deref().is_none_or(str::is_empty)
                && node.client_fingerprint.is_none()
                && node.alpn.as_ref().is_none_or(|alpn| alpn == &["h2"]),
            "H2 CONNECT requires verified TLS and HTTP/2"
        );
        let endpoint = Destination::new(&node.server, node.port)?;
        let server_name = node
            .servername
            .clone()
            .unwrap_or_else(|| endpoint.host.clone());
        validate_tls_server_name(&server_name)?;
        Ok(Self {
            endpoint,
            tls: ConnectorConfig::Tls(TlsClientConfig {
                server_name,
                allow_insecure: false,
                pinned_peer_cert_sha256: Vec::new(),
                verify_peer_cert_by_name: Vec::new(),
                alpn: vec!["h2".into()],
                fingerprint: None,
            }),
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
            let candidates = match self.endpoint.ip {
                Some(ip) => vec![SocketAddr::new(ip, self.endpoint.port)],
                None => resolver
                    .resolve_all(&self.endpoint.host, self.endpoint.port)
                    .await?
                    .socket_addrs()
                    .to_vec(),
            };
            // Only Xray's raw TLS transport reports the negotiated ALPN.
            let mut tls = dialer
                .connect_resolved(
                    &self.tls,
                    &self.endpoint.xray_target(),
                    &candidates,
                    Some(&Default::default()),
                )
                .await?;
            ensure!(
                tls.negotiated_alpn() == Some(b"h2"),
                "proxy did not negotiate HTTP/2"
            );
            tls.release_record_alignment();
            self.request.open_h2(tls, &request).await
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbound::Connector;
    use bytes::Bytes;
    use quinn::rustls::{ClientConfig, RootCertStore, crypto::ring};
    use rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer};
    use serde_json::{Value, json};
    use std::{io, sync::Arc};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    use tokio_rustls::TlsAcceptor;
    use xray_transport::{SystemDnsResolver, TlsConnector};

    fn fixture(port: u16) -> Value {
        json!({"name":"local","type":"h2-connect","server":"127.0.0.1","port":port,
            "sni":"proxy.test","username":"test","password":"pass"})
    }

    #[test]
    fn refuses_incomplete_auth_and_incompatible_tls_or_transports() -> Result<()> {
        for (field, value) in [
            ("username", json!(null)),
            ("password", json!(null)),
            ("username", json!("bad:name")),
            ("password", json!("bad\nvalue")),
            ("alpn", json!(["http/1.1"])),
            ("skip-cert-verify", json!(true)),
            ("network", json!("ws")),
            ("sni", json!("invalid name")),
            ("reality-opts", json!({"public-key":"test"})),
        ] {
            let mut options = fixture(443);
            options[field] = value;
            let node = serde_json::from_value(options)?;
            assert!(Connector::from_node(&node).is_err(), "{field}");
        }
        Ok(())
    }

    fn tls(advertise_h2: bool) -> Result<(TlsAcceptor, Arc<TransportDialer>)> {
        let identity = rcgen::generate_simple_self_signed(vec!["proxy.test".into()])?;
        let cert = identity.cert.der().clone();
        let key = PrivatePkcs8KeyDer::from(identity.signing_key.serialize_der());
        let provider = Arc::new(ring::default_provider());
        let mut server =
            ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()?
                .with_no_client_auth()
                .with_single_cert(vec![cert.clone()], key.into())?;
        if advertise_h2 {
            server.alpn_protocols = vec![b"h2".to_vec()];
        }
        let mut roots = RootCertStore::empty();
        roots.add(cert)?;
        let mut client = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
        client.alpn_protocols = vec![b"h2".to_vec()];
        let dialer = TransportDialer::with_tls_connector(TlsConnector::with_pinned_client_config(
            Arc::new(client),
        ));
        Ok((TlsAcceptor::from(Arc::new(server)), Arc::new(dialer)))
    }

    #[tokio::test]
    async fn authenticated_connect_carries_bytes_and_rejects_denials() -> Result<()> {
        for (kind, status, padding) in [
            ("h2-connect", 200, false),
            ("trust-tunnel", 200, false),
            ("trust-tunnel", 407, false),
            ("naive", 200, true),
            ("naive", 407, true),
            ("naive", 200, false),
        ] {
            let accepted = status == 200 && (kind != "naive" || padding);
            let (acceptor, dialer) = tls(true)?;
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let mut config = fixture(listener.local_addr()?.port());
            config["type"] = json!(kind);
            let node = serde_json::from_value(config)?;
            let connector = Connector::from_node(&node)?;
            let client = async {
                let dest = Destination::new("target.test", 443)?;
                let stream = connector.connect(&dest, &dialer, &SystemDnsResolver).await;
                if !accepted {
                    ensure!(stream.is_err(), "unexpected CONNECT success");
                    return Ok::<_, anyhow::Error>(());
                }
                let mut stream = stream?;
                stream.write_all(b"ping").await?;
                stream.flush().await?;
                let mut reply = [0; 4];
                stream.read_exact(&mut reply).await?;
                assert_eq!(&reply, b"pong");
                Ok(())
            };
            let server = async {
                let socket = acceptor.accept(listener.accept().await?.0).await?;
                assert_eq!(socket.get_ref().1.server_name(), Some("proxy.test"));
                let mut conn = h2::server::handshake(socket).await?;
                let (request, mut reply) = conn.accept().await.context("missing CONNECT")??;
                assert_eq!(request.method(), http::Method::CONNECT);
                if kind == "trust-tunnel" {
                    assert!(
                        request.headers()["user-agent"]
                            .to_str()?
                            .ends_with(" Fastway")
                    );
                }
                assert_eq!(request.uri().authority().unwrap(), "target.test:443");
                assert_eq!(
                    request.headers()[http::header::PROXY_AUTHORIZATION],
                    "Basic dGVzdDpwYXNz"
                );
                assert_eq!(request.headers().contains_key("padding"), kind == "naive");
                let mut response = http::Response::builder().status(status);
                if padding {
                    response = response.header("padding", "example");
                }
                let mut output = reply.send_response(response.body(())?, !accepted)?;
                let driver = tokio::spawn(async move { while conn.accept().await.is_some() {} });
                let mut body = request.into_body();
                if accepted {
                    let mut data = Vec::new();
                    while data.len() < if padding { 7 } else { 4 } {
                        data.extend_from_slice(&body.data().await.context("missing data")??);
                    }
                    if padding {
                        assert_eq!(&data[..2], &[0, 4]);
                        assert_eq!(&data[3..7], b"ping");
                        output.send_data(Bytes::from_static(b"\x00\x04\x02pong00"), true)?;
                    } else {
                        assert_eq!(data, b"ping");
                        output.send_data(Bytes::from_static(b"pong"), true)?;
                    }
                } else {
                    assert!(!matches!(body.data().await, Some(Ok(bytes)) if !bytes.is_empty()));
                }
                driver.await?;
                Ok::<_, anyhow::Error>(())
            };
            timeout(Duration::from_secs(5), async {
                tokio::try_join!(client, server)
            })
            .await??;
        }
        Ok(())
    }

    #[tokio::test]
    async fn offers_only_h2_and_rejects_an_untrusted_proxy() -> Result<()> {
        let (acceptor, _) = tls(true)?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let node = serde_json::from_value(fixture(listener.local_addr()?.port()))?;
        let connector = Connector::from_node(&node)?;
        let destination = Destination::new("target.test", 443)?;
        let dialer = Arc::new(TransportDialer::system()?);
        let client = connector.connect(&destination, &dialer, &SystemDnsResolver);
        let server = async {
            let (socket, _) = listener.accept().await?;
            let accepted =
                tokio_rustls::LazyConfigAcceptor::new(Default::default(), socket).await?;
            let hello = accepted.client_hello();
            assert_eq!(hello.server_name(), Some("proxy.test"));
            assert_eq!(hello.alpn().unwrap().collect::<Vec<_>>(), [b"h2"]);
            ensure!(
                accepted
                    .into_stream(acceptor.config().clone())
                    .await
                    .is_err(),
                "untrusted certificate accepted"
            );
            Ok::<_, anyhow::Error>(())
        };
        let (result, server) = timeout(Duration::from_secs(5), async {
            tokio::join!(client, server)
        })
        .await?;
        server?;
        assert!(result.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn missing_alpn_never_sends_connect_or_credentials() -> Result<()> {
        let (acceptor, dialer) = tls(false)?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let node = serde_json::from_value(fixture(listener.local_addr()?.port()))?;
        let connector = Connector::from_node(&node)?;
        let destination = Destination::new("target.test", 443)?;
        let client = connector.connect(&destination, &dialer, &SystemDnsResolver);
        let server = async {
            let mut socket = acceptor.accept(listener.accept().await?.0).await?;
            assert!(socket.get_ref().1.alpn_protocol().is_none());
            match socket.read(&mut [0; 1]).await {
                Ok(0) => Ok(()),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
                    ) =>
                {
                    Ok(())
                }
                other => bail!("expected TLS closure without CONNECT, got {other:?}"),
            }
        };
        let (result, server) = timeout(Duration::from_secs(5), async {
            tokio::join!(client, server)
        })
        .await?;
        server?;
        assert!(result.is_err());
        Ok(())
    }
}
