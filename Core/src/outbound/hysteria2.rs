use super::*;

pub(super) fn definition(node: &Node) -> Result<Value> {
    ensure!(
        !node.skip_cert_verify
            && node.reality_opts.is_none()
            && node.client_fingerprint.is_none()
            && node.alpn.as_ref().is_none_or(|alpn| alpn == &["h3"]),
        "Hysteria 2 requires verified TLS with ALPN h3"
    );
    ensure!(
        matches!(
            node.network.as_deref(),
            None | Some("udp" | "quic" | "hysteria2")
        ),
        "unsupported Hysteria 2 transport"
    );
    let password = node
        .password
        .as_deref()
        .context("Hysteria 2 password is missing")?;
    let server_name = node.servername.as_ref().unwrap_or(&node.server);
    xray_transport::validate_tls_server_name(server_name)?;
    let mut masks = Vec::new();
    match (node.obfs.as_deref(), node.obfs_password.as_deref()) {
        (None, None) => {}
        (Some(mode @ ("salamander" | "gecko")), Some(password)) => {
            let mut mask = json!({"type":"salamander", "settings":{"password":password}});
            if mode == "gecko" {
                mask["settings"]["packetSize"] = json!("512-1200");
            }
            masks.push(mask);
        }
        _ => bail!("unsupported Hysteria 2 obfuscation"),
    }
    if let Some(ports) = &node.ports {
        ensure!(
            !ports.split(',').any(|part| part.trim().is_empty()),
            "empty Hysteria 2 hop port"
        );
        masks.push(json!({"type":"udphop", "settings":{
            "mode":"intervalLocal,intervalRemote", "remotePorts":ports,
            "interval":node.hop_interval.as_deref().unwrap_or("30")
        }}));
    } else {
        ensure!(node.hop_interval.is_none(), "hop interval without ports");
    }
    let mut quic = json!({});
    for (key, rate) in [("brutalUp", &node.up), ("brutalDown", &node.down)] {
        if let Some(rate) = rate {
            let rate = rate.trim();
            ensure!(!rate.is_empty(), "empty Hysteria 2 bandwidth");
            quic[key] = if rate.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
                json!(format!("{rate} mbps"))
            } else {
                json!(rate)
            };
        }
    }
    Ok(json!({
        "tag":"node", "protocol":"hysteria",
        "settings":{"version":2,"address":node.server,"port":node.port},
        "streamSettings":{
            "network":"hysteria","security":"tls",
            "tlsSettings":{"serverName":server_name,"alpn":["h3"]},
            "hysteriaSettings":{"version":2,"auth":password},
            "finalmask":{"udp":masks,"quicParams":quic}
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use quinn::{Endpoint, crypto::rustls::QuicServerConfig, rustls};
    use std::net::SocketAddr;
    use tokio::io::AsyncReadExt;
    use xray_proxy::hysteria::{WireError, decode_tcp_request};
    use xray_transport::{SocketHandle, SocketProtector, TlsConnector, TransportError};

    fn node(port: u16, options: Value) -> Result<Node> {
        let mut fields = json!({
            "name":"test","type":"hysteria2","server":"edge.test","port":port,
            "sni":"cert.test","password":"loopback","alpn":["h3"]
        });
        fields
            .as_object_mut()
            .unwrap()
            .extend(options.as_object().unwrap().clone());
        Ok(serde_json::from_value(fields)?)
    }

    #[test]
    fn validates_credentials_tls_and_udp_masks() -> Result<()> {
        Connector::from_node(&node(443, json!({}))?)?;
        Connector::from_node(&node(
            443,
            json!({
                "obfs":"salamander","obfs-password":"mask","ports":"443,444-450"
            }),
        )?)?;
        for invalid in [
            json!({"password":null}),
            json!({"password":""}),
            json!({"password":"bad\r\nvalue"}),
            json!({"sni":"bad name"}),
            json!({"skip-cert-verify":true}),
            json!({"alpn":["http/1.1"]}),
            json!({"network":"ws"}),
            json!({"obfs":"unknown","obfs-password":"test"}),
            json!({"obfs":"salamander"}),
            json!({"obfs":"salamander","obfs-password":"x"}),
            json!({"obfs-password":"unused"}),
            json!({"ports":""}),
            json!({"ports":"443,,444"}),
            json!({"ports":"200-100"}),
            json!({"ports":"0,443"}),
            json!({"ports":"65536"}),
        ] {
            assert!(
                Connector::from_node(&node(443, invalid.clone())?).is_err(),
                "{invalid}"
            );
        }
        Ok(())
    }

    struct Loopback;

    #[async_trait::async_trait]
    impl DnsResolver for Loopback {
        async fn resolve(&self, domain: &str, port: u16) -> Result<SocketAddr, TransportError> {
            assert_eq!(domain, "edge.test");
            Ok(([127, 0, 0, 1], port).into())
        }
    }

    struct RejectSocket(AtomicBool);

    impl SocketProtector for RejectSocket {
        fn protect(&self, _: SocketHandle) -> io::Result<()> {
            self.0.store(true, Ordering::Relaxed);
            Err(io::ErrorKind::PermissionDenied.into())
        }
    }

    fn peer() -> Result<(Endpoint, TransportDialer)> {
        let identity = rcgen::generate_simple_self_signed(vec!["cert.test".into()])?;
        let certificate = identity.cert.der().clone();
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(identity.signing_key.serialize_der());
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut server = rustls::ServerConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(vec![certificate.clone()], key.into())?;
        server.alpn_protocols = vec![b"h3".to_vec()];
        let endpoint = Endpoint::server(
            quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(server)?)),
            "127.0.0.1:0".parse()?,
        )?;
        let mut roots = rustls::RootCertStore::empty();
        roots.add(certificate)?;
        let client = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let dialer = TransportDialer::with_tls_connector(TlsConnector::with_pinned_client_config(
            Arc::new(client),
        ));
        Ok((endpoint, dialer))
    }

    async fn serve(endpoint: &Endpoint, status: u16) -> Result<()> {
        let connection = endpoint.accept().await.unwrap().await?;
        let mut server = h3::server::Connection::<_, bytes::Bytes>::new(h3_quinn::Connection::new(
            connection.clone(),
        ))
        .await?;
        let (request, mut response) = server.accept().await?.unwrap().resolve_request().await?;
        assert_eq!(request.method(), http::Method::POST);
        assert_eq!(request.uri(), "https://hysteria/auth");
        assert_eq!(request.headers()["hysteria-auth"], "loopback");
        response
            .send_response(
                http::Response::builder()
                    .status(status)
                    .header("hysteria-udp", "false")
                    .header("hysteria-cc-rx", "0")
                    .body(())?,
            )
            .await?;
        response.finish().await?;
        if status != 233 {
            tokio::select! {
                _ = connection.closed() => return Ok(()),
                Ok(_) = connection.accept_bi() => bail!("target sent after authentication denial"),
            }
        }
        for _ in 0..2 {
            let (mut send, mut recv) = connection.accept_bi().await?;
            let mut frame = Vec::new();
            loop {
                let chunk = recv
                    .read_chunk(1024, true)
                    .await?
                    .context("missing target")?;
                frame.extend_from_slice(&chunk.bytes);
                match decode_tcp_request(&frame) {
                    Ok((request, len)) => {
                        assert_eq!(request.address, "service.test:443");
                        assert_eq!(len, frame.len());
                        break;
                    }
                    Err(WireError::Incomplete) => continue,
                    Err(err) => return Err(err.into()),
                }
            }
            send.write_all(&[0, 0, 0]).await?;
            let mut payload = [0; 4];
            recv.read_exact(&mut payload).await?;
            assert_eq!(&payload, b"ping");
            send.write_all(b"pong").await?;
            send.finish()?;
        }
        connection.closed().await;
        Ok(())
    }

    #[tokio::test]
    async fn authenticates_and_relays_only_on_the_matching_egress() -> Result<()> {
        let (endpoint, dialer) = peer()?;
        let base = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let connector = Connector::from_node(&node(
            base.local_addr()?.port(),
            json!({"ports":endpoint.local_addr()?.port().to_string()}),
        )?)?;
        let target = Destination::new("service.test", 443)?;
        let server = async {
            assert!(endpoint.accept().await.unwrap().await.is_err());
            serve(&endpoint, 404).await?;
            serve(&endpoint, 233).await
        };
        let client = async {
            let untrusted = Arc::new(TransportDialer::system()?);
            assert!(
                connector
                    .connect(&target, &untrusted, &Loopback)
                    .await
                    .is_err()
            );
            let dialer = Arc::new(dialer);
            assert!(
                connector
                    .connect(&target, &dialer, &Loopback)
                    .await
                    .is_err()
            );
            let mut first = connector.connect(&target, &dialer, &Loopback).await?;
            first.write_all(b"ping").await?;
            let mut answer = [0; 4];
            first.read_exact(&mut answer).await?;
            assert_eq!(&answer, b"pong");
            let mut second = connector.connect(&target, &dialer, &Loopback).await?;
            drop(first);
            let reject = Arc::new(RejectSocket(AtomicBool::new(false)));
            let changed =
                Arc::new(TransportDialer::system()?.with_socket_protector(reject.clone()));
            assert!(
                connector
                    .connect(&target, &changed, &Loopback)
                    .await
                    .is_err()
            );
            assert!(reject.0.load(Ordering::Relaxed));
            drop(connector);
            second.write_all(b"ping").await?;
            second.read_exact(&mut answer).await?;
            assert_eq!(&answer, b"pong");
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(5), async {
            tokio::try_join!(server, client)
        })
        .await??;
        Ok(())
    }
}
