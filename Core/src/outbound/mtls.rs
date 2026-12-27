pub(super) mod multiplex;

use std::{
    fs::{self, File},
    io::ErrorKind,
    net::Ipv4Addr,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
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

#[derive(Debug, Clone, Copy, thiserror::Error, PartialEq, Eq)]
pub(crate) enum Failure {
    #[error("private transport unreachable")]
    Unreachable,
    #[error("private connection rejected")]
    Rejected,
}

impl Failure {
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
    address: Destination,
    server_name: ServerName<'static>,
    tls: TlsConnector,
    pool: Option<Box<multiplex::Pool>>,
}

impl Client {
    pub(super) fn load(node: &Node) -> Result<Self> {
        let multiplex = match node.network.as_deref() {
            None | Some("tcp" | "raw") => false,
            Some("h2") => true,
            Some(_) => anyhow::bail!("unsupported private transport"),
        };
        let ip: Ipv4Addr = node.server.parse()?;
        let address = Destination::new(&node.server, node.port)?;
        ensure!(
            node.password.is_none()
                && node.uuid.is_none()
                && node.servername.is_none()
                && node.reality_opts.is_none(),
            "unexpected credentials or server name"
        );
        let home = PathBuf::from(std::env::var_os("HOME").context("missing home directory")?);
        let dir = identity_dir(&home, ip, node.port)?;
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from_pem_reader(credential(
            &dir,
            "server-ca.crt",
        )?)?)?;
        let cert = CertificateDer::from_pem_reader(credential(&dir, "client.crt")?)?;
        let key = PrivatePkcs8KeyDer::from_pem_reader(credential(&dir, "client.key")?)?;
        let mut config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_root_certificates(roots)
            .with_client_auth_cert(vec![cert], key.into())?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        if multiplex {
            config.alpn_protocols.insert(0, b"h2".to_vec());
        }
        Ok(Self {
            pool: multiplex.then(Box::default),
            address,
            server_name: ServerName::IpAddress(ip.into()),
            tls: TlsConnector::from(Arc::new(config)),
        })
    }

    pub(crate) async fn connect(
        &self,
        target: &Destination,
        dialer: &Arc<TransportDialer>,
        resolver: &dyn DnsResolver,
        auth_budget: Option<Duration>,
    ) -> Result<BoxStream, Failure> {
        if !matches!(target.port, 80 | 443) || target.ip.is_some_and(|ip| ip.is_ipv6()) {
            return Err(Failure::Rejected);
        }
        if let Some(pool) = &self.pool {
            return pool.open(self, target, dialer, resolver, auth_budget).await;
        }
        let (tls, deadline) = self.authenticate(dialer, resolver, auth_budget).await?;
        http1(tls, target, deadline).await
    }

    async fn authenticate(
        &self,
        dialer: &TransportDialer,
        resolver: &dyn DnsResolver,
        auth_budget: Option<Duration>,
    ) -> Result<
        (
            tokio_rustls::client::TlsStream<tokio::net::TcpStream>,
            Instant,
        ),
        Failure,
    > {
        let authenticate = async {
            let socket = dial_direct(&self.address, dialer, resolver)
                .await
                .map_err(|error| match error.downcast_ref::<TransportError>() {
                    Some(TransportError::Tcp(e)) => Failure::transport(e.kind()),
                    _ => Failure::Rejected,
                })?;
            let deadline = Instant::now() + Duration::from_secs(10);
            let tls = self.tls.connect(self.server_name.clone(), socket);
            let tls = timeout_at(deadline, tls)
                .await
                .map_err(|_| Failure::Unreachable)?
                .map_err(|e| Failure::transport(e.kind()))?;
            Ok((tls, deadline))
        };
        match auth_budget {
            Some(budget) => tokio::time::timeout(budget, authenticate)
                .await
                .map_err(|_| Failure::Unreachable)?,
            None => authenticate.await,
        }
    }
}

async fn http1(
    tls: tokio_rustls::client::TlsStream<tokio::net::TcpStream>,
    target: &Destination,
    deadline: Instant,
) -> Result<BoxStream, Failure> {
    match timeout_at(deadline, establish(tls, target)).await {
        Ok(Ok(stream)) => Ok(Box::new(stream)),
        _ => Err(Failure::Rejected),
    }
}

fn identity_dir(home: &Path, ip: Ipv4Addr, port: u16) -> Result<PathBuf> {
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
    if name == "client.key" {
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
    let authority = format!("{}:{}", target.host, target.port);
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
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
    use tokio::io::duplex;

    impl super::super::Connector {
        pub(crate) fn refused_primary(port: u16) -> Result<Self> {
            let config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
                .with_protocol_versions(&[&rustls::version::TLS13])?
                .with_root_certificates(RootCertStore::empty())
                .with_no_client_auth();
            Ok(Self::FastwayMtls(Client {
                pool: None,
                address: Destination::new("127.0.0.1", port)?,
                server_name: ServerName::IpAddress(Ipv4Addr::LOCALHOST.into()),
                tls: TlsConnector::from(Arc::new(config)),
            }))
        }
    }

    #[test]
    fn identity_is_bound_to_owner_endpoint_and_regular_private_key() -> Result<()> {
        let home = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let dir = home.join(".fastway/identities/127.0.0.1-443");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        assert_eq!(identity_dir(&home, Ipv4Addr::LOCALHOST, 443)?, dir);
        assert!(identity_dir(&home, Ipv4Addr::LOCALHOST, 80).is_err());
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
        assert!(identity_dir(&home, Ipv4Addr::LOCALHOST, 443).is_err());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        symlink("127.0.0.1-443", dir.with_file_name("127.0.0.1-80"))?;
        assert!(identity_dir(&home, Ipv4Addr::LOCALHOST, 80).is_err());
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
