use super::*;
use crate::outbound::mtls::Endpoints;
use anyhow::Context;
use base64::{Engine, engine::general_purpose::STANDARD};
use rustls::{
    ClientConfig, RootCertStore, ServerConfig, crypto::ring, pki_types::PrivatePkcs8KeyDer,
    server::WebPkiClientVerifier,
};
use std::{
    net::SocketAddr,
    sync::atomic::{AtomicUsize, Ordering},
};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;

struct Protected(AtomicUsize);

impl SocketProtector for Protected {
    fn protect(&self, _: SocketHandle) -> io::Result<()> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

fn pair(remote: SocketAddr, server_ip: &str, mtls: bool) -> Result<(Setup, TlsAcceptor)> {
    let server = rcgen::generate_simple_self_signed(vec![server_ip.into()])?;
    let client = rcgen::generate_simple_self_signed(vec!["device.test".into()])?;
    let mut roots = RootCertStore::empty();
    roots.add(server.cert.der().clone())?;
    let provider = Arc::new(ring::default_provider());
    let client_tls = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(roots)
        .with_client_auth_cert(
            vec![client.cert.der().clone()],
            PrivatePkcs8KeyDer::from(client.signing_key.serialize_der()).into(),
        )?;
    let control = Control {
        endpoints: Endpoints {
            primary: remote,
            alternate: None,
        },
        tls: Arc::new(client_tls),
        pinned: None,
        #[cfg(feature = "mobile")]
        peer_checked: None,
        pool: None,
        pacing: Default::default(),
    };
    let server_tls = ServerConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?;
    let builder = if mtls {
        let mut clients = RootCertStore::empty();
        clients.add(client.cert.der().clone())?;
        server_tls.with_client_cert_verifier(
            WebPkiClientVerifier::builder_with_provider(Arc::new(clients), provider).build()?,
        )
    } else {
        server_tls.with_no_client_auth()
    };
    let server_tls = builder.with_single_cert(
        vec![server.cert.der().clone()],
        PrivatePkcs8KeyDer::from(server.signing_key.serialize_der()).into(),
    )?;
    Ok((
        Setup {
            control,
            dns: Upstream::Classic(Ipv4Addr::new(192, 0, 1, 53)),
        },
        TlsAcceptor::from(Arc::new(server_tls)),
    ))
}

fn native(remote: SocketAddr) -> Result<Config> {
    let metadata = serde_json::json!({
        "address": "10.1.1.2",
        "public-key": STANDARD.encode([37u8; 32]),
        "dns": "192.0.1.53",
    });
    Ok(super::super::configuration(
        remote,
        STANDARD.encode([31u8; 32]).as_bytes(),
        metadata.to_string().as_bytes(),
        std::path::Path::new(""),
    )?
    .0)
}

#[tokio::test]
async fn protected_client_sends_only_after_tls_and_udp_confirmation_and_closes_with_control()
-> Result<()> {
    verify_carrier("127.0.0.1").await?;
    verify_carrier("::1").await
}

async fn verify_carrier(ip: &str) -> Result<()> {
    let control = TcpListener::bind((ip, 0)).await?;
    let remote = control.local_addr()?;
    let peer = UdpSocket::bind(remote).await?;
    let (setup, tls) = pair(remote, ip, true)?;
    let protected = Arc::new(Protected(AtomicUsize::new(0)));
    let dialer = Arc::new(TransportDialer::system()?.with_socket_protector(protected.clone()));
    let server = async {
        let (socket, _) = control.accept().await?;
        let mut tls = tls.accept(socket).await?;
        let keys = wire::Keys::derive(tls.get_ref().1)?;
        let mut greeting = [0; wire::OPEN.len()];
        tls.read_exact(&mut greeting).await?;
        assert_eq!(greeting, wire::OPEN);
        tls.write_all(wire::READY).await?;
        tls.flush().await?;
        let mut buf = [0; 1600];
        let (n, addr) = peer.recv_from(&mut buf).await?;
        assert_eq!(buf[..n], keys.registration);
        let challenge = [7; wire::TOKEN_LEN];
        peer.send_to(&challenge, addr).await?;
        let mut reply = [0; wire::TOKEN_LEN];
        tls.read_exact(&mut reply).await?;
        assert_eq!(reply, challenge);
        assert!(
            timeout(Duration::from_millis(20), peer.recv_from(&mut buf))
                .await
                .is_err()
        );
        tls.write_u8(wire::ACCEPTED).await?;
        tls.flush().await?;
        let (n, sender) = peer.recv_from(&mut buf).await?;
        assert_eq!((n, sender), (148, addr));
        assert_ne!(&buf[..4], &[1, 0, 0, 0]);
        assert!(keys.upload.restore(&mut buf[..n]));
        assert_eq!(&buf[..4], &[1, 0, 0, 0]);
        tls.shutdown().await?;
        Ok::<_, anyhow::Error>(())
    };
    let client = async {
        let (device, relay) = setup.start(native(remote)?, &dialer).await?;
        let flow = device.open_udp(([192, 0, 1, 80], 443).into()).await?;
        flow.send(b"synthetic media").await?;
        relay.await.context("control task failed")?;
        assert!(!device.is_live());
        assert!(
            device
                .open_udp(([192, 0, 1, 80], 443).into())
                .await
                .is_err()
        );
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(5), async {
        tokio::try_join!(server, client)
    })
    .await??;
    assert_eq!(protected.0.load(Ordering::Relaxed), 2);
    Ok(())
}

#[tokio::test]
async fn wrong_server_or_missing_client_auth_never_starts_udp() -> Result<()> {
    for (ip, mtls, reply) in [
        ("127.0.0.2", true, wire::READY),
        ("127.0.0.1", false, wire::READY),
        ("127.0.0.1", true, b"ready-wg/0"),
    ] {
        let listener = TcpListener::bind((LOCAL, 0)).await?;
        let remote = listener.local_addr()?;
        let peer = UdpSocket::bind(remote).await?;
        let (setup, tls) = pair(remote, ip, mtls)?;
        let dialer = Arc::new(TransportDialer::system()?);
        let client = setup.start(native(remote)?, &dialer);
        let server = async {
            let (socket, _) = listener.accept().await?;
            if let Ok(mut tls) = tls.accept(socket).await {
                if mtls {
                    let mut greeting = [0; wire::OPEN.len()];
                    tls.read_exact(&mut greeting).await?;
                    assert_eq!(greeting, wire::OPEN);
                }
                let _ = tls.write_all(reply).await;
                let _ = tls.flush().await;
            }
            Ok::<_, anyhow::Error>(())
        };
        let (result, served) = timeout(Duration::from_secs(3), async {
            tokio::join!(client, server)
        })
        .await?;
        served?;
        assert!(result.is_err());
        assert!(
            timeout(Duration::from_millis(20), peer.recv(&mut [0; 1600]))
                .await
                .is_err()
        );
    }
    Ok(())
}
