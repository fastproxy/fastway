use super::*;
use std::{
    net::SocketAddr,
    time::{Duration, SystemTime},
};

use quinn::crypto::rustls::QuicClientConfig;
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, ExtendedKeyUsagePurpose, IsCa, KeyPair,
};
use rustls::{ClientConfig, RootCertStore, crypto::ring, pki_types::PrivatePkcs8KeyDer};
use tokio::{io::AsyncWriteExt, net::TcpListener, time};

enum Credentials {
    Valid,
    Missing,
    Untrusted,
    Expired,
    ShortDevice,
    ShortServer,
    WrongAlpn,
}

fn peers(mode: Credentials) -> Result<(Listener, Endpoint)> {
    configured_peers(mode, Quic::Default)
}

fn configured_peers(mode: Credentials, quic: Quic) -> Result<(Listener, Endpoint)> {
    let mut ca = CertificateParams::default();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let issuer = CertifiedIssuer::self_signed(ca, KeyPair::generate()?)?;
    let mut device = CertificateParams::default();
    device.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    let mut server = CertificateParams::new(vec!["127.0.0.1".into()])?;
    server.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let soon = SystemTime::now() + Duration::from_secs(15);
    match mode {
        Credentials::Expired => device.not_after = rcgen::date_time_ymd(2001, 1, 1),
        Credentials::ShortDevice => device.not_after = soon.into(),
        Credentials::ShortServer => server.not_after = soon.into(),
        _ => (),
    }
    let device_key = KeyPair::generate()?;
    let device = device.signed_by(&device_key, &issuer)?;
    let server_key = KeyPair::generate()?;
    let server = server.self_signed(&server_key)?;
    let mut roots = RootCertStore::empty();
    roots.add(server.der().clone())?;
    let identity = Identity {
        client_cas: vec![if matches!(mode, Credentials::Untrusted) {
            server.der().clone()
        } else {
            issuer.der().clone()
        }],
        cert: server.der().clone(),
        key: PrivatePkcs8KeyDer::from(server_key.serialize_der()),
    };
    let listener = Listener::bind(std::net::UdpSocket::bind("127.0.0.1:0")?, identity, quic)?;
    let tls = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(roots);
    let mut tls = if matches!(mode, Credentials::Missing) {
        tls.with_no_client_auth()
    } else {
        tls.with_client_auth_cert(
            vec![device.der().clone()],
            PrivatePkcs8KeyDer::from(device_key.serialize_der()).into(),
        )?
    };
    tls.alpn_protocols = if matches!(mode, Credentials::WrongAlpn) {
        vec![b"h2".to_vec()]
    } else {
        vec![b"h3".to_vec()]
    };
    let mut client = Endpoint::client("127.0.0.1:0".parse()?)?;
    client.set_default_client_config(quinn::ClientConfig::new(Arc::new(
        QuicClientConfig::try_from(tls)?,
    )));
    Ok((listener, client))
}

fn run(listener: Listener, sessions: usize) -> Result<SocketAddr> {
    let address = listener.endpoint.local_addr()?;
    tokio::spawn(listener.serve(
        Arc::new(Semaphore::new(sessions)),
        Arc::new(Semaphore::new(32)),
        Arc::new(Sources::default()),
    ));
    Ok(address)
}

struct Client {
    connection: Connection,
    _sender: h3::client::SendRequest<h3_quinn::OpenStreams, Bytes>,
    _driver: h3::client::Connection<h3_quinn::Connection, Bytes>,
}

fn auth() -> Request<()> {
    Request::post("https://hysteria/auth")
        .header("hysteria-auth", "fastway-mtls")
        .header("hysteria-cc-rx", "0")
        .header("hysteria-padding", "p".repeat(512))
        .body(())
        .unwrap()
}

async fn request(
    client: &Endpoint,
    address: SocketAddr,
    request: Request<()>,
) -> Result<(Response<()>, Client)> {
    let connection = client.connect(address, "127.0.0.1")?.await?;
    let (driver, mut sender) =
        h3::client::new(h3_quinn::Connection::new(connection.clone())).await?;
    let mut stream = sender.send_request(request).await?;
    stream.finish().await?;
    let response = stream.recv_response().await?;
    Ok((
        response,
        Client {
            connection,
            _sender: sender,
            _driver: driver,
        },
    ))
}

async fn login(client: &Endpoint, address: SocketAddr) -> Result<Client> {
    let (reply, client) = request(client, address, auth()).await?;
    assert_eq!(reply.status(), 233);
    assert_eq!(reply.headers()["hysteria-udp"], "false");
    assert_eq!(reply.headers()["hysteria-cc-rx"], "0");
    Ok(client)
}

#[tokio::test]
async fn mutual_tls_and_h3_are_mandatory() -> Result<()> {
    for mode in [
        Credentials::Missing,
        Credentials::Untrusted,
        Credentials::Expired,
        Credentials::WrongAlpn,
    ] {
        let (server, client) = peers(mode)?;
        let address = run(server, 2)?;
        assert!(timeout(HEADER, login(&client, address)).await?.is_err());
    }
    let (server, client) = peers(Credentials::Valid)?;
    let address = run(server, 2)?;
    assert!(
        timeout(HEADER, client.connect(address, "127.0.0.2")?)
            .await?
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn rejects_raw_tcp_before_authentication_and_ambiguous_auth() -> Result<()> {
    let (server, client) = peers(Credentials::Valid)?;
    let address = run(server, 16)?;
    timeout(HEADER, async {
        let connection = client.connect(address, "127.0.0.1")?.await?;
        let (mut send, mut recv) = connection.open_bi().await?;
        send.write_all(b"\x44\x01\x0d127.0.0.1:443\x00").await?;
        send.finish()?;
        assert!(recv.read_to_end(16).await.is_err());
        let mut duplicate = auth();
        duplicate
            .headers_mut()
            .append("hysteria-auth", "fastway-mtls".parse()?);
        for invalid in [
            Request::post("https://hysteria/auth").body(())?,
            Request::post("https://hysteria/auth")
                .header("hysteria-auth", "other")
                .body(())?,
            Request::post("https://other/auth")
                .header("hysteria-auth", "fastway-mtls")
                .body(())?,
            Request::get("https://hysteria/auth")
                .header("hysteria-auth", "fastway-mtls")
                .body(())?,
            duplicate,
        ] {
            let (reply, _session) = request(&client, address, invalid).await?;
            assert_eq!(reply.status(), StatusCode::FORBIDDEN);
        }
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[tokio::test]
async fn malformed_frames_and_denied_targets_do_not_consume_the_session() -> Result<()> {
    let (server, client) = peers(Credentials::Valid)?;
    let address = run(server, 2)?;
    timeout(HEADER, async {
        let client = login(&client, address).await?;
        let (mut stalled, mut result) = client.connection.open_bi().await?;
        stalled.write_all(&[0x44]).await?;
        let (mut excess, mut reset) = client.connection.open_bi().await?;
        excess.write_all(&[0x44]).await?;
        assert!(matches!(
            reset.read(&mut [0; 3]).await,
            Err(quinn::ReadError::Reset(_))
        ));
        stalled.finish()?;
        assert_eq!(result.read_to_end(3).await?, [1, 0, 0]);
        for wire in [
            &b"\x44\x02"[..],
            b"\x44\x01\x00",
            b"\x44\x01\x48\x01",
            b"\x44\x01\xff\xff\xff\xff\xff\xff\xff\xff",
            b"\x44\x01\x01\xff\x00",
            b"\x44\x01\x0d127.0.0.1:443\x50\x01",
            b"\x44\x01\x0d127.0.0.1:443\x03x",
            b"\x44\x01\x0c127.0.0.1:22\x00",
            b"\x44\x01\x0d127.0.0.1:443\x00",
        ] {
            let (mut send, mut recv) = client.connection.open_bi().await?;
            send.write_all(wire).await?;
            send.finish()?;
            assert_eq!(recv.read_to_end(3).await?, [1, 0, 0]);
        }
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[tokio::test]
async fn incomplete_headers_exhaust_the_auth_window_and_time_out() -> Result<()> {
    let (server, client) = peers(Credentials::Valid)?;
    let address = run(server, 1)?;
    let connection = client.connect(address, "127.0.0.1")?.await?;
    let (mut send, _recv) = connection.open_bi().await?;
    send.write_all(b"\x01\x80\x10\x00\x00").await?;
    let content = vec![0; 128 * 1024];
    assert!(
        timeout(Duration::from_millis(100), send.write_all(&content))
            .await
            .is_err()
    );
    time::pause();
    time::advance(HANDSHAKE + Duration::from_secs(1)).await;
    time::resume();
    timeout(Duration::from_secs(1), connection.closed()).await?;
    timeout(HEADER, login(&client, address)).await??;
    Ok(())
}

#[tokio::test]
async fn forwards_concurrent_fragmented_streams_and_preserves_half_close() -> Result<()> {
    let (server, client) = peers(Credentials::Valid)?;
    let address = server.endpoint.local_addr()?;
    let destination = TcpListener::bind("127.0.0.1:0").await?;
    let loopback = destination.local_addr()?;
    let bulk = vec![0x5a; 5 * 1024 * 1024];
    let gateway = async {
        let incoming = server.endpoint.accept().await.unwrap();
        let session = authenticate(incoming, server.expires).await?;
        let mut streams = JoinSet::new();
        for _ in 0..2 {
            let (send, recv) = session.connection.accept_bi().await?;
            streams.spawn(stream(send, recv, async move |_| {
                tokio::net::TcpStream::connect(loopback)
                    .await
                    .and_then(Upstream::tcp)
            }));
        }
        while let Some(result) = streams.join_next().await {
            result??;
        }
        session.connection.closed().await;
        Ok::<_, anyhow::Error>(())
    };
    let echo = async {
        for expected in [b"second".as_slice(), &bulk] {
            let (mut socket, _) = destination.accept().await?;
            let mut payload = Vec::new();
            socket.read_to_end(&mut payload).await?;
            assert!(payload == expected);
            socket.write_all(&payload).await?;
            socket.shutdown().await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    let proxy = async {
        let client = login(&client, address).await?;
        let (mut first, mut first_reply) = client.connection.open_bi().await?;
        first.write_all(&[0x44]).await?;
        let (mut second, mut second_reply) = client.connection.open_bi().await?;
        second
            .write_all(b"\x44\x01\x10service.test:443\x00second")
            .await?;
        second.finish()?;
        assert_eq!(second_reply.read_to_end(9).await?, b"\0\0\0second");
        first
            .write_all(b"\x01\x80\0\0\x10service.test:443\x40\x03pad")
            .await?;
        let mut status = [0xff; 3];
        first_reply.read_exact(&mut status).await?;
        assert_eq!(status, [0, 0, 0]);
        first.write_all(&bulk).await?;
        first.finish()?;
        assert!(first_reply.read_to_end(bulk.len()).await? == bulk);
        client.connection.close(0u32.into(), b"");
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(15), async {
        tokio::try_join!(gateway, echo, proxy)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn either_leaf_expiry_closes_an_active_session() -> Result<()> {
    let (tx, _rx) = std::sync::mpsc::sync_channel(1);
    for (expiry, quic) in [
        (Credentials::ShortServer, Quic::Default),
        (Credentials::ShortDevice, Quic::Default),
        (Credentials::ShortServer, Quic::Bbr(Some(tx.clone()))),
        (Credentials::ShortDevice, Quic::Bbr(Some(tx))),
    ] {
        let (server, client) = configured_peers(expiry, quic)?;
        let address = run(server, 3)?;
        let client = timeout(HEADER, login(&client, address)).await??;
        time::pause();
        time::advance(Duration::from_secs(13)).await;
        time::resume();
        let (mut send, mut recv) = client.connection.open_bi().await?;
        send.write_all(&[0x44]).await?;
        time::pause();
        time::advance(Duration::from_secs(3)).await;
        time::resume();
        timeout(Duration::from_secs(1), client.connection.closed()).await?;
        assert!(recv.read(&mut [0; 3]).await.is_err());
        assert!(client.connection.open_bi().await.is_err());
    }
    Ok(())
}

#[tokio::test]
async fn bbr_observes_only_authenticated_hysteria_sessions() -> Result<()> {
    let (tx, rx) = std::sync::mpsc::sync_channel(4);
    let (expired, client) = configured_peers(Credentials::Expired, Quic::Bbr(Some(tx.clone())))?;
    let address = run(expired, 8)?;
    assert!(timeout(HEADER, login(&client, address)).await?.is_err());
    let (server, client) = configured_peers(Credentials::Valid, Quic::Bbr(Some(tx)))?;
    let address = run(server, 8)?;
    timeout(HEADER, async {
        let invalid = Request::post("https://hysteria/auth").body(())?;
        let (reply, rejected) = request(&client, address, invalid).await?;
        assert_eq!(reply.status(), StatusCode::FORBIDDEN);
        rejected.connection.close(0u32.into(), b"");
        let user = login(&client, address).await?;
        let mut reports = Vec::new();
        loop {
            if let Ok(line) = rx.try_recv() {
                assert!(line.starts_with("fastway_quic protocol=hysteria2 cc=bbr "));
                let done = line.contains(" final=1 ");
                reports.push(line);
                if done {
                    break;
                }
                user.connection.close(0u32.into(), b"");
            }
            sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(reports.len(), 2);
        assert!(reports[0].contains(" final=0 "));
        anyhow::Ok(())
    })
    .await?
}
