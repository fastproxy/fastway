mod admin;
mod admission;
mod cli;
mod privacy;
mod privacy_wg;
#[path = "../../Shared/private_transport.rs"]
pub mod private_transport;
#[path = "../../Shared/private_udp.rs"]
mod private_udp;
mod quic;
mod target;
mod tunnel;
#[cfg(target_os = "linux")]
mod unified;

use std::{
    fs::File,
    io::Write,
    net::{SocketAddr, TcpListener as TcpSocket, UdpSocket},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use cli::{Mode, Options};
use nix::{libc, unistd::Uid};
use private_transport::{Listener, Transport};
use quic::Quic;
use rustls::{
    RootCertStore, ServerConfig,
    crypto::ring,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, pem::PemObject},
    server::WebPkiClientVerifier,
};
use socket2::{Domain, Socket, Type};
use tokio::{net::TcpListener, sync::Semaphore, time::timeout};
use tokio_rustls::TlsAcceptor;

const HANDSHAKE: Duration = Duration::from_secs(8);

fn credential(dir: &Path, name: &str) -> Result<File> {
    owned_credential(dir, name, Uid::effective().as_raw())
}

fn owned_credential(dir: &Path, name: &str, owner: u32) -> Result<File> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(name))?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= 64 * 1024 && meta.mode() & 0o022 == 0,
        "unsafe credential"
    );
    if name == "server.key" {
        ensure!(
            meta.uid() == owner
                && meta.nlink() == 1
                && matches!(meta.mode() & 0o7777, 0o400 | 0o600),
            "unsafe key"
        );
    }
    Ok(file)
}

struct Identity {
    client_cas: Vec<CertificateDer<'static>>,
    cert: CertificateDer<'static>,
    key: PrivatePkcs8KeyDer<'static>,
}

fn identity(dir: &Path) -> Result<Identity> {
    let client_cas = CertificateDer::pem_reader_iter(credential(dir, "client-ca.crt")?)
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(!client_cas.is_empty(), "Missing client CA");
    Ok(Identity {
        client_cas,
        cert: CertificateDer::from_pem_reader(credential(dir, "server.crt")?)?,
        key: PrivatePkcs8KeyDer::from_pem_reader(credential(dir, "server.key")?)?,
    })
}

fn tls_config(identity: Identity) -> Result<ServerConfig> {
    let provider = Arc::new(ring::default_provider());
    let mut roots = RootCertStore::empty();
    for ca in identity.client_cas {
        roots.add(ca)?;
    }
    let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .clear_root_hint_subjects()
        .build()?;
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![identity.cert], identity.key.into())?;
    config.send_tls13_tickets = 0;
    Ok(config)
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if admin::requested(&args) {
        return admin::run(args);
    }
    let json = args.iter().any(|a| a == "--json");
    let (flags, rest): (Vec<_>, Vec<_>) = args.into_iter().partition(|a| a == "--json");
    let Ok(options) = cli::options(rest.into_iter()) else {
        return admin::error(cli::USAGE, json, 2);
    };
    if flags.len() > 1 || json && !options.check {
        return admin::error("Use --json with a management command or --check.", json, 2);
    }
    if options.check {
        return admin::checked(&options.dir, options.mode, json);
    }
    match run(options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => admin::error(&error.to_string(), false, 1),
    }
}

#[derive(serde::Serialize)]
struct CertificateLifetime {
    server_seconds: u64,
    client_ca_seconds: u64,
}

fn validate(dir: &Path, mode: Mode) -> Result<CertificateLifetime> {
    let identity = identity(dir).context("Cannot load server credentials")?;
    let server = tunnel::hysteria2::deadline(&identity.cert)?;
    let client_ca = identity
        .client_cas
        .iter()
        .map(tunnel::hysteria2::deadline)
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .min()
        .context("Missing client CA")?;
    if matches!(mode, Mode::PrivacyH3 | Mode::PrivacyWg(_)) {
        privacy::Grant::load(dir, &identity.cert).context("Cannot load paired device")?;
    }
    tls_config(identity).context("Cannot load server credentials")?;
    let now = tokio::time::Instant::now();
    Ok(CertificateLifetime {
        server_seconds: server.saturating_duration_since(now).as_secs(),
        client_ca_seconds: client_ca.saturating_duration_since(now).as_secs(),
    })
}

fn run(options: Options) -> Result<()> {
    let Options {
        address,
        dir,
        mode,
        stats,
        udp_ports,
        ..
    } = options;
    let identity = identity(&dir).context("Cannot load server credentials")?;
    if let Some(ports) = udp_ports {
        ports.enable()?;
    }
    if let Mode::Unified {
        workers,
        multi_port,
    } = mode
    {
        #[cfg(target_os = "linux")]
        return unified::run(address, multi_port, workers, identity);
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (workers, multi_port);
            anyhow::bail!("Unified mode requires Linux");
        }
    }
    standalone(address, dir, mode, stats, identity)
}

fn listener_socket(address: SocketAddr, kind: Type) -> std::io::Result<Socket> {
    let socket = Socket::new(Domain::for_address(address), kind, None)?;
    if address.is_ipv6() {
        socket.set_only_v6(!address.ip().is_unspecified())?;
    }
    if kind == Type::STREAM {
        socket.set_reuse_address(true)?;
    }
    Ok(socket)
}

fn bind_tcp(address: SocketAddr) -> std::io::Result<TcpSocket> {
    let socket = listener_socket(address, Type::STREAM)?;
    socket.bind(&address.into())?;
    socket.listen(1024)?;
    Ok(socket.into())
}

fn bind_udp(address: SocketAddr) -> std::io::Result<UdpSocket> {
    let socket = listener_socket(address, Type::DGRAM)?;
    socket.bind(&address.into())?;
    Ok(socket.into())
}

#[tokio::main]
async fn standalone(
    address: SocketAddr,
    dir: PathBuf,
    mode: Mode,
    stats: bool,
    identity: Identity,
) -> Result<()> {
    let bind_udp = || bind_udp(address).context("Cannot bind UDP listener");
    let bind_tcp = || bind_tcp(address).context("Cannot bind listener");
    let group = match mode {
        Mode::Primary => Some(Group::Primary(bind_tcp()?)),
        Mode::Hy2 => Some(Group::Hy2(bind_udp()?)),
        Mode::Multi => Some(Group::Multi(bind_tcp()?, bind_udp()?)),
        Mode::PrivacyH3 | Mode::PrivacyWg(_) | Mode::Hy2Bbr | Mode::QuicBbr => None,
        Mode::Unified { .. } => unreachable!(),
    };
    if let Some(group) = group {
        return group.serve(identity, None, 0, 1).await;
    }
    let sessions = Arc::new(Semaphore::new(128));
    let handshakes = Arc::new(Semaphore::new(32));
    let sources = Arc::new(admission::Sources::default());
    if matches!(mode, Mode::PrivacyH3 | Mode::PrivacyWg(_)) {
        let grant =
            privacy::Grant::load(&dir, &identity.cert).context("Cannot load paired device")?;
        let gateway = async {
            if let Mode::PrivacyWg(backend) = mode {
                return privacy_wg::serve(
                    address,
                    identity,
                    backend,
                    grant.clone(),
                    handshakes,
                    sources,
                )
                .await;
            }
            tunnel::multi_quic::Listener::bind_privacy(
                address,
                identity,
                Quic::bbr(false)?,
                grant.clone(),
            )?
            .serve(sessions, handshakes, sources)
            .await
        };
        return grant.run(&dir, gateway).await;
    }
    let quic = Quic::bbr(stats)?;
    if mode == Mode::Hy2Bbr {
        return tunnel::hysteria2::Listener::bind(bind_udp()?, identity, quic)?
            .serve(sessions, handshakes, sources)
            .await;
    }
    tunnel::multi_quic::Listener::bind(bind_udp()?, identity, quic)?
        .serve(sessions, handshakes, sources)
        .await
}

enum Group {
    Primary(TcpSocket),
    Hy2(UdpSocket),
    Multi(TcpSocket, UdpSocket),
}

impl Group {
    async fn serve(
        self,
        identity: Identity,
        ready: Option<UnixStream>,
        index: usize,
        workers: usize,
    ) -> Result<()> {
        let sessions = Arc::new(Semaphore::new(if matches!(self, Self::Multi(..)) {
            128
        } else {
            256
        }));
        let (handshakes, sources) = admission::for_worker(index, workers);
        let (tcp, udp) = match self {
            Self::Primary(tcp) => (tcp, None),
            Self::Hy2(udp) => {
                let listener = tunnel::hysteria2::Listener::bind(udp, identity, Quic::Default)?;
                initialized(ready)?;
                return listener.serve(sessions, handshakes, sources).await;
            }
            Self::Multi(tcp, udp) => {
                let peer = Identity {
                    client_cas: identity.client_cas.clone(),
                    cert: identity.cert.clone(),
                    key: identity.key.clone_key(),
                };
                (
                    tcp,
                    Some(tunnel::multi_quic::Listener::bind(
                        udp,
                        peer,
                        Quic::Default,
                    )?),
                )
            }
        };
        tcp.set_nonblocking(true)?;
        let listener = TcpListener::from_std(tcp)?;
        let expires = tunnel::hysteria2::deadline(&identity.cert)?;
        let mut config = tls_config(identity).context("Cannot load server credentials")?;
        let multi = udp.is_some();
        config.alpn_protocols = if multi {
            tcp_transports().map(|p| p.alpn().to_vec()).collect()
        } else {
            vec![b"h2".to_vec(), b"http/1.1".to_vec()]
        };
        let tls = TlsAcceptor::from(Arc::new(config));
        initialized(ready)?;
        let tcp = serve_tcp(
            listener,
            tls,
            expires,
            multi,
            sessions.clone(),
            handshakes.clone(),
            sources.clone(),
        );
        if let Some(udp) = udp {
            tokio::select! {
                result = tcp => result,
                result = udp.serve(sessions, handshakes, sources) => result,
            }
        } else {
            tcp.await
        }
    }
}

fn initialized(ready: Option<UnixStream>) -> Result<()> {
    if let Some(mut channel) = ready {
        channel.write_all(&[1])?;
    }
    Ok(())
}

fn tcp_transports() -> impl Iterator<Item = Transport> {
    Transport::ALL
        .iter()
        .copied()
        .filter(|kind| kind.listener() == Listener::Tcp)
}

async fn serve_tcp(
    listener: TcpListener,
    tls: TlsAcceptor,
    expires: tokio::time::Instant,
    multi: bool,
    sessions: Arc<Semaphore>,
    handshakes: Arc<Semaphore>,
    sources: Arc<admission::Sources>,
) -> Result<()> {
    loop {
        let session = sessions.clone().acquire_owned().await?;
        let slot = handshakes.clone().acquire_owned().await?;
        let Ok((stream, peer)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let Some(handshake) = sources.admit(peer.ip(), slot) else {
            continue;
        };
        let tls = tls.clone();
        let sessions = sessions.clone();
        tokio::spawn(async move {
            let _session = session;
            let _ = stream.set_nodelay(true);
            let Ok(Ok(client)) = timeout(HANDSHAKE, tls.accept(stream)).await else {
                return;
            };
            drop(handshake);
            let tls = client.get_ref().1;
            let Some(peer_expiry) = tls
                .peer_certificates()
                .and_then(|c| c.first())
                .and_then(|c| tunnel::hysteria2::deadline(c).ok())
            else {
                return;
            };
            let deadline = expires.min(peer_expiry);
            if deadline <= tokio::time::Instant::now() {
                return;
            }
            let serve = async move {
                let alpn = client.get_ref().1.alpn_protocol();
                if multi {
                    if let Some(kind) = tcp_transports().find(|p| Some(p.alpn()) == alpn) {
                        let _ = tunnel::serve_private(kind, client).await;
                    }
                } else {
                    match alpn {
                        Some(b"h2") => {
                            let _ = tunnel::multiplex::serve(client, sessions).await;
                        }
                        Some(b"http/1.1") | None => {
                            let _ = tunnel::serve(client).await;
                        }
                        Some(_) => (),
                    }
                }
            };
            let _ = tokio::time::timeout_at(deadline, serve).await;
        });
    }
}

#[cfg(test)]
mod listener_tests {
    use super::*;

    #[test]
    fn only_an_ipv6_wildcard_accepts_both_families() {
        for kind in [Type::STREAM, Type::DGRAM] {
            for (addr, v6_only) in [("[::]:443", false), ("[::1]:443", true)] {
                let socket = listener_socket(addr.parse().unwrap(), kind).unwrap();
                assert_eq!(socket.only_v6().unwrap(), v6_only);
            }
        }
    }
}
