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
}

fn peers(kind: Transport, credentials: Credentials) -> Result<(Listener, Endpoint)> {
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
        client_ca: device.der().clone(),
        cert: server.der().clone(),
        key: PrivatePkcs8KeyDer::from(server_key.serialize_der()),
    };
    let listener = Listener::bind("127.0.0.1:0".parse()?, identity)?;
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
            let mut session = authenticate(incoming, server.expires).await?;
            session
                .accept()
                .await?
                .serve(async |_| TcpStream::connect(loopback).await)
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
    for expiry in [Credentials::ShortServer, Credentials::ShortDevice] {
        let kind = Transport::Tuic;
        let (server, client) = peers(kind, expiry)?;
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
