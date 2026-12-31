use super::*;
use std::{fs, os::unix::fs::DirBuilderExt};

#[test]
fn gateway_requires_a_plain_https_authority() {
    assert!(gateway("https://vpn.example:8443/group/path"));
    assert!(gateway("https://[::1]:443"));
    for url in [
        "http://vpn.example",
        "https:////vpn.example",
        "https://user:secret@vpn.example",
        "https://@vpn.example",
        "https://vpn.example:0",
        "https://vpn.example:",
        "https://vpn.example?query",
        "https://vpn.example/#fragment",
        "https://vpn.example/path with space",
        "https://vpn.example\\host",
    ] {
        assert!(!gateway(url), "{url}");
    }
}

#[test]
fn credentials_use_distinct_inputs_and_cannot_add_options() {
    let dir = env::temp_dir().join(format!("fastway login {}", uuid::Uuid::new_v4()));
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let ca = dir.join("CA.crt");
    let certificate = dir.join("device.PFX");
    fs::write(&ca, []).unwrap();
    fs::write(&certificate, []).unwrap();
    let mut login: Login = serde_json::from_value(serde_json::json!({
        "gateway": "https://vpn.example:443/team",
        "username": "employee",
        "group": "Test Group",
        "ca": ca,
        "certificate": certificate,
        "keyPassword": "=passphrase with spaces",
        "password": "account fixture",
    }))
    .unwrap();
    let options = login.config().unwrap();
    assert!(
        options
            .lines()
            .any(|line| line == "key-password==passphrase with spaces")
    );
    assert!(options.lines().any(|line| line == "passwd-on-stdin"));
    assert!(options.lines().any(|line| line == "authgroup=Test Group"));
    assert!(!options.contains("account fixture"));

    login.password.clear();
    login.key_password.clear();
    let options = login.config().unwrap();
    assert!(!options.contains("passwd-on-stdin") && !options.contains("key-password"));
    for invalid in [
        " space",
        "\ttab",
        "bad\rvalue",
        "bad\nscript=skip",
        "bad\0value",
        &"x".repeat(513),
    ] {
        login.key_password = invalid.into();
        assert!(matches!(login.config(), Err(Failure::Invalid)));
    }
    login.key_password.clear();
    login.password = "one\ntwo".into();
    assert!(matches!(login.config(), Err(Failure::Invalid)));
    login.password.clear();
    login.group = "test\nscript=skip".into();
    assert!(matches!(login.config(), Err(Failure::Invalid)));
    login.group.clear();
    login.ca = "CA.crt".into();
    assert!(matches!(login.config(), Err(Failure::Invalid)));
    fs::remove_file(ca).unwrap();
    fs::remove_file(certificate).unwrap();
    fs::remove_dir(dir).unwrap();
}

mod gateway_relay {
    use super::*;
    use std::net::SocketAddr;
    use tokio::{
        io::AsyncReadExt,
        net::{TcpListener, TcpStream},
    };
    use xray_transport::{CachingDnsResolver, DnsResolver, TransportError};

    struct GatewayDns;

    #[async_trait::async_trait]
    impl DnsResolver for GatewayDns {
        async fn resolve(&self, host: &str, port: u16) -> Result<SocketAddr, TransportError> {
            assert_eq!(host, "vpn.corp.test");
            Ok((Ipv4Addr::LOCALHOST, port).into())
        }
    }

    struct Proxy {
        addr: SocketAddr,
        password: Zeroizing<String>,
        stopping: CancellationToken,
        tasks: JoinSet<io::Result<()>>,
    }

    impl Proxy {
        async fn start(gateway: &str) -> Self {
            let mut physical = crate::egress::configure(None).unwrap();
            physical.resolver = Arc::new(CachingDnsResolver::with_ttl(
                Arc::new(GatewayDns),
                Duration::from_secs(30),
            ));
            let mut options = Zeroizing::new(String::new());
            let relay = gateway::Relay::bind(gateway, Arc::new(physical), &mut options)
                .await
                .unwrap();
            assert!(options.lines().any(|s| s == "base-mtu=1406"));
            assert!(options.lines().any(|s| s == "no-dtls"));
            assert!(!options.contains("no-proxy"));
            let (password, addr) = options
                .lines()
                .find_map(|s| s.strip_prefix("proxy=socks5://fastway:"))
                .unwrap()
                .split_once('@')
                .unwrap();
            let addr: SocketAddr = addr.parse().unwrap();
            assert_eq!(addr.ip(), Ipv4Addr::LOCALHOST);
            let stopping = CancellationToken::new();
            let mut tasks = JoinSet::new();
            tasks.spawn(Arc::new(relay).serve(stopping.clone()));
            Self {
                addr,
                password: Zeroizing::new(password.into()),
                stopping,
                tasks,
            }
        }

        async fn login(&self, password: &str, expected: u8) -> TcpStream {
            let mut stream = TcpStream::connect(self.addr).await.unwrap();
            stream.write_all(&[5, 2, 0, 2]).await.unwrap();
            assert_eq!(stream.read_u16().await.unwrap(), 0x0502);
            stream.write_all(b"\x01\x07fastway").await.unwrap();
            stream.write_u8(password.len() as u8).await.unwrap();
            stream.write_all(password.as_bytes()).await.unwrap();
            assert_eq!(stream.read_u16().await.unwrap(), 0x0100 | expected as u16);
            stream
        }

        async fn request(&self, host: &str, port: u16, status: u8) -> TcpStream {
            let mut stream = self.login(&self.password, 0).await;
            let mut request = vec![5, 1, 0, 3, host.len() as u8];
            request.extend_from_slice(host.as_bytes());
            request.extend_from_slice(&port.to_be_bytes());
            stream.write_all(&request).await.unwrap();
            let mut response = [0; 10];
            stream.read_exact(&mut response).await.unwrap();
            assert_eq!(&response[..2], &[5, status]);
            stream
        }
    }

    #[tokio::test]
    async fn requires_fresh_credentials_and_allows_only_gateway_tcp() {
        timeout(Duration::from_secs(3), async {
            let url = "https://[::1]/group";
            let first = Proxy::start(url).await;
            let proxy = Proxy::start(url).await;
            let mut client = TcpStream::connect(proxy.addr).await.unwrap();
            client.write_all(&[5, 1, 0]).await.unwrap();
            assert_eq!(client.read_u16().await.unwrap(), 0x05ff);
            proxy.login(&first.password, 1).await;
            proxy.request("other.corp.test", 443, 2).await;
            proxy.request("[::1]", 444, 2).await;
            let mut client = proxy.login(&proxy.password, 0).await;
            client.write_all(&[5, 3, 0, 1]).await.unwrap();
            assert_eq!(client.read_u16().await.unwrap(), 0x0507);
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn connection_burst_preserves_live_tunnel_and_allows_later_renewal() {
        let gateway = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = gateway.local_addr().unwrap().port();
        let proxy = Proxy::start(&format!("https://vpn.corp.test:{port}")).await;
        let mut next = timeout(Duration::from_secs(3), async {
            let mut client = proxy.request("vpn.corp.test", port, 0).await;
            let (mut peer, _) = gateway.accept().await.unwrap();
            for _ in 1..gateway::MAX_ATTEMPTS {
                proxy.login("wrong", 1).await;
            }
            let mut next = TcpStream::connect(proxy.addr).await.unwrap();
            next.write_all(&[5, 1, 2]).await.unwrap();
            assert!(
                timeout(Duration::from_millis(100), next.read_u16())
                    .await
                    .is_err()
            );
            client.write_u8(1).await.unwrap();
            assert_eq!(peer.read_u8().await.unwrap(), 1);
            next
        })
        .await
        .unwrap();
        tokio::time::pause();
        tokio::time::advance(gateway::ACCEPT_WINDOW).await;
        tokio::time::resume();
        assert_eq!(
            timeout(Duration::from_secs(1), next.read_u16())
                .await
                .unwrap()
                .unwrap(),
            0x0502
        );
    }

    #[tokio::test]
    async fn uses_physical_dns_and_closes_sockets_with_session() {
        timeout(Duration::from_secs(3), async {
            let gateway = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let port = gateway.local_addr().unwrap().port();
            let mut proxy = Proxy::start(&format!("https://vpn.corp.test:{port}/group")).await;
            let mut client = proxy.request("VPN.corp.test", port, 0).await;
            let (mut peer, _) = gateway.accept().await.unwrap();
            proxy.stopping.cancel();
            client.write_u8(42).await.unwrap();
            assert_eq!(peer.read_u8().await.unwrap(), 42);
            peer.write_u8(28).await.unwrap();
            assert_eq!(client.read_u8().await.unwrap(), 28);
            let mut late = TcpStream::connect(proxy.addr).await.unwrap();
            late.write_all(&[5, 2, 0, 2]).await.unwrap();
            assert!(
                timeout(Duration::from_millis(100), late.read_u16())
                    .await
                    .is_err()
            );
            proxy.tasks.shutdown().await;
            assert!(client.read_u8().await.is_err());
            assert!(peer.read_u8().await.is_err());
            assert!(TcpStream::connect(proxy.addr).await.is_err());
        })
        .await
        .unwrap();
    }
}
