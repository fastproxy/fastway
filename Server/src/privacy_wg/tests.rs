use super::*;
use rustls::{ClientConfig, RootCertStore, crypto::ring, pki_types::PrivatePkcs8KeyDer};
use tokio_rustls::TlsConnector;

const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;
const QUIET: Duration = Duration::from_millis(35);
type Client = tokio_rustls::client::TlsStream<TcpStream>;

struct Pair {
    address: SocketAddr,
    backend: UdpSocket,
    tls: TlsConnector,
    grant: Grant,
    worker: tokio::task::JoinHandle<Result<()>>,
}

impl Pair {
    async fn start() -> Result<Self> {
        let device = rcgen::generate_simple_self_signed(vec!["device.test".into()])?;
        let server = rcgen::generate_simple_self_signed(vec![LOCAL.to_string()])?;
        let mut ca = RootCertStore::empty();
        ca.add(server.cert.der().clone())?;
        let client = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_root_certificates(ca)
            .with_client_auth_cert(
                vec![device.cert.der().clone()],
                PrivatePkcs8KeyDer::from(device.signing_key.serialize_der()).into(),
            )?;
        let identity = Identity {
            client_ca: device.cert.der().clone(),
            cert: server.cert.der().clone(),
            key: PrivatePkcs8KeyDer::from(server.signing_key.serialize_der()),
        };
        let grant = Grant::for_test(
            device.cert.der().clone(),
            Instant::now() + Duration::from_secs(60),
        );
        let backend = UdpSocket::bind((LOCAL, 0)).await?;
        let listener = Listener::bind(SocketAddrV4::new(LOCAL, 0), identity).await?;
        let address = listener.tcp.local_addr()?;
        let worker = tokio::spawn(listener.run(
            backend.local_addr()?.port(),
            grant.clone(),
            Arc::new(Semaphore::new(2)),
            Arc::default(),
        ));
        Ok(Self {
            address,
            backend,
            tls: TlsConnector::from(Arc::new(client)),
            grant,
            worker,
        })
    }

    async fn connect(&self, accept: bool) -> Result<(Client, UdpSocket, wire::Keys)> {
        let socket = TcpStream::connect(self.address).await?;
        let mut tls = self.tls.connect(LOCAL.into(), socket).await?;
        tls.write_all(wire::OPEN).await?;
        tls.flush().await?;
        let mut reply = [0; wire::READY.len()];
        tls.read_exact(&mut reply).await?;
        assert_eq!(reply, wire::READY);
        let keys = wire::Keys::derive(tls.get_ref().1)?;
        let udp = UdpSocket::bind((LOCAL, 0)).await?;
        udp.connect(self.address).await?;
        udp.send(&keys.registration).await?;
        let mut nonce = [0; wire::TOKEN_LEN];
        assert_eq!(udp.recv(&mut nonce).await?, wire::TOKEN_LEN);
        if !accept {
            nonce[0] ^= 1;
        }
        tls.write_all(&nonce).await?;
        tls.flush().await?;
        if accept {
            assert_eq!(tls.read_u8().await?, wire::ACCEPTED);
        } else {
            assert!(tls.read_u8().await.is_err());
        }
        Ok((tls, udp, keys))
    }
}

fn packet() -> [u8; 148] {
    let mut packet = [35; 148];
    packet[..4].copy_from_slice(&[1, 0, 0, 0]);
    packet
}

#[tokio::test]
async fn paired_device_must_use_the_expected_control_version() -> Result<()> {
    let pair = Pair::start().await?;
    let socket = TcpStream::connect(pair.address).await?;
    let mut tls = pair.tls.connect(LOCAL.into(), socket).await?;
    tls.write_all(b"fastway-wg/0").await?;
    tls.flush().await?;
    assert!(
        timeout(Duration::from_secs(1), tls.read_u8())
            .await?
            .is_err()
    );
    let _ = pair.connect(true).await?;
    pair.grant.revoke();
    pair.worker.await??;
    Ok(())
}

#[tokio::test]
async fn authorizes_one_pair_and_stops_both_directions_on_revocation() -> Result<()> {
    timeout(Duration::from_secs(5), async {
        let pair = Pair::start().await?;
        let (mut first, udp, keys) = pair.connect(true).await?;
        let mut buf = [0; 1600];
        let mut protected = packet();
        assert!(keys.upload.protect(&mut protected));
        let wrong_socket = UdpSocket::bind((LOCAL, 0)).await?;
        wrong_socket.send_to(&protected, pair.address).await?;
        udp.send(&packet()).await?;
        assert!(
            timeout(QUIET, pair.backend.recv_from(&mut buf))
                .await
                .is_err()
        );

        let (_, unconfirmed, denied) = pair.connect(false).await?;
        let mut blocked = packet();
        assert!(denied.upload.protect(&mut blocked));
        unconfirmed.send(&blocked).await?;
        assert!(
            timeout(QUIET, pair.backend.recv_from(&mut buf))
                .await
                .is_err()
        );

        udp.send(&protected).await?;
        let (n, endpoint) = pair.backend.recv_from(&mut buf).await?;
        assert_eq!(buf[..n], packet());
        pair.backend.send_to(&packet(), endpoint).await?;
        let n = udp.recv(&mut buf).await?;
        assert_ne!(buf[..n], packet());
        assert!(keys.download.restore(&mut buf[..n]));
        assert_eq!(buf[..n], packet());

        let (mut second, next, current) = pair.connect(true).await?;
        assert!(first.read_u8().await.is_err());
        udp.send(&protected).await?;
        assert!(
            timeout(QUIET, pair.backend.recv_from(&mut buf))
                .await
                .is_err()
        );
        let mut fresh = packet();
        assert!(current.upload.protect(&mut fresh));
        next.send(&fresh).await?;
        let (n, endpoint) = pair.backend.recv_from(&mut buf).await?;
        assert_eq!(buf[..n], packet());

        pair.grant.revoke();
        next.send(&fresh).await?;
        pair.backend.send_to(&packet(), endpoint).await?;
        pair.worker.await??;
        assert!(second.read_u8().await.is_err());
        assert!(
            timeout(QUIET, pair.backend.recv_from(&mut buf))
                .await
                .is_err()
        );
        assert!(!matches!(
            timeout(QUIET, next.recv(&mut buf)).await,
            Ok(Ok(_))
        ));
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[tokio::test]
async fn closing_control_and_expiry_retire_the_active_route() -> Result<()> {
    let pair = Pair::start().await?;
    let (mut tls, udp, keys) = timeout(Duration::from_secs(3), pair.connect(true)).await??;
    let mut frame = packet();
    assert!(keys.upload.protect(&mut frame));
    tls.shutdown().await?;
    assert!(
        timeout(Duration::from_secs(1), tls.read_u8())
            .await?
            .is_err()
    );
    udp.send(&frame).await?;
    assert!(
        timeout(QUIET, pair.backend.recv_from(&mut [0; 1600]))
            .await
            .is_err()
    );

    let (mut live, _udp, _keys) = timeout(Duration::from_secs(3), pair.connect(true)).await??;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(60)).await;
    pair.worker.await??;
    assert!(live.read_u8().await.is_err());
    Ok(())
}
