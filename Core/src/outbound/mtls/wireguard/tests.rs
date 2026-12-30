use std::{
    io,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use xray_transport::{DnsQueryMetadata, DnsQueryTransport, DnsQueryTransportKind, NameServer};

use tokio::net::UdpSocket;
use xray_transport::{SocketHandle, SocketProtector};

use super::*;

#[test]
fn keys_have_one_canonical_encoding_and_no_extra_lines() {
    let value = STANDARD.encode([37; 32]);
    for raw in [value.clone(), format!("{value}\n")] {
        assert_eq!(read_key(raw.as_bytes()).unwrap().expose_bytes(), &[37; 32]);
    }
    for raw in [
        STANDARD.encode([0; 32]),
        "25".repeat(32),
        value[..43].to_owned(),
        format!("{value}\n\n"),
        format!(" {value}"),
        format!("{value}\r\n"),
    ] {
        assert!(read_key(raw.as_bytes()).is_err());
    }
}

struct Answer {
    calls: AtomicUsize,
    ips: Vec<[u8; 4]>,
}

#[async_trait]
impl DnsQueryTransport for Answer {
    async fn exchange(
        &self,
        server: &NameServer,
        transport: DnsQueryTransportKind,
        _: DnsQueryMetadata<'_>,
        query: &[u8],
    ) -> io::Result<Vec<u8>> {
        assert_eq!(server, &NameServer::Socket((dns::SERVER, 53).into()));
        assert_eq!(transport, DnsQueryTransportKind::Udp);
        assert_eq!(&query[query.len() - 4..], &[0, 1, 0, 1]);
        self.calls.fetch_add(1, Ordering::Relaxed);
        let mut response = query.to_vec();
        response[2..4].copy_from_slice(&[0x81, 0x80]);
        response[7] = self.ips.len() as u8;
        for ip in &self.ips {
            response.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 10, 0, 4]);
            response.extend(ip);
        }
        Ok(response)
    }
}

#[tokio::test]
async fn checks_every_dns_address_before_opening_a_single_destination() -> Result<()> {
    let server = IpAddr::from([9, 9, 9, 9]);
    let target = Destination::new("www.example.org", 8443)?;
    for other in [
        [127, 0, 0, 1],
        [169, 254, 169, 254],
        [10, 0, 0, 1],
        [9, 9, 9, 9],
        [100, 64, 0, 1],
        [198, 18, 0, 1],
        [224, 1, 1, 1],
    ] {
        let dns = dns::resolver(Arc::new(Answer {
            calls: 0.into(),
            ips: vec![[8, 8, 8, 8], other],
        }));
        assert!(destination(&target, server, &dns).await.is_err());
    }
    let exchange = Arc::new(Answer {
        calls: 0.into(),
        ips: vec![[8, 8, 8, 8]],
    });
    let dns = dns::resolver(exchange.clone());
    for _ in 0..2 {
        assert_eq!(
            destination(&target, server, &dns).await?,
            SocketAddr::from(([8, 8, 8, 8], 8443))
        );
    }
    for ip in [
        "127.0.0.1",
        "10.0.0.1",
        "9.9.9.9",
        "::1",
        "2606:4700:4700::1111",
    ] {
        assert!(
            destination(&Destination::new(ip, 443)?, server, &dns)
                .await
                .is_err()
        );
    }
    assert_eq!(exchange.calls.load(Ordering::Relaxed), 1);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn lazy_reuse_is_scoped_to_egress_and_idle_cleanup_spares_open_flows() -> Result<()> {
    let client = Client {
        config: Config {
            secret_key: key(&STANDARD.encode([42; 32]))?,
            addresses: vec![IpAddr::from([10, 0, 0, 2])],
            mtu: 1360,
            peers: vec![PeerConfig {
                public_key: key(&STANDARD.encode([53; 32]))?,
                preshared_key: None,
                endpoint: (Ipv4Addr::LOCALHOST, 51821).into(),
                allowed_ips: vec!["0.0.0.0/0".parse()?],
                keepalive: 0,
            }],
        },
        session: Arc::default(),
        opening: Semaphore::new(8),
    };
    let first = crate::egress::configure(None)?;
    for host in ["127.0.0.1", "::1", "router.local", "192.168.0.1"] {
        assert!(
            client
                .route(&Destination::new(host, 53)?, &first)
                .await
                .is_err()
        );
    }
    assert!(client.session.lock().await.is_none());
    let (old, reused) = client.session(&first).await?;
    assert!(!reused);
    assert!(client.session(&first).await?.1);
    let next = crate::egress::configure(None)?;
    let (current, reused) = client.session(&next).await?;
    assert!(!reused && !old.tunnel.is_live());
    let flow = current.tunnel.open_udp(([8, 8, 8, 8], 53).into()).await?;
    let monitor = current.tunnel.clone();
    drop(current);
    tokio::time::advance(IDLE + Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    assert!(client.session.lock().await.is_some());
    drop(flow);
    for _ in 0..16 {
        tokio::task::yield_now().await;
        if monitor.open_flows() == 0 {
            break;
        }
    }
    assert_eq!(monitor.open_flows(), 0);
    drop(monitor);
    tokio::time::advance(IDLE + Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    assert!(client.session.lock().await.is_none());
    Ok(())
}

fn identity() -> (String, String) {
    let metadata = serde_json::json!({
        "address": "10.10.10.2",
        "public-key": STANDARD.encode([2u8; 32]),
    });
    (STANDARD.encode([1u8; 32]), metadata.to_string())
}

#[test]
fn accepts_only_one_key_and_a_pinned_peer() -> Result<()> {
    let (key, metadata) = identity();
    let parse = |secret: &str, json: &str| {
        configuration(
            "127.0.0.1:51821".parse().unwrap(),
            secret.as_bytes(),
            json.as_bytes(),
        )
    };
    let config = parse(&format!("{key}\n"), &metadata)?;
    assert_eq!(config.peers.len(), 1);
    assert_eq!(config.peers[0].keepalive, 0);
    assert_eq!(config.mtu, 1360);
    for bad in [
        STANDARD.encode([0u8; 32]),
        format!("{key}\n{key}"),
        key[..43].to_owned(),
    ] {
        assert!(parse(&bad, &metadata).is_err());
    }
    for bad in [
        metadata.replace("10.10.10.2", "1.1.1.1"),
        metadata.replace("10.10.10.2", "::1"),
        metadata.replace("public-key", "private-key"),
        metadata.replace(&STANDARD.encode([2u8; 32]), &STANDARD.encode([0u8; 32])),
        metadata.replace('{', r#"{"endpoint":"127.0.0.1","#),
    ] {
        assert!(parse(&key, &bad).is_err());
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

#[tokio::test]
async fn one_device_per_network_and_no_unprotected_retry() -> Result<()> {
    let peer = UdpSocket::bind("127.0.0.1:0").await?;
    let (secret, metadata) = identity();
    let client = Client {
        config: configuration(peer.local_addr()?, secret.as_bytes(), metadata.as_bytes())?,
        session: Arc::default(),
        opening: Semaphore::new(8),
    };
    let egress = crate::egress::configure(None)?;
    let (first, second) = tokio::join!(client.session(&egress), client.session(&egress));
    let (a, reused_a) = first?;
    let (b, reused_b) = second?;
    assert_ne!(reused_a, reused_b);
    assert!(Arc::ptr_eq(&a, &b));
    let target = Destination::new("1.1.1.1", 53)?;
    let relay = client.datagram(&target, &egress).await?;
    assert!(relay.send(&[0; 1360]).await.is_err());
    relay.send(b"loopback only").await?;
    let mut packet = [0; 1500];
    let size = timeout(Duration::from_secs(3), peer.recv(&mut packet)).await??;
    assert_eq!(size, 148);
    assert_eq!(packet[..4], 1u32.to_le_bytes());

    let reject = Arc::new(Reject(AtomicBool::new(false)));
    let mut blocked = crate::egress::configure(None)?;
    blocked.dialer = Arc::new(TransportDialer::system()?.with_socket_protector(reject.clone()));
    assert!(client.session(&blocked).await.is_err());
    assert!(reject.0.load(Ordering::Relaxed));
    assert!(!a.tunnel.is_live());
    assert!(
        client
            .session(&egress)
            .await
            .is_ok_and(|(_, reused)| !reused)
    );
    Ok(())
}
