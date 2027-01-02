use super::super::Identity;
use super::*;
use anyhow::Context;
use quinn::{
    Connection, Endpoint, RecvStream, SendStream,
    crypto::rustls::QuicServerConfig,
    rustls::{
        self, RootCertStore, crypto::ring, pki_types::PrivatePkcs8KeyDer,
        server::WebPkiClientVerifier,
    },
};
use std::io;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};
use xray_proxy::hysteria::{WireError, decode_tcp_request};
use xray_transport::{SocketHandle, SocketProtector};

#[test]
fn accepts_only_a_literal_endpoint_without_inline_settings() -> Result<()> {
    let parse = |server: &str, option: &str| -> Result<Endpoints> {
        Client::endpoint(&serde_yaml::from_str(&format!(
            "name: Private\ntype: fastway-mtls\nnetwork: hysteria2\nserver: '{server}'\nport: 443\n{option}"
        ))?)
    };
    assert_eq!(
        parse("127.0.0.1", "")?.primary,
        "127.0.0.1:443".parse::<SocketAddr>()?
    );
    assert_eq!(
        parse("::1", "")?.primary,
        "[::1]:443".parse::<SocketAddr>()?
    );
    for invalid in ["localhost", "[::1]", "127.0.0.1."] {
        assert!(parse(invalid, "").is_err());
    }
    for option in [
        "password: inline",
        "uuid: inline",
        "auth: inline",
        "token: inline",
        "sni: different.test",
        "client-fingerprint: custom",
        "skip-cert-verify: true",
        "alpn: [h3]",
        "ports: '443,444'",
        "obfs: custom",
        "client-key: file",
    ] {
        assert!(parse("127.0.0.1", option).is_err(), "{option}");
    }
    Ok(())
}

struct Reject(AtomicBool);

impl SocketProtector for Reject {
    fn protect(&self, _: SocketHandle) -> io::Result<()> {
        self.0.store(true, Ordering::Relaxed);
        Err(io::ErrorKind::PermissionDenied.into())
    }
}

fn peer(ip: &str, require_client: bool) -> Result<(Endpoint, Client)> {
    let gateway = rcgen::generate_simple_self_signed(vec![ip.into()])?;
    let device = rcgen::generate_simple_self_signed(vec!["device.test".into()])?;
    let identity = Identity {
        #[cfg(feature = "mobile")]
        peer_checked: None,
        ca: gateway.cert.der().clone(),
        cert: device.cert.der().clone(),
        key: PrivatePkcs8KeyDer::from(device.signing_key.serialize_der()),
    };
    let provider = Arc::new(ring::default_provider());
    let builder = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?;
    let builder = if require_client {
        let mut clients = RootCertStore::empty();
        clients.add(identity.cert.clone())?;
        builder.with_client_cert_verifier(
            WebPkiClientVerifier::builder_with_provider(Arc::new(clients), provider).build()?,
        )
    } else {
        builder.with_no_client_auth()
    };
    let key = PrivatePkcs8KeyDer::from(gateway.signing_key.serialize_der());
    let mut server = builder.with_single_cert(vec![identity.ca.clone()], key.into())?;
    server.alpn_protocols = vec![b"h3".to_vec()];
    let mut transport = quinn::TransportConfig::default();
    transport.max_idle_timeout(Some(Duration::from_secs(300).try_into()?));
    let mut config =
        quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(server)?));
    config.transport_config(Arc::new(transport));
    let endpoint = Endpoint::server(config, "127.0.0.1:0".parse()?)?;
    let remote = Endpoints {
        primary: endpoint.local_addr()?,
        alternate: None,
    };
    Ok((endpoint, Client::new(remote, identity.quic_config()?)))
}

async fn authenticate(
    endpoint: &Endpoint,
    status: u16,
    udp: bool,
) -> Result<(
    Connection,
    h3::server::Connection<h3_quinn::Connection, bytes::Bytes>,
)> {
    let connection = endpoint.accept().await.unwrap().await?;
    let mut h3 = h3::server::Connection::new(h3_quinn::Connection::new(connection.clone())).await?;
    let (request, mut response) = h3.accept().await?.unwrap().resolve_request().await?;
    assert_eq!(request.method(), http::Method::POST);
    assert_eq!(request.uri(), "https://hysteria/auth");
    assert_eq!(request.headers()["hysteria-auth"], "fastway-mtls");
    assert_eq!(request.headers()["hysteria-cc-rx"], "0");
    response
        .send_response(
            http::Response::builder()
                .status(status)
                .header("hysteria-udp", udp.to_string())
                .header("hysteria-cc-rx", "0")
                .body(())?,
        )
        .await?;
    response.finish().await?;
    Ok((connection, h3))
}

async fn request(connection: &Connection, expected: &str) -> Result<(SendStream, RecvStream)> {
    let (send, mut recv) = connection.accept_bi().await?;
    let mut frame = Vec::new();
    loop {
        let chunk = recv
            .read_chunk(1024, true)
            .await?
            .context("missing target")?;
        frame.extend_from_slice(&chunk.bytes);
        match decode_tcp_request(&frame) {
            Ok((request, len)) => {
                assert_eq!(request.address, expected);
                assert_eq!(frame.len(), len);
                return Ok((send, recv));
            }
            Err(WireError::Incomplete) => continue,
            Err(error) => return Err(error.into()),
        }
    }
}

#[tokio::test]
async fn concurrent_streams_share_mtls_and_survive_egress_replacement() -> Result<()> {
    let (endpoint, client) = peer("127.0.0.1", true)?;
    let gateway = async {
        let (connection, _h3) = authenticate(&endpoint, 233, false).await?;
        let mut streams = Vec::new();
        for _ in 0..2 {
            let (mut send, recv) = request(&connection, "service.test:443").await?;
            send.write_all(b"\0\0\0early").await?;
            streams.push((send, recv));
        }
        let (mut denied, _) = request(&connection, "denied.test:80").await?;
        denied.write_all(&[1, 0, 0]).await?;
        denied.finish()?;
        for (mut send, mut recv) in streams {
            assert_eq!(recv.read_to_end(8).await?, b"ping");
            send.write_all(b"pong").await?;
            send.finish()?;
        }
        assert!(connection.accept_bi().await.is_err(), "unexpected retry");
        Ok::<_, anyhow::Error>(())
    };
    let device = async {
        let dialer = Arc::new(TransportDialer::system()?);
        let target = Destination::new("service.test", 443)?;
        let open = || async { client.connect(&target, &dialer, &mut false).await };
        let (first, second) = tokio::try_join!(open(), open())?;
        let mut streams = [first, second];
        let denied = Destination::new("denied.test", 80)?;
        assert!(matches!(
            client.connect(&denied, &dialer, &mut false).await,
            Err(Failure::Connect)
        ));
        let reject = Arc::new(Reject(AtomicBool::new(false)));
        let changed = Arc::new(TransportDialer::system()?.with_socket_protector(reject.clone()));
        for invalid in [
            Destination::new("invalid.test", 22)?,
            Destination::new("::1", 443)?,
        ] {
            assert!(matches!(
                client.connect(&invalid, &changed, &mut false).await,
                Err(Failure::Unavailable)
            ));
        }
        assert!(!reject.0.load(Ordering::Relaxed));
        assert!(matches!(
            client.connect(&target, &changed, &mut false).await,
            Err(Failure::Quic)
        ));
        assert!(reject.0.load(Ordering::Relaxed));
        for stream in &mut streams {
            assert!(stream.private_multiplexed());
            stream.write_all(b"ping").await?;
            stream.shutdown().await?;
        }
        for mut stream in streams {
            let mut reply = Vec::new();
            stream.read_to_end(&mut reply).await?;
            assert_eq!(reply, b"earlypong");
        }
        Ok::<_, anyhow::Error>(())
    };
    timeout(CONNECT, async { tokio::try_join!(gateway, device) }).await??;
    Ok(())
}

#[tokio::test]
async fn a_transport_error_reauthenticates_only_for_the_next_request() -> Result<()> {
    for reset_stream in [true, false] {
        interrupted_request(reset_stream).await?;
    }
    Ok(())
}

async fn interrupted_request(reset_stream: bool) -> Result<()> {
    let (endpoint, client) = peer("127.0.0.1", true)?;
    let gateway = async {
        let (connection, _h3) = authenticate(&endpoint, 233, false).await?;
        let (mut response, _recv) = request(&connection, "interrupted.test:443").await?;
        if reset_stream {
            response.reset(1u32.into())?;
        } else {
            connection.close(1u32.into(), b"");
        }
        let (next, _h3) = authenticate(&endpoint, 233, false).await?;
        let (mut send, mut recv) = request(&next, "next.test:80").await?;
        send.write_all(&[0, 0, 0]).await?;
        assert!(recv.read_to_end(1).await?.is_empty());
        send.finish()?;
        next.closed().await;
        Ok::<_, anyhow::Error>(())
    };
    let device = async move {
        let dialer = Arc::new(TransportDialer::system()?);
        let first = Destination::new("interrupted.test", 443)?;
        assert!(matches!(
            client.connect(&first, &dialer, &mut false).await,
            Err(Failure::Connect)
        ));
        let next = Destination::new("next.test", 80)?;
        let mut stream = client.connect(&next, &dialer, &mut false).await?;
        stream.shutdown().await?;
        assert_eq!(stream.read(&mut [0]).await?, 0);
        Ok::<_, anyhow::Error>(())
    };
    timeout(CONNECT, async { tokio::try_join!(gateway, device) }).await??;
    Ok(())
}

#[tokio::test]
async fn a_trusted_certificate_for_another_ip_fails_the_handshake() -> Result<()> {
    let (endpoint, client) = peer("127.0.0.2", true)?;
    let dialer = Arc::new(TransportDialer::system()?);
    let target = Destination::new("service.test", 443)?;
    let (server, opened) = timeout(CONNECT, async {
        tokio::join!(async { endpoint.accept().await.unwrap().await }, async {
            client.connect(&target, &dialer, &mut false).await
        })
    })
    .await?;
    assert!(server.is_err());
    assert!(matches!(opened, Err(Failure::Quic)));
    Ok(())
}

#[tokio::test]
async fn requires_client_certificate_request_and_positive_tcp_only_auth() -> Result<()> {
    for (mutual, status, udp) in [(false, 233, false), (true, 403, false), (true, 233, true)] {
        let (endpoint, client) = peer("127.0.0.1", mutual)?;
        let dialer = Arc::new(TransportDialer::system()?);
        let target = Destination::new("service.test", 443)?;
        let gateway = async {
            let (connection, _h3) = authenticate(&endpoint, status, udp).await?;
            assert!(connection.accept_bi().await.is_err(), "unauthorized target");
            Ok::<_, anyhow::Error>(())
        };
        let open = || async { client.connect(&target, &dialer, &mut false).await };
        let (served, first, second) =
            timeout(CONNECT, async { tokio::join!(gateway, open(), open()) }).await?;
        served?;
        assert!(matches!(first, Err(Failure::Quic)));
        assert!(matches!(second, Err(Failure::Quic)));
    }
    Ok(())
}

#[tokio::test]
async fn a_quiet_stream_can_still_receive_the_next_reply() -> Result<()> {
    let (endpoint, client) = peer("127.0.0.1", true)?;
    let gateway = async {
        let (connection, _h3) = authenticate(&endpoint, 233, false).await?;
        let (mut send, mut recv) = request(&connection, "waiting.test:443").await?;
        send.write_all(&[0, 0, 0]).await?;
        assert_eq!(recv.read_to_end(8).await?, b"wait");
        tokio::time::sleep(Duration::from_millis(100)).await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(45)).await;
        tokio::time::resume();
        tokio::time::sleep(Duration::from_millis(40)).await;
        send.write_all(b"reply").await?;
        send.finish()?;
        connection.closed().await;
        Ok::<_, anyhow::Error>(())
    };
    let device = async move {
        let dialer = Arc::new(TransportDialer::system()?);
        let target = Destination::new("waiting.test", 443)?;
        let mut stream = client.connect(&target, &dialer, &mut false).await?;
        stream.write_all(b"wait").await?;
        stream.shutdown().await?;
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await?;
        assert_eq!(response, b"reply");
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(52), async {
        tokio::try_join!(gateway, device)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn long_gap_uses_a_fresh_session_without_interrupting_an_older_stream() -> Result<()> {
    let (endpoint, client) = peer("127.0.0.1", true)?;
    let gateway = async {
        let (first, _first_h3) = authenticate(&endpoint, 233, false).await?;
        let (mut one, mut old_request) = request(&first, "waiting.test:443").await?;
        one.write_all(&[0, 0, 0]).await?;
        assert_eq!(old_request.read_to_end(8).await?, b"wait");
        let (second, _second_h3) = tokio::select! {
            result = authenticate(&endpoint, 233, false) => result?,
            _ = first.accept_bi() => anyhow::bail!("new target used the old session"),
        };
        let (mut two, mut new_request) = request(&second, "new.test:443").await?;
        two.write_all(&[0, 0, 0]).await?;
        assert_eq!(new_request.read_to_end(8).await?, b"fresh");
        two.write_all(b"new").await?;
        two.finish()?;
        one.write_all(b"old").await?;
        one.finish()?;
        second.closed().await;
        Ok::<_, anyhow::Error>(())
    };
    let device = async move {
        let dialer = Arc::new(TransportDialer::system()?);
        let first = Destination::new("waiting.test", 443)?;
        let mut old = client.connect(&first, &dialer, &mut false).await?;
        old.write_all(b"wait").await?;
        old.shutdown().await?;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(100)).await;
        tokio::time::resume();
        let next = Destination::new("new.test", 443)?;
        let mut new = client.connect(&next, &dialer, &mut false).await?;
        new.write_all(b"fresh").await?;
        new.shutdown().await?;
        for (mut stream, expected) in [(new, b"new"), (old, b"old")] {
            let mut data = Vec::new();
            stream.read_to_end(&mut data).await?;
            assert_eq!(&data, expected);
        }
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(110), async {
        tokio::try_join!(gateway, device)
    })
    .await??;
    Ok(())
}
