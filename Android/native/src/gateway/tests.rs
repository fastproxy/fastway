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
        "127.0.0.1",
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
    let leaf = CertificateParams::new(vec![server_ip.to_string()])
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
    use etherparse::{PacketBuilder, PacketHeaders, TransportHeader};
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
    frame.clear();
    PacketBuilder::ipv4(LOCAL, address, 64)
        .tcp(45555, 443, 42, 32768)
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
    PacketBuilder::ipv4(LOCAL, address, 64)
        .tcp(45555, 443, 43, 32768)
        .ack(ack.sequence_number.wrapping_add(1))
        .psh()
        .write(&mut frame, b"request")
        .unwrap();
    peer.send(&frame).unwrap();
    timeout(Duration::from_secs(3), async {
        let (socket, _) = listener.accept().await.unwrap();
        let mut tls = acceptor.accept(socket).await.unwrap();
        read_connect(&mut tls, "tun.example:443").await;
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
