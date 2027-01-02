use std::io;

use anyhow::Context;
use bytes::Bytes;
use quinn::{
    crypto::rustls::QuicServerConfig,
    rustls::{
        self, RootCertStore, crypto::ring, pki_types::PrivatePkcs8KeyDer,
        server::WebPkiClientVerifier,
    },
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};
use xray_transport::{SocketHandle, SocketProtector};

use super::*;

fn peer(
    kind: Transport,
    ip: &str,
    require_client: bool,
    alpn: &[u8],
) -> Result<(Endpoint, Client)> {
    let (endpoint, remote, identity) = pair(ip, require_client, alpn)?;
    Ok((
        endpoint,
        Client::new(kind, remote, identity.quic_config()?)?,
    ))
}

fn masque_peer() -> Result<(Endpoint, Client)> {
    let (endpoint, remote, identity) = pair("127.0.0.1", true, b"h3")?;
    Ok((endpoint, Client::masque(remote, identity)?))
}

fn pair(ip: &str, require_client: bool, alpn: &[u8]) -> Result<(Endpoint, Endpoints, Identity)> {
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
    server.alpn_protocols = vec![alpn.to_vec()];
    let mut config =
        quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(server)?));
    let mut transport = TransportConfig::default();
    transport.max_idle_timeout(Some(Duration::from_secs(300).try_into()?));
    config.transport_config(Arc::new(transport));
    let bind = if ip == "::1" {
        "[::1]:0"
    } else {
        "127.0.0.1:0"
    };
    let endpoint = Endpoint::server(config, bind.parse()?)?;
    let remote = Endpoints {
        primary: endpoint.local_addr()?,
        alternate: None,
    };
    Ok((endpoint, remote, identity))
}

struct Refuse;

impl SocketProtector for Refuse {
    fn protect(&self, _: SocketHandle) -> io::Result<()> {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}

#[tokio::test]
async fn refuses_unprotected_socket_wrong_ip_wrong_protocol_or_missing_device_auth() -> Result<()> {
    let target = Destination::new("target.test", 443)?;
    let (server, client) = peer(Transport::H3, "127.0.0.1", true, b"h3")?;
    let protected = Arc::new(TransportDialer::system()?.with_socket_protector(Arc::new(Refuse)));
    let result = timeout(
        Duration::from_secs(1),
        client.connect(&target, &protected, &mut false),
    )
    .await?;
    assert!(matches!(result, Err(Failure::Quic)));
    assert!(
        timeout(Duration::from_millis(50), server.accept())
            .await
            .is_err()
    );
    for (ip, mtls, alpn) in [
        ("127.0.0.2", true, b"h3".as_slice()),
        ("127.0.0.1", true, b"other"),
        ("127.0.0.1", false, b"h3"),
    ] {
        let (server, client) = peer(Transport::H3, ip, mtls, alpn)?;
        let dialer = Arc::new(TransportDialer::system()?);
        let accept = async {
            let incoming = server.accept().await.context("missing handshake")?;
            if let Ok(conn) = incoming.await {
                assert!(conn.accept_bi().await.is_err());
            }
            Ok::<_, anyhow::Error>(())
        };
        let mut waited = false;
        let (outcome, accepted) = timeout(Duration::from_secs(3), async {
            tokio::join!(client.connect(&target, &dialer, &mut waited), accept)
        })
        .await?;
        accepted?;
        assert!(matches!(outcome, Err(Failure::Quic)));
    }
    Ok(())
}

async fn login(server: &Endpoint, kind: Transport) -> Result<Connection> {
    let connection = server.accept().await.context("missing handshake")?.await?;
    match kind {
        Transport::Tuic => {
            let mut auth = connection.accept_uni().await?;
            let request = auth.read_to_end(50).await?;
            assert_eq!(request.len(), 50);
            assert_eq!(&request[..2], &[5, 0]);
            let mut credentials = [0; 48];
            connection
                .export_keying_material(&mut credentials, b"EXPORTER-fastway-tuic-v5", b"")
                .unwrap();
            let mut token = [0; 32];
            connection
                .export_keying_material(&mut token, &request[2..18], &credentials[16..])
                .unwrap();
            assert!(request[18..] == token);
        }
        Transport::Tuic4 => {
            let request = connection.accept_uni().await?.read_to_end(34).await?;
            assert_eq!(&request[..2], &[4, 0]);
            let mut token = [0; 32];
            connection
                .export_keying_material(&mut token, b"EXPORTER-fastway-tuic-v4", b"")
                .unwrap();
            assert!(request[2..] == *blake3::hash(&token).as_bytes());
        }
        Transport::Hysteria => {
            let (mut send, mut recv) = connection.accept_bi().await?;
            let mut request = [0; 31];
            recv.read_exact(&mut request).await?;
            assert_eq!(request[0], 3);
            assert_eq!(&request[17..], b"\0\x0cfastway-mtls");
            request[0] = 1;
            request[18] = 0;
            send.write_all(&request[..19]).await?;
        }
        _ => unreachable!(),
    }
    Ok(connection)
}

async fn request(
    conn: &Connection,
    kind: Transport,
    denied: bool,
) -> Result<(SendStream, RecvStream)> {
    let (mut send, mut recv) = conn.accept_bi().await?;
    let mut header = vec![0; if kind == Transport::Hysteria { 16 } else { 17 }];
    recv.read_exact(&mut header).await?;
    let (prefix, reply) = match kind {
        Transport::Tuic => (
            b"\x05\x01\0\x0b".as_slice(),
            if denied { vec![1] } else { vec![0] },
        ),
        Transport::Tuic4 => (b"\x04\x01\0\x0b".as_slice(), vec![4, 255, u8::from(denied)]),
        Transport::Hysteria => (
            b"\0\0\x0b".as_slice(),
            vec![u8::from(!denied), 0, 0, 0, 0, 0, 0],
        ),
        _ => unreachable!(),
    };
    assert_eq!(&header[..prefix.len()], prefix);
    assert_eq!(&header[prefix.len()..], b"target.test\x01\xbb");
    send.write_all(&reply).await?;
    Ok((send, recv))
}

#[tokio::test]
async fn raw_quic_protocols_acknowledge_each_flow_and_drain_previous_network() -> Result<()> {
    for kind in [Transport::Tuic, Transport::Tuic4, Transport::Hysteria] {
        let (server, client) = peer(kind, "127.0.0.1", true, kind.alpn())?;
        let gateway = async {
            let old = login(&server, kind).await?;
            let (mut send, mut recv) = request(&old, kind, false).await?;
            let (mut denied, _) = request(&old, kind, true).await?;
            denied.finish()?;
            let (mut resumed, _) = request(&old, kind, false).await?;
            resumed.write_all(b"reused").await?;
            resumed.finish()?;
            let new = login(&server, kind).await?;
            let (mut fresh, _) = request(&new, kind, false).await?;
            fresh.write_all(b"fresh").await?;
            fresh.finish()?;
            assert_eq!(recv.read_to_end(16).await?, b"old");
            send.write_all(b"drained").await?;
            send.finish()?;
            old.closed().await;
            Ok::<_, anyhow::Error>(())
        };
        let run = async move {
            let first = Arc::new(TransportDialer::system()?);
            let second = Arc::new(TransportDialer::system()?);
            let target = Destination::new("target.test", 443)?;
            let (mut old, reused) = client.connect(&target, &first, &mut false).await?;
            assert!(!reused);
            let denied = client.connect(&target, &first, &mut false).await;
            assert!(matches!(denied, Err(Failure::Connect)));
            let (mut recovered, reused) = client.connect(&target, &first, &mut false).await?;
            assert!(reused);
            let mut response = Vec::new();
            recovered.read_to_end(&mut response).await?;
            assert_eq!(response, b"reused");
            response.clear();
            let (mut new, reused) = client.connect(&target, &second, &mut false).await?;
            assert!(!reused);
            new.read_to_end(&mut response).await?;
            assert_eq!(response, b"fresh");
            old.write_all(b"old").await?;
            old.shutdown().await?;
            response.clear();
            old.read_to_end(&mut response).await?;
            assert_eq!(response, b"drained");
            Ok::<_, anyhow::Error>(())
        };
        timeout(CONNECT, async { tokio::try_join!(run, gateway) }).await??;
    }
    Ok(())
}

#[tokio::test]
async fn http3_multiplexes_distinct_authorities_before_any_reply() -> Result<()> {
    let (server, client) = peer(Transport::H3, "127.0.0.1", true, b"h3")?;
    let gateway = async {
        let connection = server.accept().await.context("missing handshake")?.await?;
        let mut h3 =
            h3::server::Connection::<_, Bytes>::new(h3_quinn::Connection::new(connection.clone()))
                .await?;
        let mut requests = Vec::new();
        for _ in 0..2 {
            let (request, stream) = h3
                .accept()
                .await?
                .context("missing request")?
                .resolve_request()
                .await?;
            assert_eq!(request.method(), http::Method::CONNECT);
            assert!(request.uri().scheme().is_none());
            assert!(request.uri().path_and_query().is_none());
            assert!(
                request
                    .headers()
                    .keys()
                    .all(|name| matches!(name.as_str(), "user-agent" | "accept-encoding"))
            );
            requests.push((request.uri().authority().unwrap().to_string(), stream));
        }
        for (name, mut stream) in requests.into_iter().rev() {
            stream.send_response(http::Response::new(())).await?;
            stream.send_data(Bytes::from(name)).await?;
            stream.finish().await?;
        }
        let (_, mut denied) = h3
            .accept()
            .await?
            .context("missing request")?
            .resolve_request()
            .await?;
        denied
            .send_response(http::Response::builder().status(403).body(())?)
            .await?;
        denied.finish().await?;
        connection.closed().await;
        Ok::<_, anyhow::Error>(())
    };
    let run = async move {
        let network = Arc::new(TransportDialer::system()?);
        let connect = async |name: &str| -> Result<bool> {
            let target = Destination::new(name, 443)?;
            let (mut stream, reused) = client.connect(&target, &network, &mut false).await?;
            let mut reply = String::new();
            stream.read_to_string(&mut reply).await?;
            assert_eq!(reply, format!("{name}:443"));
            Ok(reused)
        };
        let (a, b) = tokio::try_join!(connect("first.test"), connect("second.test"))?;
        assert_ne!(a, b);
        let target = Destination::new("denied.test", 443)?;
        assert!(matches!(
            client.connect(&target, &network, &mut false).await,
            Err(Failure::Connect)
        ));
        Ok::<_, anyhow::Error>(())
    };
    timeout(CONNECT, async { tokio::try_join!(run, gateway) }).await??;
    Ok(())
}

#[tokio::test]
async fn h3_reuses_recent_transfer_then_replaces_idle_parent_without_breaking_active_stream()
-> Result<()> {
    let (server, client) = peer(Transport::H3, "127.0.0.1", true, b"h3")?;
    let gateway = async {
        let first = server
            .accept()
            .await
            .context("missing first session")?
            .await?;
        let mut h3 =
            h3::server::Connection::<_, Bytes>::new(h3_quinn::Connection::new(first.clone()))
                .await?;
        let (_, mut held) = h3.accept().await?.unwrap().resolve_request().await?;
        held.send_response(http::Response::new(())).await?;
        held.send_data(Bytes::from_static(b"first")).await?;
        let (_, mut reused) = h3.accept().await?.unwrap().resolve_request().await?;
        reused.send_response(http::Response::new(())).await?;
        reused.finish().await?;
        let next = server
            .accept()
            .await
            .context("missing replacement")?
            .await?;
        let mut other =
            h3::server::Connection::<_, Bytes>::new(h3_quinn::Connection::new(next.clone()))
                .await?;
        let (_, mut fresh) = other.accept().await?.unwrap().resolve_request().await?;
        fresh.send_response(http::Response::new(())).await?;
        fresh.finish().await?;
        held.send_data(Bytes::from_static(b"drained")).await?;
        held.finish().await?;
        next.closed().await;
        Ok::<_, anyhow::Error>(())
    };
    let run = async move {
        let network = Arc::new(TransportDialer::system()?);
        let target = Destination::new("target.test", 443)?;
        let (mut held, reused) = client.connect(&target, &network, &mut false).await?;
        assert!(!reused);
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(55)).await;
        tokio::time::resume();
        let mut payload = [0; 5];
        held.read_exact(&mut payload).await?;
        assert_eq!(&payload, b"first");
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(65)).await;
        tokio::time::resume();
        let (_second, reused) = client.connect(&target, &network, &mut false).await?;
        assert!(reused);
        tokio::time::pause();
        tokio::time::advance(H3_IDLE + Duration::from_secs(1)).await;
        tokio::time::resume();
        let (_third, reused) = client.connect(&target, &network, &mut false).await?;
        assert!(!reused);
        let mut drained = Vec::new();
        held.read_to_end(&mut drained).await?;
        assert_eq!(drained, b"drained");
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(220), async {
        tokio::try_join!(run, gateway)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn cancelled_http3_request_releases_sender_and_never_replays_the_authority() -> Result<()> {
    let (server, client) = peer(Transport::H3, "127.0.0.1", true, b"h3")?;
    let (accepted, ready) = tokio::sync::oneshot::channel();
    let gateway = async {
        let connection = server.accept().await.context("missing handshake")?.await?;
        let mut h3 =
            h3::server::Connection::<_, Bytes>::new(h3_quinn::Connection::new(connection.clone()))
                .await?;
        let (request, _held) = h3
            .accept()
            .await?
            .context("first CONNECT missing")?
            .resolve_request()
            .await?;
        assert_eq!(request.uri().authority().unwrap(), "cancelled.test:443");
        accepted.send(()).unwrap();
        let (second, mut response) = h3
            .accept()
            .await?
            .context("next CONNECT missing")?
            .resolve_request()
            .await?;
        assert_eq!(second.uri().authority().unwrap(), "next.test:443");
        response.send_response(http::Response::new(())).await?;
        response.send_data(Bytes::from_static(b"next")).await?;
        response.finish().await?;
        connection.closed().await;
        Ok::<_, anyhow::Error>(())
    };
    let run = async move {
        let network = Arc::new(TransportDialer::system()?);
        let target = Destination::new("cancelled.test", 443)?;
        let mut waited = false;
        tokio::select! {
            _ = client.connect(&target, &network, &mut waited) => bail!("early CONNECT success or error"),
            result = ready => result?,
        }
        let next = Destination::new("next.test", 443)?;
        let (mut stream, reused) = client.connect(&next, &network, &mut false).await?;
        assert!(reused);
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await?;
        assert_eq!(reply, "next");
        Ok::<_, anyhow::Error>(())
    };
    timeout(CONNECT, async { tokio::try_join!(run, gateway) }).await??;
    Ok(())
}

#[tokio::test]
async fn ordinary_h3_has_no_masque_associations() -> Result<()> {
    let (endpoint, client) = peer(Transport::H3, "127.0.0.1", true, b"h3")?;
    let network = Arc::new(TransportDialer::system()?);
    let target = Destination::new("voice.test", 3478)?;
    assert!(client.connect_udp(&target, &network).await.is_err());
    assert!(
        timeout(Duration::from_millis(50), endpoint.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn connect_udp_negotiates_before_target_and_never_falls_back_to_streams() -> Result<()> {
    let network = Arc::new(TransportDialer::system()?);
    let target = Destination::new("voice.test", 3478)?;
    for (extended, datagrams, status, capsule) in [
        (false, true, 200, true),
        (true, false, 200, true),
        (true, true, 403, true),
        (true, true, 200, false),
    ] {
        let (server, client) = masque_peer()?;
        let gateway = async {
            let connection = server.accept().await.unwrap().await?;
            let mut http = h3::server::builder()
                .enable_extended_connect(extended)
                .enable_datagram(datagrams)
                .build::<_, Bytes>(h3_quinn::Connection::new(connection.clone()))
                .await?;
            if extended && datagrams {
                let (_, mut stream) = http.accept().await?.unwrap().resolve_request().await?;
                let mut builder = http::Response::builder().status(status);
                if capsule {
                    builder = builder.header("capsule-protocol", "?1");
                }
                stream.send_response(builder.body(())?).await?;
                stream.finish().await?;
            }
            tokio::select! {
                request = http.accept() => assert!(!matches!(request, Ok(Some(_)))),
                datagram = connection.read_datagram() => assert!(datagram.is_err()),
                _ = tokio::time::sleep(Duration::from_millis(150)) => {},
            }
            Ok::<_, anyhow::Error>(())
        };
        let open = async {
            assert!(client.connect_udp(&target, &network).await.is_err());
            Ok::<_, anyhow::Error>(())
        };
        timeout(CONNECT, async { tokio::try_join!(open, gateway) }).await??;
    }
    Ok(())
}

#[tokio::test]
async fn cancelled_connect_udp_retires_only_future_reuse_without_replaying_the_target() -> Result<()>
{
    let (server, client) = masque_peer()?;
    let (seen, pending) = tokio::sync::oneshot::channel();
    let gateway = async {
        let old = server.accept().await.unwrap().await?;
        let mut http = h3::server::builder()
            .enable_extended_connect(true)
            .enable_datagram(true)
            .build::<_, Bytes>(h3_quinn::Connection::new(old.clone()))
            .await?;
        let mut streams = Vec::new();
        for (name, status) in [("active", 200), ("denied", 403), ("pending", 0)] {
            let (request, mut stream) = http.accept().await?.unwrap().resolve_request().await?;
            assert_eq!(
                request.uri().path(),
                format!("/.well-known/masque/udp/{name}.test/443/")
            );
            if status != 0 {
                stream
                    .send_response(
                        http::Response::builder()
                            .status(status)
                            .header("capsule-protocol", "?1")
                            .body(())?,
                    )
                    .await?;
            }
            streams.push(stream);
        }
        seen.send(()).unwrap();
        let new = tokio::select! {
            _ = http.accept() => panic!("reused an unresponsive HTTP/3 connection"),
            next = server.accept() => next.unwrap().await?,
        };
        let mut replacement = h3::server::builder()
            .enable_extended_connect(true)
            .enable_datagram(true)
            .build::<_, Bytes>(h3_quinn::Connection::new(new.clone()))
            .await?;
        let (request, mut stream) = replacement
            .accept()
            .await?
            .unwrap()
            .resolve_request()
            .await?;
        assert_eq!(
            request.uri().path(),
            "/.well-known/masque/udp/fresh.test/443/"
        );
        stream
            .send_response(
                http::Response::builder()
                    .header("capsule-protocol", "?1")
                    .body(())?,
            )
            .await?;
        assert_eq!(old.read_datagram().await?, b"\0\0active"[..]);
        assert_eq!(new.read_datagram().await?, b"\0\0fresh"[..]);
        new.send_datagram(Bytes::from_static(b"\0\0ok"))?;
        new.closed().await;
        Ok::<_, anyhow::Error>(())
    };
    let run = async move {
        let network = Arc::new(TransportDialer::system()?);
        let active = client
            .connect_udp(&Destination::new("active.test", 443)?, &network)
            .await?;
        assert!(
            client
                .connect_udp(&Destination::new("denied.test", 443)?, &network)
                .await
                .is_err()
        );
        let target = Destination::new("pending.test", 443)?;
        tokio::select! {
            _ = client.connect_udp(&target, &network) => panic!("expected an unanswered CONNECT-UDP"),
            result = pending => result?,
        }
        let fresh = client
            .connect_udp(&Destination::new("fresh.test", 443)?, &network)
            .await?;
        active.send(b"active").await?;
        fresh.send(b"fresh").await?;
        assert_eq!(fresh.recv().await?, b"ok"[..]);
        Ok::<_, anyhow::Error>(())
    };
    timeout(CONNECT, async { tokio::try_join!(run, gateway) }).await??;
    Ok(())
}

#[tokio::test]
async fn connect_udp_multiplexes_native_packets_and_observes_control_close() -> Result<()> {
    let (server, client) = masque_peer()?;
    let remote = client.endpoints.primary;
    let gateway = async {
        let connection = server.accept().await.unwrap().await?;
        let mut http = h3::server::builder()
            .enable_extended_connect(true)
            .enable_datagram(true)
            .build::<_, Bytes>(h3_quinn::Connection::new(connection.clone()))
            .await?;
        let mut requests = Vec::new();
        for (id, name) in ["alpha.test", "beta.test"].into_iter().enumerate() {
            let (request, mut stream) = http.accept().await?.unwrap().resolve_request().await?;
            assert_eq!(request.method(), http::Method::CONNECT);
            assert_eq!(request.uri().scheme_str(), Some("https"));
            assert_eq!(request.uri().authority().unwrap(), &remote.to_string());
            assert_eq!(
                request.uri().path(),
                format!("/.well-known/masque/udp/{name}/3478/")
            );
            assert_eq!(
                request.extensions().get::<h3::ext::Protocol>(),
                Some(&h3::ext::Protocol::CONNECT_UDP)
            );
            assert_eq!(request.headers()["capsule-protocol"], "?1");
            assert_eq!(stream.id().into_inner(), (id * 4) as u64);
            stream
                .send_response(
                    http::Response::builder()
                        .header("capsule-protocol", "?1")
                        .body(())?,
                )
                .await?;
            requests.push(stream);
        }
        let mut frames = [
            connection.read_datagram().await?,
            connection.read_datagram().await?,
        ];
        frames.sort();
        assert_eq!(frames[0], b"\0\0alpha"[..]);
        assert_eq!(frames[1], b"\x01\x00"[..]);
        for packet in [
            b"\x02\0ignored".as_slice(),
            b"\x01\x01bad",
            b"\x01\0beta",
            b"\0\0first",
        ] {
            connection.send_datagram(Bytes::copy_from_slice(packet))?;
        }
        assert_eq!(connection.read_datagram().await?, b"\0\0close"[..]);
        requests[0].finish().await?;
        assert_eq!(connection.read_datagram().await?, b"\x01\0next"[..]);
        connection.send_datagram(Bytes::from_static(b"\x01\0ok"))?;
        connection.closed().await;
        Ok::<_, anyhow::Error>(())
    };
    let run = async move {
        let network = Arc::new(TransportDialer::system()?);
        let a = client
            .connect_udp(&Destination::new("alpha.test", 3478)?, &network)
            .await?;
        let b = client
            .connect_udp(&Destination::new("beta.test", 3478)?, &network)
            .await?;
        assert!(
            a.send(&[0; 4096])
                .await
                .unwrap_err()
                .is::<crate::outbound::datagram::DatagramTooLarge>()
        );
        a.send(b"alpha").await?;
        b.send(&[]).await?;
        assert_eq!(a.recv().await?, b"first"[..]);
        assert_eq!(b.recv().await?, b"beta"[..]);
        a.send(b"close").await?;
        assert!(a.recv().await.is_err());
        assert!(a.send(b"late").await.is_err());
        b.send(b"next").await?;
        assert_eq!(b.recv().await?, b"ok"[..]);
        Ok::<_, anyhow::Error>(())
    };
    timeout(CONNECT, async { tokio::try_join!(run, gateway) }).await??;
    Ok(())
}

#[tokio::test]
async fn connect_udp_uses_verified_alternate_and_escaped_ipv6_literal() -> Result<()> {
    let (server, mut endpoints, identity) = pair("::1", true, b"h3")?;
    let addr = endpoints.primary;
    let stalled = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, addr.port()))?;
    endpoints.primary = stalled.local_addr()?;
    endpoints.alternate = Some(addr.ip());
    let client = Client::masque(endpoints, identity)?;
    let gateway = async {
        let connection = server.accept().await.unwrap().await?;
        let mut http = h3::server::builder()
            .enable_extended_connect(true)
            .enable_datagram(true)
            .build::<_, Bytes>(h3_quinn::Connection::new(connection.clone()))
            .await?;
        let (request, mut stream) = http.accept().await?.unwrap().resolve_request().await?;
        assert_eq!(request.uri().authority().unwrap(), &addr.to_string());
        assert_eq!(
            request.uri().path(),
            "/.well-known/masque/udp/2606%3A4700%3A4700%3A%3A1111/443/"
        );
        stream
            .send_response(
                http::Response::builder()
                    .header("capsule-protocol", "?1")
                    .body(())?,
            )
            .await?;
        assert_eq!(connection.read_datagram().await?, b"\x00\x00test"[..]);
        connection.send_datagram(Bytes::from_static(b"\x00\x00ok"))?;
        connection.closed().await;
        Ok::<_, anyhow::Error>(())
    };
    let run = async move {
        let network = Arc::new(TransportDialer::system()?);
        let target = Destination::new("2606:4700:4700::1111", 443)?;
        let stream = client.connect_udp(&target, &network).await?;
        stream.send(b"test").await?;
        assert_eq!(stream.recv().await?, b"ok"[..]);
        Ok::<_, anyhow::Error>(())
    };
    timeout(CONNECT, async { tokio::try_join!(run, gateway) }).await??;
    Ok(())
}
