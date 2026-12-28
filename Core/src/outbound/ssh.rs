use super::{BoxStream, Destination, Node, raw_tcp};
use anyhow::{Context, Result, anyhow, ensure};
use russh::{
    ChannelStream, client,
    keys::{Algorithm, HashAlg, PublicKey, PublicKeyOrCertificate, ssh_key::Fingerprint},
};
use std::{
    io,
    net::Shutdown,
    os::fd::AsFd,
    pin::Pin,
    sync::Arc,
    task::{Context as TaskContext, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf},
    net::TcpStream,
};

#[path = "../../../Shared/ssh_auth.rs"]
mod auth;

pub(super) async fn paired(
    mut tls: tokio_rustls::client::TlsStream<TcpStream>,
    target: &Destination,
) -> Result<BoxStream> {
    let password = auth::password(tls.get_ref().1)?;
    let mut digest = [0; 32];
    tls.read_exact(&mut digest).await?;
    let guard = CloseSocket(tls.get_ref().0.as_fd().try_clone_to_owned()?.into());
    connect_on(
        tls,
        guard,
        target,
        "fastway",
        &password,
        Arc::from([Fingerprint::Sha256(digest)]),
    )
    .await
}

pub struct Client {
    username: String,
    password: String,
    pins: Arc<[Fingerprint]>,
}

struct HostKeys(Arc<[Fingerprint]>);

impl client::Handler for HostKeys {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        presented: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = presented else {
            return Ok(false);
        };
        Ok(key.algorithm() == Algorithm::Ed25519
            && self.0.contains(&key.fingerprint(HashAlg::Sha256)))
    }
}

fn pin(value: &str) -> Option<Fingerprint> {
    let value = value.trim();
    if value.len() > 1024 || value.contains(['\n', '\r']) {
        return None;
    }
    if value.starts_with("SHA256:") {
        return value.parse().ok();
    }
    let key = PublicKey::from_openssh(value).ok()?;
    (key.algorithm() == Algorithm::Ed25519).then(|| key.fingerprint(HashAlg::Sha256))
}

impl Client {
    pub(super) fn new(node: &Node) -> Result<Self> {
        ensure!(
            raw_tcp(node)
                && !node.tls
                && node.servername.is_none()
                && node.alpn.is_none()
                && node.reality_opts.is_none()
                && node.client_fingerprint.is_none()
                && node.cipher.is_none()
                && node.protocol.is_none()
                && node.obfs.is_none()
                && node.encryption.is_none()
                && node.uuid.is_none()
                && node.token.is_none()
                && node.psk.is_none()
                && node.auth.is_none()
                && node.auth_str.is_none()
                && !node.disable_sni
                && node.ports.is_none()
                && node.version.is_none()
                && node.obfs_password.is_none()
                && node.congestion_controller.is_none()
                && node.flow.is_none()
                && node
                    .extra
                    .keys()
                    .all(|key| matches!(key.as_str(), "udp" | "tfo")),
            "unsupported SSH proxy options"
        );
        let keys: Vec<_> = match (&node.host_key, &node.server_fingerprint) {
            (Some(keys), None) => keys.iter().map(String::as_str).take(17).collect(),
            (None, Some(keys)) => keys.split(',').take(17).collect(),
            _ => return Err(anyhow!("expected one SSH host pin source")),
        };
        ensure!((1..=16).contains(&keys.len()), "invalid SSH host key count");
        let pins = keys
            .into_iter()
            .map(pin)
            .collect::<Option<Vec<_>>>()
            .context("invalid SSH host key")?;
        let username = node
            .username
            .as_deref()
            .filter(|s| !s.trim().is_empty() && s.len() <= 1024)
            .context("missing SSH username")?;
        let password = node
            .password
            .as_deref()
            .filter(|s| !s.is_empty() && s.len() <= 4096)
            .context("missing SSH password")?;
        Ok(Self {
            username: username.into(),
            password: password.into(),
            pins: pins.into(),
        })
    }

    pub(super) async fn connect(
        &self,
        socket: TcpStream,
        target: &Destination,
    ) -> Result<BoxStream> {
        let socket = socket.into_std()?;
        let guard = CloseSocket(socket.try_clone()?);
        connect_on(
            TcpStream::from_std(socket)?,
            guard,
            target,
            &self.username,
            &self.password,
            self.pins.clone(),
        )
        .await
    }
}

async fn connect_on(
    socket: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    guard: CloseSocket,
    target: &Destination,
    username: &str,
    password: &str,
    pins: Arc<[Fingerprint]>,
) -> Result<BoxStream> {
    let mut config = client::Config::default();
    config.inactivity_timeout = Some(Duration::from_secs(180));
    config.max_channels = 1;
    config.window_size = 256 * 1024;
    let mut session = client::connect_stream(Arc::new(config), socket, HostKeys(pins))
        .await
        .map_err(|_| anyhow!("SSH handshake or host verification failed"))?;
    let auth = session
        .authenticate_password(username, password)
        .await
        .map_err(|_| anyhow!("SSH authentication failed"))?;
    ensure!(auth.success(), "SSH authentication rejected");
    let channel = session
        .channel_open_direct_tcpip(target.host.as_str(), u32::from(target.port), "127.0.0.1", 0)
        .await
        .map_err(|_| anyhow!("SSH forwarding denied"))?;
    Ok(Box::new(Tunnel {
        stream: channel.into_stream(),
        _socket: guard,
    }))
}

// russh spawns its transport task before key exchange finishes. Close both halves
// on cancellation, including when a timeout drops the handshake or auth future.
struct CloseSocket(std::net::TcpStream);

impl Drop for CloseSocket {
    fn drop(&mut self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

struct Tunnel {
    stream: ChannelStream<client::Msg>,
    _socket: CloseSocket,
}

impl AsyncRead for Tunnel {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for Tunnel {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbound::Connector;
    use russh::{
        Channel,
        keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
        server,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        sync::oneshot,
        time::timeout,
    };
    use xray_transport::{SystemDnsResolver, TransportDialer};

    struct Peer {
        attempts: Arc<AtomicUsize>,
        channel: Option<oneshot::Sender<Channel<server::Msg>>>,
    }

    impl server::Handler for Peer {
        type Error = russh::Error;

        async fn auth_password(
            &mut self,
            username: &str,
            password: &str,
        ) -> Result<server::Auth, Self::Error> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            Ok(if username == "test" && password == "synthetic" {
                server::Auth::Accept
            } else {
                server::Auth::reject()
            })
        }

        async fn channel_open_direct_tcpip(
            &mut self,
            channel: Channel<server::Msg>,
            host: &str,
            port: u32,
            origin: &str,
            origin_port: u32,
            reply: server::ChannelOpenHandle,
            _: &mut server::Session,
        ) -> Result<(), Self::Error> {
            assert_eq!((host, port), ("target.invalid", 443));
            assert_eq!((origin, origin_port), ("127.0.0.1", 0));
            reply.accept().await;
            assert!(self.channel.take().unwrap().send(channel).is_ok());
            Ok(())
        }
    }

    fn key() -> PrivateKey {
        Ed25519Keypair::from_seed(&rand::random()).into()
    }

    fn node(port: u16) -> Node {
        Node {
            name: "local".into(),
            kind: "ssh".into(),
            server: "127.0.0.1".into(),
            port,
            username: Some("test".into()),
            password: Some("synthetic".into()),
            ..Default::default()
        }
    }

    #[test]
    fn requires_explicit_pins_and_rejects_ambiguous_options() -> Result<()> {
        let mut n = node(22);
        assert!(Connector::from_node(&n).is_err());
        n.host_key = Some(vec![]);
        assert!(Connector::from_node(&n).is_err());
        n.host_key = Some(vec!["invalid".into()]);
        assert!(Connector::from_node(&n).is_err());
        let public = key().public_key().to_openssh()?;
        n.host_key = Some(vec![public.clone()]);
        assert!(Connector::from_node(&n).is_ok());
        n.server_fingerprint = Some(public);
        assert!(Connector::from_node(&n).is_err());
        n.host_key = None;
        n.extra.insert("private-key".into(), serde::de::IgnoredAny);
        assert!(Connector::from_node(&n).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn cancelling_the_handshake_closes_the_spawned_transport() -> Result<()> {
        use tokio::io::{AsyncBufReadExt, BufReader};
        timeout(Duration::from_secs(3), async {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let mut n = node(listener.local_addr()?.port());
            n.server_fingerprint = Some(key().public_key().to_openssh()?);
            let connector = Connector::from_node(&n)?;
            let target = Destination::new("target.invalid", 443)?;
            let dialer = Arc::new(TransportDialer::system()?);
            let peer = async {
                let (mut socket, _) = listener.accept().await?;
                socket.write_all(b"SSH-2.0-local\r\n").await?;
                let mut peer = BufReader::new(socket);
                peer.read_line(&mut String::new()).await?;
                peer.read_u8().await?;
                Ok::<_, anyhow::Error>(peer)
            };
            let mut peer = tokio::select! {
                peer = peer => peer?,
                _ = connector.connect(&target, &dialer, &SystemDnsResolver) => anyhow::bail!("handshake completed without peer"),
            };
            peer.read_to_end(&mut Vec::new()).await?;
            Ok(())
        }).await?
    }

    #[tokio::test]
    async fn verifies_identity_before_password_then_forwards_only_selected_tcp() -> Result<()> {
        timeout(Duration::from_secs(8), async {
            let host = key();
            let other = key().public_key().to_openssh()?;
            let public = host.public_key().to_openssh()?;
            let digest = host.public_key().fingerprint(HashAlg::Sha256).to_string();
            let mut config = server::Config::default();
            config.keys.push(host);
            let config = Arc::new(config);
            for (pins, fingerprint, trusted) in [
                (None, Some(other.clone()), false),
                (Some(vec![other.clone(), public.clone()]), None, true),
                (None, Some(format!("{other},{digest}")), true),
            ] {
                let listener = TcpListener::bind("127.0.0.1:0").await?;
                let attempts = Arc::new(AtomicUsize::new(0));
                let (tx, rx) = oneshot::channel();
                let peer = Peer {
                    attempts: attempts.clone(),
                    channel: Some(tx),
                };
                let mut n = node(listener.local_addr()?.port());
                n.host_key = pins;
                n.server_fingerprint = fingerprint;
                let connector = Connector::from_node(&n)?;
                let serve = async {
                    let (socket, _) = listener.accept().await?;
                    let (_handle, run) = server::start_stream(config.clone(), socket, peer).await?;
                    let _ = run.await;
                    Ok::<_, anyhow::Error>(())
                };
                let exchange = async {
                    let target = Destination::new("target.invalid", 443)?;
                    let dialer = Arc::new(TransportDialer::system()?);
                    let result = connector
                        .connect(&target, &dialer, &SystemDnsResolver)
                        .await;
                    if trusted {
                        let mut stream = result?;
                        let mut remote = rx.await?.into_stream();
                        let mut data = [0; 4];
                        stream.write_all(b"ping").await?;
                        remote.read_exact(&mut data).await?;
                        assert_eq!(&data, b"ping");
                        remote.write_all(b"pong").await?;
                        stream.read_exact(&mut data).await?;
                        assert_eq!(&data, b"pong");
                    } else {
                        let error = result.err().context("accepted mismatched host key")?;
                        assert!(!format!("{error:#}").contains("synthetic"));
                    }
                    Ok::<_, anyhow::Error>(())
                };
                tokio::try_join!(serve, exchange)?;
                assert_eq!(attempts.load(Ordering::SeqCst), usize::from(trusted));
            }
            Ok(())
        })
        .await?
    }
}
