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
    tls: bool,
}

#[async_trait]
impl DnsQueryTransport for Answer {
    async fn exchange(
        &self,
        server: &NameServer,
        transport: DnsQueryTransportKind,
        metadata: DnsQueryMetadata<'_>,
        query: &[u8],
    ) -> io::Result<Vec<u8>> {
        assert_eq!(metadata.dispatch, xray_transport::DnsQueryDispatch::Routed);
        let (port, kind) = if self.tls {
            (853, DnsQueryTransportKind::Tls)
        } else {
            (53, DnsQueryTransportKind::Udp)
        };
        assert_eq!(server, &NameServer::Socket((dns::SERVER, port).into()));
        assert_eq!(transport, kind);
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
    let strict: dns::Metadata =
        serde_json::from_str(r#"{"ip":"1.1.1.1","tls-name":"dns.example.org","trust":"public"}"#)?;
    let classic = dns::Upstream::Classic(dns::SERVER);
    let strict = strict.prepare(server, Path::new(""))?;
    for (upstream, tls) in [(classic, false), (strict, true)] {
        check_answers(&upstream, tls, server, &target).await?;
    }
    Ok(())
}

async fn check_answers(
    upstream: &dns::Upstream,
    tls: bool,
    server: IpAddr,
    target: &Destination,
) -> Result<()> {
    for other in [
        [127, 0, 0, 1],
        [169, 254, 169, 254],
        [10, 0, 0, 1],
        [9, 9, 9, 9],
        [100, 64, 0, 1],
        [198, 18, 0, 1],
        [224, 1, 1, 1],
    ] {
        let dns = upstream.resolver(Arc::new(Answer {
            calls: 0.into(),
            ips: vec![[8, 8, 8, 8], other],
            tls,
        }));
        assert!(destination(target, server, &dns).await.is_err());
    }
    let exchange = Arc::new(Answer {
        calls: 0.into(),
        ips: vec![[8, 8, 8, 8]],
        tls,
    });
    let dns = upstream.resolver(exchange.clone());
    for _ in 0..2 {
        assert_eq!(
            destination(target, server, &dns).await?,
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
        protection: None,
        session: Arc::default(),
        opening: Semaphore::new(8),
    };
    let first = crate::egress::configure(None)?;
    for host in ["127.0.0.1", "::1", "router.local", "192.168.0.1"] {
        assert!(
            client
                .route(&Destination::new(host, 53)?, &first.dialer)
                .await
                .is_err()
        );
    }
    assert!(client.session.lock().await.is_none());
    let (old, reused) = client.session(&first.dialer).await?;
    assert!(!reused);
    assert!(client.session(&first.dialer).await?.1);
    let next = crate::egress::configure(None)?;
    let (current, reused) = client.session(&next.dialer).await?;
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
            Path::new(""),
        )
    };
    let (config, _) = parse(&format!("{key}\n"), &metadata)?;
    assert_eq!(config.peers.len(), 1);
    assert_eq!(config.peers[0].keepalive, 0);
    assert_eq!(config.mtu, 1360);
    let explicit = metadata.replace('{', r#"{"dns":"192.0.1.53","#);
    assert!(matches!(
        parse(&key, &explicit)?.1,
        Some(dns::Upstream::Classic(ip)) if ip == Ipv4Addr::new(192, 0, 1, 53)
    ));
    for blocked in [
        "127.0.0.1",
        "10.0.0.1",
        "169.254.169.254",
        "192.0.2.7",
        "::1",
    ] {
        assert!(parse(&key, &explicit.replace("192.0.1.53", blocked)).is_err());
    }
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

#[test]
fn strict_dns_requires_exact_metadata_and_dedicated_local_trust() -> Result<()> {
    use std::{fs, os::unix::fs::symlink};

    let (secret, metadata) = identity();
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    fs::create_dir(&dir)?;
    let parse = |dns: &str| {
        let json = metadata.replace('{', &format!(r#"{{"dns":{dns},"#));
        configuration(
            "9.9.9.9:51821".parse().unwrap(),
            secret.as_bytes(),
            json.as_bytes(),
            &dir,
        )
    };
    let public = r#"{"ip":"1.1.1.1","tls-name":"dns.example.org","trust":"public"}"#;
    assert!(matches!(parse(public)?.1, Some(dns::Upstream::Tls { .. })));
    for invalid in [
        public.replace("public", "auto"),
        public.replace("1.1.1.1", "9.9.9.9"),
        public.replace("1.1.1.1", "192.168.1.2"),
        public.replace("1.1.1.1", "dns.example.org"),
        public.replace("dns.example.org", "1.1.1.1"),
        public.replace("dns.example.org", "*.example.org"),
        public.replace("dns.example.org", "dns..org"),
        public.replace(r#","trust":"public""#, ""),
        public.replace('{', r#"{"port":853,"#),
        public.replace('{', r#"{"ip":"2.2.2.2","#),
        r#"["1.1.1.1","dns.example.org","public"]"#.into(),
    ] {
        assert!(parse(&invalid).is_err(), "{invalid}");
    }

    let private = public.replace("public", "private");
    let cert = rcgen::generate_simple_self_signed(vec!["dns.example.org".into()])?;
    let pem = format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        STANDARD.encode(cert.cert.der())
    );
    fs::write(dir.join("server-ca.crt"), &pem)?;
    assert!(parse(&private).is_err());
    let ca = dir.join("dns-ca.crt");
    symlink("server-ca.crt", &ca)?;
    assert!(parse(&private).is_err());
    fs::remove_file(&ca)?;
    fs::write(&ca, pem.repeat(2))?;
    assert!(parse(&private).is_err());
    fs::write(&ca, pem)?;
    assert!(matches!(
        parse(&private)?.1,
        Some(dns::Upstream::Tls { .. })
    ));
    fs::remove_dir_all(dir)?;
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
        config: configuration(
            peer.local_addr()?,
            secret.as_bytes(),
            metadata.as_bytes(),
            Path::new(""),
        )?
        .0,
        protection: None,
        session: Arc::default(),
        opening: Semaphore::new(8),
    };
    let egress = crate::egress::configure(None)?;
    let (first, second) = tokio::join!(
        client.session(&egress.dialer),
        client.session(&egress.dialer)
    );
    let (a, reused_a) = first?;
    let (b, reused_b) = second?;
    assert_ne!(reused_a, reused_b);
    assert!(Arc::ptr_eq(&a, &b));
    let target = Destination::new("1.1.1.1", 53)?;
    let relay = client.datagram(&target, &egress.dialer).await?;
    assert!(relay.send(&[0; 1360]).await.is_err());
    relay.send(b"loopback only").await?;
    let mut packet = [0; 1500];
    let size = timeout(Duration::from_secs(3), peer.recv(&mut packet)).await??;
    assert_eq!(size, 148);
    assert_eq!(packet[..4], 1u32.to_le_bytes());

    let reject = Arc::new(Reject(AtomicBool::new(false)));
    let mut blocked = crate::egress::configure(None)?;
    blocked.dialer = Arc::new(TransportDialer::system()?.with_socket_protector(reject.clone()));
    assert!(client.session(&blocked.dialer).await.is_err());
    assert!(reject.0.load(Ordering::Relaxed));
    assert!(!a.tunnel.is_live());
    assert!(
        client
            .session(&egress.dialer)
            .await
            .is_ok_and(|(_, reused)| !reused)
    );
    Ok(())
}
