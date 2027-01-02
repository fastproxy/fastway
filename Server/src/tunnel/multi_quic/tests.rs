use std::{
    net::SocketAddr,
    time::{Duration, SystemTime},
};

use quinn::crypto::rustls::QuicClientConfig;
use rcgen::{CertificateParams, KeyPair};
use rustls::{ClientConfig, RootCertStore, crypto::ring, pki_types::PrivatePkcs8KeyDer};
use tokio::{net::TcpListener, time};

use super::*;

enum Credentials {
    Valid,
    Missing,
    Expired,
    ShortDevice,
    ShortServer,
    WrongAlpn,
    Privacy,
    Unpaired,
}

fn peers(kind: Transport, credentials: Credentials) -> Result<(Listener, Endpoint)> {
    configured_peers(kind, credentials, Quic::Default)
}

fn configured_peers(
    kind: Transport,
    credentials: Credentials,
    quic: Quic,
) -> Result<(Listener, Endpoint)> {
    let mut device = CertificateParams::default();
    let mut server = CertificateParams::new(vec!["127.0.0.1".into()])?;
    let soon = SystemTime::now() + Duration::from_secs(15);
    match credentials {
        Credentials::Expired => device.not_after = rcgen::date_time_ymd(2001, 1, 1),
        Credentials::ShortDevice => device.not_after = soon.into(),
        Credentials::ShortServer => server.not_after = soon.into(),
        _ => (),
    }
    let device_key = KeyPair::generate()?;
    let device = device.self_signed(&device_key)?;
    let server_key = KeyPair::generate()?;
    let server = server.self_signed(&server_key)?;
    let mut roots = RootCertStore::empty();
    roots.add(server.der().clone())?;
    let identity = Identity {
        client_cas: vec![device.der().clone()],
        cert: server.der().clone(),
        key: PrivatePkcs8KeyDer::from(server_key.serialize_der()),
    };
    let address = "127.0.0.1:0".parse()?;
    let listener = if matches!(credentials, Credentials::Privacy | Credentials::Unpaired) {
        let pin = if matches!(credentials, Credentials::Privacy) {
            device.der()
        } else {
            server.der()
        };
        let grant = Grant::for_test(pin.clone(), Instant::now() + Duration::from_secs(20));
        Listener::bind_privacy(address, identity, quic, grant)?
    } else {
        Listener::bind(std::net::UdpSocket::bind(address)?, identity, quic)?
    };
    let tls = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(roots);
    let mut tls = if matches!(credentials, Credentials::Missing) {
        tls.with_no_client_auth()
    } else {
        tls.with_client_auth_cert(
            vec![device.der().clone()],
            PrivatePkcs8KeyDer::from(device_key.serialize_der()).into(),
        )?
    };
    tls.alpn_protocols = if matches!(credentials, Credentials::WrongAlpn) {
        vec![b"h2".to_vec()]
    } else {
        vec![kind.alpn().to_vec()]
    };
    let mut client = Endpoint::client("127.0.0.1:0".parse()?)?;
    client.set_default_client_config(quinn::ClientConfig::new(Arc::new(
        QuicClientConfig::try_from(tls)?,
    )));
    Ok((listener, client))
}

fn run(server: Listener) -> Result<SocketAddr> {
    let address = server.endpoint.local_addr()?;
    tokio::spawn(server.serve(
        Arc::new(Semaphore::new(8)),
        Arc::new(Semaphore::new(4)),
        Arc::default(),
    ));
    Ok(address)
}

async fn login(
    client: &Endpoint,
    address: SocketAddr,
    kind: Transport,
) -> Result<(Connection, Option<SendStream>)> {
    let connection = client.connect(address, "127.0.0.1")?.await?;
    let control = match kind {
        Transport::Tuic | Transport::Tuic4 => {
            let mut stream = connection.open_uni().await?;
            stream
                .write_all(&wire::tuic_auth(kind, &connection)?)
                .await?;
            stream.finish()?;
            None
        }
        Transport::Hysteria => {
            let (mut send, mut recv) = connection.open_bi().await?;
            send.write_all(&wire::hysteria_hello(None)).await?;
            let mut response = [0; 19];
            recv.read_exact(&mut response).await?;
            ensure!(response[0] == 1);
            Some(send)
        }
        Transport::H3 => {
            let mut stream = connection.open_uni().await?;
            stream.write_all(&[0, 4, 0]).await?;
            Some(stream)
        }
        _ => unreachable!(),
    };
    Ok((connection, control))
}

fn header(kind: Transport, host: &str, port: u16) -> Vec<u8> {
    let mut frame = match kind {
        Transport::Tuic => vec![5, 1, 0, host.len() as u8],
        Transport::Tuic4 => vec![4, 1, 0, host.len() as u8],
        Transport::Hysteria => vec![0, 0, host.len() as u8],
        Transport::H3 => {
            let authority = format!("{host}:{port}");
            let n = authority.len() as u8;
            let mut headers = vec![1, n + 5, 0, 0, 0xcf, 0x50, n];
            headers.extend_from_slice(authority.as_bytes());
            return headers;
        }
        _ => unreachable!(),
    };
    frame.extend_from_slice(host.as_bytes());
    frame.extend_from_slice(&port.to_be_bytes());
    frame
}

#[tokio::test]
async fn ipv6_destinations_in_tuic_and_hysteria_keep_their_port() -> Result<()> {
    for (version, kind) in [(5, Transport::Tuic), (4, Transport::Tuic4)] {
        let mut frame = vec![version, 1, 2];
        frame.extend(std::net::Ipv6Addr::LOCALHOST.octets());
        frame.extend(443u16.to_be_bytes());
        assert_eq!(address(kind, &mut frame.as_slice()).await?, "[::1]:443");
        assert!(address(kind, &mut &frame[..20]).await.is_err());
    }
    let frame = header(Transport::Hysteria, "::1", 443);
    assert_eq!(
        address(Transport::Hysteria, &mut frame.as_slice()).await?,
        "[::1]:443"
    );
    Ok(())
}

async fn denied(connection: &Connection, kind: Transport, host: &str, port: u16) -> Result<()> {
    let (mut send, mut recv) = connection.open_bi().await?;
    send.write_all(&header(kind, host, port)).await?;
    send.finish()?;
    let reply = recv.read_to_end(64).await?;
    if kind == Transport::H3 {
        ensure!(reply.starts_with(&[1]) && !reply.starts_with(&[1, 3, 0, 0, 0xd9]));
    } else {
        ensure!(reply == wire::reply(kind, false));
    }
    Ok(())
}

#[tokio::test]
async fn each_protocol_requires_mtls_and_rejects_non_web_and_local_destinations() -> Result<()> {
    for kind in protocols() {
        for credentials in [
            Credentials::Expired,
            Credentials::Missing,
            Credentials::WrongAlpn,
        ] {
            let (server, client) = peers(kind, credentials)?;
            let address = run(server)?;
            let result = timeout(HEADER, async {
                let (connection, _control) = login(&client, address, kind).await?;
                denied(&connection, kind, "127.0.0.1", 443).await
            })
            .await?;
            assert!(result.is_err());
        }
        let (server, client) = peers(kind, Credentials::Valid)?;
        let address = run(server)?;
        timeout(HEADER, async {
            let (connection, _control) = login(&client, address, kind).await?;
            denied(&connection, kind, "127.0.0.1", 443).await?;
            denied(&connection, kind, "service.test", 22).await?;
            denied(&connection, kind, "192.168.1.1", 80).await
        })
        .await??;
    }
    Ok(())
}

#[tokio::test]
async fn a_different_inner_command_or_token_is_never_accepted() -> Result<()> {
    for kind in [Transport::Tuic, Transport::Tuic4, Transport::Hysteria] {
        let (server, client) = peers(kind, Credentials::Valid)?;
        let address = run(server)?;
        let connection = client.connect(address, "127.0.0.1")?.await?;
        if kind == Transport::Hysteria {
            let (mut hello, _recv) = connection.open_bi().await?;
            hello.write_all(&[0; 31]).await?;
        } else {
            let mut auth = connection.open_uni().await?;
            let mut invalid = wire::tuic_auth(kind, &connection)?;
            invalid[5] ^= 1;
            auth.write_all(&invalid).await?;
            auth.finish()?;
        }
        timeout(HEADER, connection.closed()).await?;
        assert!(connection.open_bi().await.is_err());
    }
    Ok(())
}

#[tokio::test]
async fn raw_and_http3_forward_real_bytes_and_preserve_half_close() -> Result<()> {
    for kind in protocols() {
        let (server, client) = peers(kind, Credentials::Valid)?;
        let address = server.endpoint.local_addr()?;
        let destination = TcpListener::bind("127.0.0.1:0").await?;
        let loopback = destination.local_addr()?;
        let bulk: Vec<_> = (0..5 * 1024 * 1024).map(|n| (n % 251) as u8).collect();
        let gateway = Box::pin(async {
            let incoming = server.endpoint.accept().await.context("missing client")?;
            let mut session = authenticate(incoming, server.expires, server.grant.clone()).await?;
            session
                .accept()
                .await?
                .serve(async |_| {
                    tokio::net::TcpStream::connect(loopback)
                        .await
                        .and_then(Upstream::tcp)
                })
                .await?;
            session.connection.closed().await;
            Ok::<_, anyhow::Error>(())
        });
        let echo = async {
            let (mut socket, _) = destination.accept().await?;
            let mut payload = Vec::new();
            socket.read_to_end(&mut payload).await?;
            assert!(payload == bulk);
            socket.write_all(&payload).await?;
            socket.shutdown().await?;
            Ok::<_, anyhow::Error>(())
        };
        let proxy = async {
            let (connection, _control) = login(&client, address, kind).await?;
            let (mut send, mut recv) = connection.open_bi().await?;
            send.write_all(&header(kind, "service.test", 443)).await?;
            let response: &[u8] = match kind {
                Transport::H3 => &[1, 3, 0, 0, 0xd9],
                Transport::Tuic => &[0],
                Transport::Tuic4 => &[4, 0xff, 0],
                Transport::Hysteria => &[1, 0, 0, 0, 0, 0, 0],
                _ => unreachable!(),
            };
            let mut received = vec![0; response.len()];
            recv.read_exact(&mut received).await?;
            assert_eq!(received, response);
            if kind == Transport::H3 {
                send.write_all(&[0]).await?;
                send.write_u32(0x8000_0000 | bulk.len() as u32).await?;
            }
            send.write_all(&bulk).await?;
            send.finish()?;
            let reply = recv.read_to_end(bulk.len() + 64 * 1024).await?;
            if kind == Transport::H3 {
                let mut frames = reply.as_slice();
                let mut data = Vec::new();
                while !frames.is_empty() {
                    let ty = super::super::hysteria2::varint(&mut frames).await?;
                    let len = super::super::hysteria2::varint(&mut frames).await? as usize;
                    ensure!(len <= frames.len());
                    if ty == 0 {
                        data.extend_from_slice(&frames[..len]);
                    } else {
                        ensure!(ty >= 0x21 && (ty - 0x21).is_multiple_of(0x1f));
                    }
                    frames.advance(len);
                }
                assert!(data == bulk);
            } else {
                assert!(reply == bulk);
            }
            connection.close(0u32.into(), b"");
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(12), async {
            tokio::try_join!(proxy, gateway, echo)
        })
        .await??;
    }
    Ok(())
}

#[tokio::test]
async fn either_certificate_expiry_closes_the_parent_and_its_open_streams() -> Result<()> {
    let (tx, _rx) = std::sync::mpsc::sync_channel(1);
    for (expiry, quic) in [
        (Credentials::ShortServer, Quic::Default),
        (Credentials::ShortDevice, Quic::Default),
        (Credentials::ShortServer, Quic::Bbr(Some(tx.clone()))),
        (Credentials::ShortDevice, Quic::Bbr(Some(tx))),
    ] {
        let kind = Transport::Tuic;
        let (server, client) = configured_peers(kind, expiry, quic)?;
        let address = run(server)?;
        let (connection, _control) = login(&client, address, kind).await?;
        timeout(HEADER, denied(&connection, kind, "127.0.0.1", 443)).await??;
        time::pause();
        time::advance(Duration::from_secs(13)).await;
        time::resume();
        let (mut send, mut recv) = connection.open_bi().await?;
        send.write_all(&[5]).await?;
        time::pause();
        time::advance(Duration::from_secs(3)).await;
        time::resume();
        timeout(Duration::from_secs(1), connection.closed()).await?;
        assert!(recv.read(&mut [0; 1]).await.is_err());
        assert!(connection.open_bi().await.is_err());
    }
    Ok(())
}

#[tokio::test]
async fn bbr_is_selected_only_for_the_parallel_listener() -> Result<()> {
    for quic in [Quic::Default, Quic::bbr(false)?] {
        let bbr = matches!(quic, Quic::Bbr(_));
        let (server, client) = configured_peers(Transport::H3, Credentials::Valid, quic)?;
        let address = server.endpoint.local_addr()?;
        let accept = async {
            let incoming = server.endpoint.accept().await.context("missing client")?;
            authenticate(incoming, server.expires, server.grant.clone()).await
        };
        let (peer, _client) = timeout(HEADER, async {
            tokio::try_join!(accept, login(&client, address, Transport::H3))
        })
        .await??;
        let actual = peer.connection.congestion_state().into_any();
        if bbr {
            assert!(actual.is::<quinn::congestion::Bbr>());
        } else {
            assert!(actual.is::<quinn::congestion::Cubic>());
        }
    }
    Ok(())
}

#[tokio::test]
async fn bbr_records_short_sessions_and_preserves_denials_when_reports_back_up() -> Result<()> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let mut peers = Vec::new();
    for kind in protocols() {
        let (expired, client) =
            configured_peers(kind, Credentials::Expired, Quic::Bbr(Some(tx.clone())))?;
        let address = run(expired)?;
        let result = timeout(HEADER, async {
            let (connection, _control) = login(&client, address, kind).await?;
            denied(&connection, kind, "127.0.0.1", 443).await
        })
        .await?;
        assert!(result.is_err());
        let (server, client) =
            configured_peers(kind, Credentials::Valid, Quic::Bbr(Some(tx.clone())))?;
        let address = run(server)?;
        timeout(HEADER, async {
            let (connection, _control) = login(&client, address, kind).await?;
            denied(&connection, kind, "127.0.0.1", 443).await?;
            connection.close(0u32.into(), b"");
            let line = loop {
                if let Ok(line) = rx.try_recv() {
                    break line;
                }
                sleep(Duration::from_millis(5)).await;
            };
            assert!(line.starts_with(&format!(
                "fastway_quic protocol={} cc=bbr final=1 ",
                kind.id()
            )));
            assert!(!line.contains("127.0.0.1"));
            anyhow::Ok(())
        })
        .await??;
        peers.push((client, address, kind));
    }
    tx.try_send("busy".to_owned())?;
    for (client, address, kind) in peers {
        timeout(HEADER, async {
            let (connection, _control) = login(&client, address, kind).await?;
            denied(&connection, kind, "127.0.0.1", 443).await?;
            connection.close(0u32.into(), b"");
            anyhow::Ok(())
        })
        .await??;
    }
    assert_eq!(rx.try_recv()?, "busy");
    Ok(())
}

#[tokio::test]
async fn counts_stream_payload_only_when_the_lost_data_is_sent_again() -> Result<()> {
    let kind = Transport::Tuic;
    let (server, client) = configured_peers(kind, Credentials::Valid, Quic::bbr(false)?)?;
    let origin = server.endpoint.local_addr()?;
    let local = client.local_addr()?;
    let relay = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
    let relay_address = relay.local_addr()?;
    let (arm, mut armed) = tokio::sync::oneshot::channel::<()>();
    let (drop_notice, dropped) = tokio::sync::oneshot::channel();
    let forward = async {
        let mut buffer = [0; 65536];
        let mut notice = Some(drop_notice);
        loop {
            let (len, from) = relay.recv_from(&mut buffer).await?;
            let to = if from == origin {
                if (800..1100).contains(&len) && notice.is_some() && armed.try_recv().is_ok() {
                    notice.take().unwrap().send(()).unwrap();
                    continue;
                }
                local
            } else {
                ensure!(from == local);
                origin
            };
            relay.send_to(&buffer[..len], to).await?;
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };
    let check = async {
        let accept = async {
            let incoming = server.endpoint.accept().await.context("missing client")?;
            authenticate(incoming, server.expires, server.grant.clone()).await
        };
        let (peer, (connection, _)) =
            tokio::try_join!(accept, login(&client, relay_address, kind))?;
        let (mut request, mut response) = connection.open_bi().await?;
        request.write_all(b"x").await?;
        request.finish()?;
        let (mut send, mut recv) = peer.connection.accept_bi().await?;
        assert_eq!(recv.read_to_end(1).await?, b"x");
        assert_eq!(peer.connection.stats().path.retransmitted_stream_bytes, 0);
        arm.send(()).unwrap();
        send.write_all(&[42; 800]).await?;
        send.finish()?;
        dropped.await?;
        assert_eq!(response.read_to_end(800).await?, vec![42; 800]);
        assert_eq!(peer.connection.stats().path.retransmitted_stream_bytes, 800);
        Ok::<(), anyhow::Error>(())
    };
    tokio::select! {
        r = forward => r,
        result = timeout(HEADER, check) => result?,
    }
}

#[tokio::test]
async fn private_http3_requires_the_paired_certificate_even_after_mtls() -> Result<()> {
    let (server, client) = peers(Transport::H3, Credentials::Unpaired)?;
    let address = run(server)?;
    let connection = client.connect(address, "127.0.0.1")?.await?;
    timeout(HEADER, connection.closed()).await?;
    assert!(connection.open_bi().await.is_err());
    Ok(())
}

pub(super) fn connect_udp_request(address: SocketAddr, target: &str) -> http::Request<()> {
    http::Request::builder()
        .method(http::Method::CONNECT)
        .extension(h3::ext::Protocol::CONNECT_UDP)
        .uri(format!(
            "https://{address}/.well-known/masque/udp/{target}/"
        ))
        .header("capsule-protocol", "?1")
        .body(())
        .unwrap()
}

#[tokio::test]
async fn native_udp_requires_settings_and_vetted_destination_and_stops_at_revocation() -> Result<()>
{
    use crate::tunnel::datagram::{Ports, Service};
    use h3::ConnectionState;
    use tokio::net::UdpSocket;

    Ports::parse("3478").unwrap().enable()?;
    for datagrams in [false, true] {
        let (server, client) = peers(Transport::H3, Credentials::Privacy)?;
        let address = run(server)?;
        let connection = client.connect(address, "127.0.0.1")?.await?;
        let (mut driver, mut sender) = h3::client::builder()
            .enable_datagram(datagrams)
            .build::<_, _, Bytes>(h3_quinn::Connection::new(connection.clone()))
            .await?;
        let attempts = async {
            while !sender.settings().enable_datagram() {
                time::sleep(Duration::from_millis(1)).await;
            }
            assert!(sender.settings().enable_extended_connect());
            for (path, status) in [
                ("voice.test/3479", StatusCode::FORBIDDEN),
                ("127.0.0.1/3478", StatusCode::FORBIDDEN),
                ("%3A%3A1/3478", StatusCode::FORBIDDEN),
                ("%3A%3A1%252/3478", StatusCode::BAD_REQUEST),
                ("voice.test/3478/extra", StatusCode::BAD_REQUEST),
                ("voice.test/03478", StatusCode::BAD_REQUEST),
            ] {
                let request = connect_udp_request(address, path);
                let mut stream = sender.send_request(request).await?;
                let expected = if datagrams {
                    status
                } else {
                    StatusCode::BAD_REQUEST
                };
                assert_eq!(stream.recv_response().await?.status(), expected);
            }
            Ok::<_, anyhow::Error>(())
        };
        tokio::select! {
            result = timeout(HEADER, attempts) => result??,
            err = driver.wait_idle() => bail!("unexpected HTTP/3 close: {err}"),
        }
    }

    for revoke in [true, false] {
        let (server, client) = peers(Transport::H3, Credentials::Privacy)?;
        let address = server.endpoint.local_addr()?;
        let grant = server.grant.clone().unwrap();
        let echo = UdpSocket::bind("127.0.0.1:0").await?;
        let peer = echo.local_addr()?;
        let gateway = async {
            let incoming = server.endpoint.accept().await.unwrap();
            let mut session = authenticate(incoming, server.expires, server.grant.clone()).await?;
            let Request::Http3(resolver, Some(gateway)) = session.accept().await? else {
                bail!("missing private request")
            };
            let (request, stream) = resolver.resolve_request().await?;
            let flow = gateway.open(
                request,
                stream,
                Service::enabled().unwrap(),
                async |target| {
                    assert_eq!(target, "voice.test:3478");
                    let socket = UdpSocket::bind("127.0.0.1:0").await?;
                    socket.connect(peer).await?;
                    io::Result::Ok(socket)
                },
            );
            tokio::select! {
                result = flow => result?,
                _ = gateway.run() => {},
            }
            session.connection.close(0u32.into(), b"");
            Ok::<_, anyhow::Error>(())
        };
        let run = async {
            let connection = client.connect(address, "127.0.0.1")?.await?;
            let (mut driver, mut sender) = h3::client::builder()
                .enable_datagram(true)
                .build::<_, _, Bytes>(h3_quinn::Connection::new(connection.clone()))
                .await?;
            let exercise = async {
                while !sender.settings().enable_datagram() {
                    time::sleep(Duration::from_millis(1)).await;
                }
                let mut stream = sender
                    .send_request(connect_udp_request(address, "voice.test/3478"))
                    .await?;
                let response = stream.recv_response().await?;
                assert_eq!(response.status(), 200);
                assert_eq!(response.headers()["capsule-protocol"], "?1");
                connection.send_datagram(Bytes::from_static(b"\0\x01unknown"))?;
                connection.send_datagram(Bytes::from_static(b"\0\0voice"))?;
                let mut buf = [0; 64];
                let (size, socket) = echo.recv_from(&mut buf).await?;
                assert_eq!(&buf[..size], b"voice");
                echo.send_to(b"answer", socket).await?;
                assert_eq!(connection.read_datagram().await?, b"\0\0answer"[..]);
                if revoke {
                    grant.revoke();
                } else {
                    time::pause();
                    time::advance(Duration::from_secs(21)).await;
                    time::resume();
                }
                assert!(!grant.valid());
                let _ = connection.send_datagram(Bytes::from_static(b"\0\0late"));
                let _ = echo.send_to(b"late-reply", socket).await;
                assert!(connection.read_datagram().await.is_err());
                assert!(
                    timeout(Duration::from_millis(50), echo.recv_from(&mut buf))
                        .await
                        .is_err()
                );
                Ok::<_, anyhow::Error>(())
            };
            tokio::pin!(exercise);
            tokio::select! {
                result = &mut exercise => result,
                _ = driver.wait_idle() => exercise.await,
            }
        };
        timeout(Duration::from_secs(35), async {
            tokio::try_join!(gateway, run)
        })
        .await??;
    }
    Ok(())
}

#[tokio::test]
async fn private_tcp_connect_aborts_on_unexpected_datagram() -> Result<()> {
    let kind = Transport::H3;
    let (server, client) = peers(kind, Credentials::Privacy)?;
    let address = server.endpoint.local_addr()?;
    let destination = TcpListener::bind("127.0.0.1:0").await?;
    let loopback = destination.local_addr()?;
    let proxy = async {
        let incoming = server.endpoint.accept().await.unwrap();
        let mut session = authenticate(incoming, server.expires, server.grant.clone()).await?;
        let request = session.accept().await?;
        let gateway = session.gateway.as_ref().unwrap();
        let relay = request.serve(async |_| {
            tokio::net::TcpStream::connect(loopback)
                .await
                .and_then(Upstream::tcp)
        });
        tokio::select! {
            result = relay => assert!(result.is_err()),
            _ = gateway.run() => bail!("unexpected connection close"),
        }
        session.connection.closed().await;
        Ok::<_, anyhow::Error>(())
    };
    let peer = async {
        let (connection, _control) = login(&client, address, kind).await?;
        let (mut send, mut recv) = connection.open_bi().await?;
        send.write_all(&header(kind, "service.test", 443)).await?;
        let mut response = [0; 5];
        recv.read_exact(&mut response).await?;
        assert_eq!(response, [1, 3, 0, 0, 0xd9]);
        connection.send_datagram(Bytes::from_static(b"\0\x05unexpected"))?;
        assert!(matches!(
            recv.read_chunk(16, true).await,
            Err(quinn::ReadError::Reset(code)) if code.into_inner() == 0x33
        ));
        assert!(connection.close_reason().is_none());
        connection.close(0u32.into(), b"");
        Ok::<_, anyhow::Error>(())
    };
    timeout(HEADER, async { tokio::try_join!(proxy, peer) }).await??;
    Ok(())
}
