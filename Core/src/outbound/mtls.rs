mod datagram;
pub(super) mod dedicated;
mod encrypted;
mod endpoints;
mod extended_http;
mod hysteria2;
mod legacy;
mod multi_quic;
mod multi_tcp;
mod peers;
mod wireguard;
pub(crate) use peers::{Peer, PrivatePeers};
pub(super) mod multiplex;
mod pacing;
#[cfg(feature = "mobile")]
pub(crate) mod paired;

use std::{
    fs::{self, File},
    io::ErrorKind,
    net::IpAddr,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use endpoints::Endpoints;
use rustls::{
    ClientConfig, RootCertStore,
    crypto::ring,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, pem::PemObject},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    time::{Instant, timeout_at},
};
use tokio_rustls::TlsConnector;
use xray_transport::{DnsResolver, TransportDialer, TransportError};

use super::{BoxStream, Destination, Node, dial_direct};
use crate::private_transport::Transport;

#[derive(Debug, Clone, Copy, thiserror::Error, PartialEq, Eq)]
pub(crate) enum Failure {
    #[error("private TCP connection failed")]
    Tcp(Kind),
    #[error("private TLS handshake failed")]
    Tls(Kind),
    #[error("private QUIC session setup failed")]
    Quic,
    #[error("private CONNECT failed")]
    Connect,
    #[error("private connection unavailable")]
    Unavailable,
}

impl Failure {
    pub(crate) fn unreachable(self) -> bool {
        matches!(
            self,
            Self::Tcp(Kind::Unreachable) | Self::Tls(Kind::Unreachable)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Unreachable,
    Deadline,
    Rejected,
}

impl Kind {
    fn transport(kind: ErrorKind) -> Self {
        match kind {
            ErrorKind::ConnectionRefused
            | ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::NetworkUnreachable
            | ErrorKind::HostUnreachable
            | ErrorKind::NetworkDown
            | ErrorKind::TimedOut => Self::Unreachable,
            _ => Self::Rejected,
        }
    }
}

pub(crate) struct Client {
    endpoints: Endpoints,
    tls: Arc<ClientConfig>,
    pinned: Option<Transport>,
    #[cfg(feature = "mobile")]
    peer_checked: Option<crate::mobile::PeerChecked>,
    pool: Option<Box<datagram::Sessions<multiplex::Pool>>>,
    pacing: pacing::Pacing,
}

struct Identity {
    ca: CertificateDer<'static>,
    cert: CertificateDer<'static>,
    key: PrivatePkcs8KeyDer<'static>,
    #[cfg(feature = "mobile")]
    peer_checked: Option<crate::mobile::PeerChecked>,
}

impl Identity {
    fn tcp_config(self) -> Result<ClientConfig> {
        let mut roots = RootCertStore::empty();
        roots.add(self.ca)?;
        let mut tls = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_root_certificates(roots)
            .with_client_auth_cert(vec![self.cert], self.key.into())?;
        tls.resumption = rustls::client::Resumption::disabled();
        tls.enable_early_data = false;
        Ok(tls)
    }

    // Quinn uses its own rustls build and a distinct ClientConfig type.
    fn quic_config(self) -> Result<quinn::rustls::ClientConfig> {
        use quinn::rustls::{self, ClientConfig, RootCertStore, crypto::ring};
        let mut roots = RootCertStore::empty();
        roots.add(self.ca)?;
        let provider = Arc::new(ring::default_provider());
        let builder = ClientConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])?;
        #[cfg(feature = "mobile")]
        let builder = if let Some(checked) = self.peer_checked {
            let verifier = rustls::client::WebPkiServerVerifier::builder_with_provider(
                Arc::new(roots),
                provider,
            )
            .build()?;
            builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(paired::Observer { verifier, checked }))
        } else {
            builder.with_root_certificates(roots)
        };
        #[cfg(not(feature = "mobile"))]
        let builder = builder.with_root_certificates(roots);
        let mut tls = builder.with_client_auth_cert(vec![self.cert], self.key.into())?;
        tls.resumption = rustls::client::Resumption::disabled();
        tls.enable_early_data = false;
        Ok(tls)
    }
}

fn quic_config(node: &Node, ip: IpAddr) -> Result<quinn::rustls::ClientConfig> {
    #[cfg(feature = "mobile")]
    if let Some(paired) = &node.paired_tls {
        return Ok(paired
            .endpoint(ip, node.port, node.x_fastway_alternate_ip)?
            .quic
            .as_ref()
            .clone());
    }
    load_identity(ip, node.port)?.quic_config()
}

fn load_identity(ip: IpAddr, port: u16) -> Result<Identity> {
    let home = PathBuf::from(std::env::var_os("HOME").context("missing home directory")?);
    let dir = identity_dir(&home, ip, port)?;
    Ok(Identity {
        #[cfg(feature = "mobile")]
        peer_checked: None,
        ca: CertificateDer::from_pem_reader(credential(&dir, "server-ca.crt")?)?,
        cert: CertificateDer::from_pem_reader(credential(&dir, "client.crt")?)?,
        key: PrivatePkcs8KeyDer::from_pem_reader(credential(&dir, "client.key")?)?,
    })
}

fn authority(target: &Destination) -> String {
    match target.ip {
        Some(ip) => std::net::SocketAddr::new(ip, target.port).to_string(),
        None => format!("{}:{}", target.host, target.port),
    }
}

fn validate_target(target: &Destination) -> Result<(), Failure> {
    if !matches!(target.port, 80 | 443)
        || target
            .ip
            .is_some_and(|ip| ip.is_ipv6() && !crate::private_udp::public_ip(ip))
    {
        return Err(Failure::Unavailable);
    }
    Ok(())
}

impl Client {
    pub(super) fn load(node: &Node) -> Result<Self> {
        let multiplex = match node.network.as_deref() {
            None | Some("tcp" | "raw") => false,
            Some("h2") => true,
            Some(_) => anyhow::bail!("unsupported private transport"),
        };
        Self::build(node, node.port, multiplex, None)
    }

    fn build(node: &Node, port: u16, multiplex: bool, pinned: Option<Transport>) -> Result<Self> {
        let endpoints = Endpoints::new(node, port)?;
        let ip = endpoints.primary.ip();
        ensure!(
            node.password.is_none()
                && node.uuid.is_none()
                && node.servername.is_none()
                && node.reality_opts.is_none(),
            "unexpected credentials or server name"
        );
        #[cfg(feature = "mobile")]
        let mut config = if let Some(paired) = &node.paired_tls {
            paired
                .endpoint(ip, node.port, node.x_fastway_alternate_ip)?
                .tcp
                .as_ref()
                .clone()
        } else {
            load_identity(ip, node.port)?.tcp_config()?
        };
        #[cfg(not(feature = "mobile"))]
        let mut config = load_identity(ip, node.port)?.tcp_config()?;
        if let Some(kind) = pinned {
            config.alpn_protocols = vec![kind.alpn().to_vec()];
        } else {
            config.alpn_protocols = vec![b"http/1.1".to_vec()];
            if multiplex {
                config.alpn_protocols.insert(0, b"h2".to_vec());
            }
        }
        Ok(Self {
            pool: multiplex.then(Box::default),
            pacing: Default::default(),
            endpoints,
            tls: Arc::new(config),
            pinned,
            #[cfg(feature = "mobile")]
            peer_checked: node.paired_tls.as_ref().map(|tls| tls.checked.clone()),
        })
    }

    pub(crate) async fn connect(
        &self,
        target: &Destination,
        dialer: &Arc<TransportDialer>,
        resolver: &dyn DnsResolver,
        auth_budget: Option<Duration>,
        waited: &mut bool,
    ) -> Result<BoxStream, Failure> {
        validate_target(target)?;
        self.open_stream(target, dialer, resolver, auth_budget, waited)
            .await
    }

    async fn open_stream(
        &self,
        target: &Destination,
        dialer: &Arc<TransportDialer>,
        resolver: &dyn DnsResolver,
        auth_budget: Option<Duration>,
        waited: &mut bool,
    ) -> Result<BoxStream, Failure> {
        if let Some(pool) = &self.pool {
            return pool
                .for_target(target)
                .open(self, target, dialer, resolver, auth_budget, waited)
                .await;
        }
        let deadline = Instant::now() + Duration::from_secs(6);
        let tls = self
            .authenticate(dialer, resolver, auth_budget, deadline, waited)
            .await?;
        http1(tls, target, deadline).await
    }

    async fn authenticate(
        &self,
        dialer: &Arc<TransportDialer>,
        resolver: &dyn DnsResolver,
        auth_budget: Option<Duration>,
        deadline: Instant,
        waited: &mut bool,
    ) -> Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>, Failure> {
        let network = Arc::downgrade(dialer);
        let _retry = timeout_at(deadline, self.pacing.enter(&network, waited))
            .await
            .map_err(|_| Failure::Unavailable)?;
        let now = Instant::now();
        if now >= deadline {
            return Err(Failure::Unavailable);
        }

        let auth_end = auth_budget
            .map(|budget| now + budget)
            .filter(|end| *end < deadline);
        let end = auth_end.unwrap_or(deadline);
        let elapsed = if auth_end.is_some() {
            Kind::Unreachable
        } else {
            Kind::Deadline
        };
        let result = self
            .endpoints
            .authenticate(
                |remote| self.handshake(remote, dialer, resolver, end, elapsed),
                |error| error.unreachable(),
            )
            .await;
        let unreachable = matches!(
            result,
            Err(Failure::Tcp(Kind::Unreachable | Kind::Deadline)
                | Failure::Tls(Kind::Unreachable | Kind::Deadline))
        );
        self.pacing.finish(&network, unreachable);
        result
    }

    async fn handshake(
        &self,
        remote: std::net::SocketAddr,
        dialer: &TransportDialer,
        resolver: &dyn DnsResolver,
        end: Instant,
        elapsed: Kind,
    ) -> Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>, Failure> {
        let address =
            Destination::from_ip(remote.ip(), remote.port()).map_err(|_| Failure::Unavailable)?;
        let socket = timeout_at(end, dial_direct(&address, dialer, resolver))
            .await
            .map_err(|_| Failure::Tcp(elapsed))?
            .map_err(|error| {
                Failure::Tcp(match error.downcast_ref::<TransportError>() {
                    Some(TransportError::Tcp(e))
                        if self.endpoints.alternate.is_some() && endpoints::unreachable(e) =>
                    {
                        Kind::Unreachable
                    }
                    Some(TransportError::Tcp(e)) => Kind::transport(e.kind()),
                    _ => Kind::Rejected,
                })
            })?;
        let mut config = self.tls.as_ref().clone();
        let auth = Arc::new(peers::ClientAuth::new(
            config.client_auth_cert_resolver.clone(),
        ));
        config.client_auth_cert_resolver = auth.clone();
        let tls = TlsConnector::from(Arc::new(config))
            .connect(ServerName::IpAddress(remote.ip().into()), socket);
        let client = timeout_at(end, tls)
            .await
            .map_err(|_| Failure::Tls(elapsed))?
            .map_err(|e| Failure::Tls(Kind::transport(e.kind())))?;
        if !auth.selected()
            || self
                .pinned
                .is_some_and(|kind| client.get_ref().1.alpn_protocol() != Some(kind.alpn()))
        {
            return Err(Failure::Tls(Kind::Rejected));
        }
        #[cfg(feature = "mobile")]
        if let Some(checked) = &self.peer_checked {
            let tls = client.get_ref().1;
            let leaf = tls.peer_certificates().and_then(|c| c.first());
            if tls.alpn_protocol().is_none() || !leaf.is_some_and(|cert| checked(cert)) {
                return Err(Failure::Tls(Kind::Rejected));
            }
        }
        Ok(client)
    }
}

async fn http1(
    tls: tokio_rustls::client::TlsStream<tokio::net::TcpStream>,
    target: &Destination,
    deadline: Instant,
) -> Result<BoxStream, Failure> {
    match timeout_at(deadline, establish(tls, target)).await {
        Ok(Ok(stream)) => Ok(Box::new(stream)),
        _ => Err(Failure::Connect),
    }
}

fn identity_dir(home: &Path, ip: IpAddr, port: u16) -> Result<PathBuf> {
    ensure!(home.is_absolute(), "invalid home directory");
    let mut dir = home.to_owned();
    let endpoint = format!("{ip}-{port}");
    for part in [".fastway", "identities", &endpoint] {
        dir.push(part);
        let metadata = fs::symlink_metadata(&dir)?;
        let forbidden = if part == endpoint { 0o077 } else { 0o022 };
        ensure!(
            metadata.is_dir()
                && metadata.uid() == unsafe { libc::geteuid() }
                && metadata.mode() & forbidden == 0,
            "unsafe identity directory"
        );
    }
    Ok(dir)
}

fn credential(dir: &Path, name: &str) -> Result<File> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(name))?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && meta.len() <= 64 * 1024
            && meta.mode() & 0o022 == 0
            && meta.uid() == unsafe { libc::geteuid() },
        "unsafe credential"
    );
    if matches!(name, "client.key" | "wireguard.key" | "wireguard.json") {
        ensure!(
            meta.nlink() == 1 && matches!(meta.mode() & 0o7777, 0o400 | 0o600),
            "unsafe key"
        );
    }
    Ok(file)
}

async fn establish<S: AsyncRead + AsyncWrite + Unpin>(
    socket: S,
    target: &Destination,
) -> Result<BufReader<S>> {
    let mut stream = BufReader::new(socket);
    let authority = authority(target);
    let request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n");
    stream.write_all(request.as_bytes()).await?;
    stream.flush().await?;
    let mut reader = (&mut stream).take(8192);
    let mut bytes = Vec::new();
    loop {
        let n = reader.read_until(b'\n', &mut bytes).await?;
        ensure!(
            n >= 2 && bytes.ends_with(b"\r\n"),
            "invalid CONNECT response"
        );
        if n == 2 {
            break;
        }
    }
    let mut fields = [httparse::EMPTY_HEADER; 32];
    let mut response = httparse::Response::new(&mut fields);
    ensure!(
        response.parse(&bytes)? == httparse::Status::Complete(bytes.len())
            && response.version == Some(1)
            && response.code == Some(200),
        "CONNECT rejected"
    );
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        net::Ipv4Addr,
        os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    };
    use tokio::io::duplex;

    impl super::super::Connector {
        pub(crate) fn refused_primary(port: u16) -> Result<Self> {
            let config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
                .with_protocol_versions(&[&rustls::version::TLS13])?
                .with_root_certificates(RootCertStore::empty())
                .with_no_client_auth();
            Ok(Self::FastwayMtls(Client {
                pool: None,
                pacing: Default::default(),
                endpoints: Endpoints {
                    primary: (Ipv4Addr::LOCALHOST, port).into(),
                    alternate: None,
                },
                tls: Arc::new(config),
                pinned: None,
                #[cfg(feature = "mobile")]
                peer_checked: None,
            }))
        }
    }

    #[tokio::test]
    async fn h2_waiters_share_one_failure_and_only_real_handshakes_advance_pacing() -> Result<()> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let super::super::Connector::FastwayMtls(mut client) =
            super::super::Connector::refused_primary(listener.local_addr()?.port())?
        else {
            unreachable!()
        };
        client.pool = Some(Box::default());
        let egress = crate::egress::configure(None)?;
        let target = Destination::new("site.example", 443)?;
        let dial = || async {
            let mut waited = false;
            let result = client
                .connect(
                    &target,
                    &egress.dialer,
                    egress.resolver.as_ref(),
                    Some(Duration::from_millis(100)),
                    &mut waited,
                )
                .await;
            assert!(matches!(result, Err(Failure::Tls(Kind::Unreachable))));
            waited
        };
        let (a, b) = tokio::join!(dial(), dial());
        assert!(!a && !b);
        assert!(!dial().await);
        let start = Instant::now();
        let expired = client
            .authenticate(
                &egress.dialer,
                egress.resolver.as_ref(),
                Some(Duration::from_millis(100)),
                start + Duration::from_millis(30),
                &mut false,
            )
            .await;
        assert!(matches!(expired, Err(Failure::Unavailable)));
        assert!(dial().await);
        assert!(start.elapsed() >= Duration::from_millis(340));
        Ok(())
    }

    #[test]
    fn identity_is_bound_to_owner_endpoint_and_regular_private_key() -> Result<()> {
        let home = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let dir = home.join(".fastway/identities/127.0.0.1-443");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        assert_eq!(identity_dir(&home, Ipv4Addr::LOCALHOST.into(), 443)?, dir);
        assert!(identity_dir(&home, Ipv4Addr::LOCALHOST.into(), 80).is_err());
        let v6 = dir.with_file_name("2606:4700:4700::1111-443");
        fs::DirBuilder::new().mode(0o700).create(&v6)?;
        assert_eq!(
            identity_dir(&home, "2606:4700:4700:0:0:0:0:1111".parse()?, 443)?,
            v6
        );
        let key = dir.join("client.key");
        fs::write(&key, b"fixture")?;
        for mode in [0o600, 0o400, 0o644, 0o640, 0o700] {
            fs::set_permissions(&key, fs::Permissions::from_mode(mode))?;
            assert_eq!(
                credential(&dir, "client.key").is_ok(),
                matches!(mode, 0o600 | 0o400)
            );
        }
        fs::set_permissions(&key, fs::Permissions::from_mode(0o600))?;
        fs::hard_link(&key, dir.join("linked"))?;
        assert!(credential(&dir, "client.key").is_err());
        fs::remove_file(dir.join("linked"))?;
        fs::rename(&key, dir.join("other"))?;
        symlink("other", &key)?;
        assert!(credential(&dir, "client.key").is_err());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o750))?;
        assert!(identity_dir(&home, Ipv4Addr::LOCALHOST.into(), 443).is_err());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        symlink("127.0.0.1-443", dir.with_file_name("127.0.0.1-80"))?;
        assert!(identity_dir(&home, Ipv4Addr::LOCALHOST.into(), 80).is_err());
        fs::remove_dir_all(&home)?;
        Ok(())
    }

    #[tokio::test]
    async fn connect_preserves_hostname_and_buffered_tunnel_bytes() -> Result<()> {
        let (socket, mut server) = duplex(512);
        let target = Destination::new("www.example.com", 443)?;
        server
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\nhello")
            .await?;
        let mut stream = establish(socket, &target).await?;
        let expected = b"CONNECT www.example.com:443 HTTP/1.1\r\nHost: www.example.com:443\r\n\r\n";
        let mut request = vec![0; expected.len()];
        server.read_exact(&mut request).await?;
        assert_eq!(request, expected);
        let mut data = [0; 5];
        stream.read_exact(&mut data).await?;
        assert_eq!(&data, b"hello");
        Ok(())
    }

    #[tokio::test]
    async fn rejected_malformed_and_oversized_responses_never_open_a_tunnel() -> Result<()> {
        let target = Destination::new("www.example.com", 443)?;
        for response in [
            "HTTP/1.1 403 Forbidden\r\n\r\n",
            "HTTP/1.1 200 OK\r\n",
            "HTTP/1.0 200 OK\r\n\r\n",
            &format!("HTTP/1.1 200 OK\r\nX: {}\r\n\r\n", "a".repeat(8192)),
        ] {
            let (socket, mut server) = duplex(16384);
            server.write_all(response.as_bytes()).await?;
            server.shutdown().await?;
            assert!(establish(socket, &target).await.is_err());
        }
        Ok(())
    }
}
