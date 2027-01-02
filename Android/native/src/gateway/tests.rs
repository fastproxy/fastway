use super::*;
use rcgen::{
    BasicConstraints, CertificateParams, CertificateSigningRequestParams, CertifiedIssuer,
    ExtendedKeyUsagePurpose, IsCa, KeyPair,
};
use rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer, server::WebPkiClientVerifier};
use tempfile::tempdir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, duplex},
    net::TcpListener,
    time::timeout,
};
use tokio_rustls::TlsAcceptor;

const OK: &[u8] = b"HTTP/1.1 200 Connection Established\r\n\r\n";

fn issuer() -> CertifiedIssuer<'static, KeyPair> {
    let mut params = CertificateParams::default();
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap()
}

fn sign_client(dir: &Path, ca: &CertifiedIssuer<KeyPair>, expires: time::OffsetDateTime) -> String {
    let pem = String::from_utf8(identity::request(dir).unwrap()).unwrap();
    let mut csr = CertificateSigningRequestParams::from_pem(&pem).unwrap();
    csr.params
        .extended_key_usages
        .push(ExtendedKeyUsagePurpose::ClientAuth);
    csr.params.not_after = expires;
    csr.signed_by(ca).unwrap().pem()
}

fn pair(port: u16, server_ip: &str, mutual: bool) -> (Gateway, TlsAcceptor) {
    pair_at(port, "127.0.0.1", &[server_ip], mutual)
}

fn pair_at(port: u16, gateways: &str, ips: &[&str], mutual: bool) -> (Gateway, TlsAcceptor) {
    let directory = tempdir().unwrap();
    let client_ca = issuer();
    let server_ca = issuer();
    let client = sign_client(
        directory.path(),
        &client_ca,
        time::OffsetDateTime::now_utc() + time::Duration::DAY,
    );
    let gateway = Gateway::load(
        directory.path(),
        gateways,
        [port.into(), 0, 0, 0],
        client.as_bytes(),
        server_ca.pem().as_bytes(),
    )
    .unwrap();

    let builder = ServerConfig::builder_with_protocol_versions(&[&rustls::version::TLS13]);
    let builder = if mutual {
        let mut roots = RootCertStore::empty();
        roots.add(client_ca.der().clone()).unwrap();
        builder.with_client_cert_verifier(
            WebPkiClientVerifier::builder(Arc::new(roots))
                .build()
                .unwrap(),
        )
    } else {
        builder.with_no_client_auth()
    };
    let key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(ips.iter().map(|ip| ip.to_string()).collect::<Vec<_>>())
        .unwrap()
        .signed_by(&key, &server_ca)
        .unwrap();
    let mut server = builder
        .with_single_cert(
            vec![leaf.der().clone()],
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .unwrap();
    server.alpn_protocols = vec![b"http/1.1".to_vec()];
    (gateway, TlsAcceptor::from(Arc::new(server)))
}

fn destination() -> Header {
    Header {
        local: "198.19.255.254:50000".parse().unwrap(),
        remote: "1.1.1.1:443".parse().unwrap(),
        domain: None,
        udp: false,
    }
}

#[test]
fn repeated_requests_keep_the_key_and_mismatched_or_expired_pairings_fail() {
    let dir = tempdir().unwrap();
    let other = tempdir().unwrap();
    let client_ca = issuer();
    let server = issuer().pem();
    let now = time::OffsetDateTime::now_utc();
    let client = sign_client(dir.path(), &client_ca, now + time::Duration::DAY);
    let expired = sign_client(dir.path(), &client_ca, now - time::Duration::DAY);
    identity::request(other.path()).unwrap();
    let load = |path: &Path, cert: &str, ca: &str| {
        Gateway::load(
            path,
            "127.0.0.1",
            [443, 0, 0, 0],
            cert.as_bytes(),
            ca.as_bytes(),
        )
    };
    assert!(load(dir.path(), &client, &server).is_ok());
    assert!(load(other.path(), &client, &server).is_err());
    assert!(load(dir.path(), &expired, &server).is_err());
    assert!(load(dir.path(), &client, &client).is_err());
    assert!(load(dir.path(), &client, &(server.clone() + &server)).is_err());
}

#[test]
fn pairing_accepts_one_address_per_family_and_protects_both_gateway_ips() {
    let (v4, v6) = (
        "1.1.1.1".parse().unwrap(),
        "2606:4700:4700::1111".parse().unwrap(),
    );
    assert_eq!(gateway_ips("1.1.1.1").unwrap(), (v4, None));
    assert_eq!(gateway_ips("2606:4700:4700::1111").unwrap(), (v6, None));
    assert_eq!(
        gateway_ips("2606:4700:4700::1111, 1.1.1.1").unwrap(),
        (v6, Some(v4))
    );
    for input in [
        "",
        "::",
        "ff02::1",
        "fe80::1",
        "::ffff:127.0.0.1",
        "example.com",
        "::1,",
        "[::1]:443",
        "1.1.1.1,2.2.2.2",
        "::1,::2",
        "::1,127.0.0.1,::2",
    ] {
        assert!(gateway_ips(input).is_err(), "{input}");
    }
    let policy = Policy {
        address: v4,
        alternate_ip: Some(v6),
        expires: watch::channel(SystemTime::now()).0,
    };
    for ip in [v4, v6] {
        assert!(!policy.permits(&Header {
            remote: SocketAddr::new(ip, 80),
            ..destination()
        }));
    }
}

#[tokio::test]
async fn public_ipv6_over_mtls_uses_a_verified_gateway_of_either_family() {
    for (listen, gateways) in [
        ("[::1]:0", "::1"),
        ("[::1]:0", "127.0.0.1,::1"),
        ("127.0.0.1:0", "::1,127.0.0.1"),
    ] {
        let listener = TcpListener::bind(listen).await.unwrap();
        let (gateway, acceptor) = pair_at(
            listener.local_addr().unwrap().port(),
            gateways,
            &["::1", "127.0.0.1"],
            true,
        );
        let root = tempdir().unwrap();
        let relay = gateway.start(root.path()).await.unwrap();
        let authority = "[2606:4700:4700::1111]:443";
        let target = Header {
            local: "[fdfe:dcba:9876::1]:50000".parse().unwrap(),
            remote: authority.parse().unwrap(),
            domain: None,
            udp: false,
        };
        let (mut app, stream) = duplex(4096);
        let task = tokio::spawn(relay.relay(target, stream));
        timeout(Duration::from_secs(4), async {
            app.write_all(b"request").await.unwrap();
            let (socket, _) = listener.accept().await.unwrap();
            let mut tls = acceptor.accept(socket).await.unwrap();
            read_connect(&mut tls, authority).await;
            tls.write_all(OK).await.unwrap();
            let mut bytes = [0; 7];
            tls.read_exact(&mut bytes).await.unwrap();
            assert_eq!(&bytes, b"request");
            tls.write_all(b"success").await.unwrap();
            app.read_exact(&mut bytes).await.unwrap();
            assert_eq!(&bytes, b"success");
        })
        .await
        .unwrap();
        task.abort();
    }
}

#[tokio::test]
async fn unsupported_targets_do_not_dial_the_gateway() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (gateway, _) = pair(listener.local_addr().unwrap().port(), "127.0.0.1", true);
    let root = tempdir().unwrap();
    let relay = gateway.start(root.path()).await.unwrap();
    for target in [
        Header {
            udp: true,
            ..destination()
        },
        Header {
            remote: "1.1.1.1:22".parse().unwrap(),
            ..destination()
        },
        Header {
            remote: "10.0.0.1:80".parse().unwrap(),
            ..destination()
        },
        Header {
            remote: "[::1]:443".parse().unwrap(),
            ..destination()
        },
        Header {
            remote: "[fdfe:dcba:9876::2]:443".parse().unwrap(),
            ..destination()
        },
        Header {
            remote: "[::ffff:10.0.0.1]:443".parse().unwrap(),
            ..destination()
        },
        Header {
            remote: "[2606:4700:4700::1111]:22".parse().unwrap(),
            ..destination()
        },
        Header {
            remote: "[2606:4700:4700::1111]:443".parse().unwrap(),
            udp: true,
            ..destination()
        },
        Header {
            domain: Some("host.local".to_string()),
            ..destination()
        },
    ] {
        assert!(
            timeout(
                Duration::from_secs(1),
                relay.clone().relay(target, duplex(4096).0)
            )
            .await
            .unwrap()
            .is_err()
        );
    }
    assert!(
        timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn no_connect_without_server_ip_verification_and_client_auth() {
    for (ip, mutual) in [("127.0.0.2", true), ("127.0.0.1", false)] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (gateway, acceptor) = pair(listener.local_addr().unwrap().port(), ip, mutual);
        let root = tempdir().unwrap();
        let relay = gateway.start(root.path()).await.unwrap();
        let server = async {
            let (socket, _) = listener.accept().await.unwrap();
            if let Ok(mut stream) = acceptor.accept(socket).await {
                assert!(!matches!(stream.read(&mut [0]).await, Ok(1)));
            }
        };
        let (outcome, ()) = timeout(Duration::from_secs(3), async {
            tokio::join!(relay.relay(destination(), duplex(4096).0), server)
        })
        .await
        .unwrap();
        assert!(outcome.is_err());
    }
}

#[tokio::test]
async fn connect_denial_sends_no_payload_and_active_stream_stops_at_expiry() {
    for reject in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (gateway, acceptor) = pair(listener.local_addr().unwrap().port(), "127.0.0.1", true);
        let root = tempdir().unwrap();
        let relay = gateway.start(root.path()).await.unwrap();
        let (mut app, stream) = duplex(4096);
        app.write_all(b"payload").await.unwrap();
        let task = tokio::spawn(relay.clone().relay(destination(), stream));
        let (socket, _) = timeout(Duration::from_secs(3), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut tls = acceptor.accept(socket).await.unwrap();
        read_connect(&mut tls, "1.1.1.1:443").await;
        if reject {
            tls.write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
        } else {
            tls.write_all(OK).await.unwrap();
            let mut bytes = [0; 7];
            tls.read_exact(&mut bytes).await.unwrap();
            assert_eq!(&bytes, b"payload");
            relay
                .policy
                .expires
                .send_replace(SystemTime::now() + Duration::from_millis(100));
        }
        let error = timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        if !reject {
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
            assert!(relay.relay(destination(), duplex(4096).0).await.is_err());
        }
        assert!(!matches!(tls.read(&mut [0]).await, Ok(1)));
        assert!(
            timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );
    }
}

async fn read_connect(stream: &mut (impl AsyncRead + Unpin), authority: &str) {
    let request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n");
    let mut bytes = vec![0; request.len()];
    stream.read_exact(&mut bytes).await.unwrap();
    assert_eq!(bytes, request.as_bytes());
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn packet_fd_routes_virtual_name_over_mtls_and_pipe_eof_stops_worker() {
    packet_flow(false).await;
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn packet_fd_routes_native_ipv6_over_mtls() {
    packet_flow(true).await;
}

#[cfg(target_os = "macos")]
async fn packet_flow(native_ipv6: bool) {
    use etherparse::{PacketBuilder, PacketHeaders, TransportHeader};
    use std::net::Ipv6Addr;
    use std::{
        os::{fd::AsRawFd, unix::net::UnixDatagram},
        thread,
    };

    const LOCAL: [u8; 4] = [198, 19, 255, 254];
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (gateway, acceptor) = pair(listener.local_addr().unwrap().port(), "127.0.0.1", true);
    let _serial = crate::session::SESSION_TEST.lock().await;
    let root = tempdir().unwrap();
    let (tun, peer) = UnixDatagram::pair().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let (reader, writer) = io::pipe().unwrap();
    let worker = thread::spawn(move || {
        let result = crate::session::run(
            root.path(),
            12,
            Some(gateway),
            tun.as_raw_fd(),
            reader.as_raw_fd(),
            |_| Ok(true),
        );
        tun.local_addr().unwrap();
        result
    });

    let mut frame = Vec::new();
    let query =
        b"\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x03tun\x07example\x00\x00\x01\x00\x01";
    PacketBuilder::ipv4(LOCAL, [198, 18, 0, 1], 64)
        .udp(44444, 53)
        .write(&mut frame, query)
        .unwrap();
    peer.send(&frame).unwrap();
    let mut buf = [0; 1500];
    let n = peer.recv(&mut buf).unwrap();
    let address: [u8; 4] = buf[n - 4..n].try_into().unwrap();
    assert_eq!(&address[..2], &[198, 18]);
    let ip = || {
        if native_ipv6 {
            PacketBuilder::ipv6(
                "fdfe:dcba:9876::1".parse::<Ipv6Addr>().unwrap().octets(),
                "2606:4700:4700::1111".parse::<Ipv6Addr>().unwrap().octets(),
                64,
            )
        } else {
            PacketBuilder::ipv4(LOCAL, address, 64)
        }
    };
    frame.clear();
    ip().tcp(45555, 443, 42, 32768)
        .syn()
        .write(&mut frame, &[])
        .unwrap();
    peer.send(&frame).unwrap();
    let n = peer.recv(&mut buf).unwrap();
    let Some(TransportHeader::Tcp(ack)) =
        PacketHeaders::from_ip_slice(&buf[..n]).unwrap().transport
    else {
        panic!("missing SYN ACK")
    };
    frame.clear();
    ip().tcp(45555, 443, 43, 32768)
        .ack(ack.sequence_number.wrapping_add(1))
        .psh()
        .write(&mut frame, b"request")
        .unwrap();
    peer.send(&frame).unwrap();
    timeout(Duration::from_secs(3), async {
        let (socket, _) = listener.accept().await.unwrap();
        let mut tls = acceptor.accept(socket).await.unwrap();
        let authority = if native_ipv6 {
            "[2606:4700:4700::1111]:443"
        } else {
            "tun.example:443"
        };
        read_connect(&mut tls, authority).await;
        tls.write_all(OK).await.unwrap();
        let mut bytes = [0; 7];
        tls.read_exact(&mut bytes).await.unwrap();
        assert_eq!(&bytes, b"request");
        tls.write_all(b"response").await.unwrap();
        loop {
            let n = peer.recv(&mut buf).unwrap();
            let body = PacketHeaders::from_ip_slice(&buf[..n])
                .unwrap()
                .payload
                .slice();
            if !body.is_empty() {
                assert_eq!(body, b"response");
                break;
            }
        }
    })
    .await
    .unwrap();
    drop(writer);
    assert_eq!(
        worker.join().unwrap().unwrap(),
        crate::session::Exit::Stopped
    );
}
