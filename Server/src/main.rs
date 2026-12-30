mod admission;
mod privacy;
mod privacy_wg;
#[path = "../../Shared/private_transport.rs"]
pub mod private_transport;
#[path = "../../Shared/private_udp.rs"]
mod private_udp;
mod quic;
mod target;
mod tunnel;

use std::{
    ffi::OsString,
    fs::File,
    net::SocketAddrV4,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use nix::{libc, unistd::Uid};
use private_transport::{Listener, Transport};
use quic::Quic;
use rustls::{
    RootCertStore, ServerConfig,
    crypto::ring,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, pem::PemObject},
    server::WebPkiClientVerifier,
};
use tokio::{net::TcpListener, sync::Semaphore, time::timeout};
use tokio_rustls::TlsAcceptor;

const HANDSHAKE: Duration = Duration::from_secs(8);
const USAGE: &str = "fastway-server [--hysteria2 | --multi | --quic-bbr | --hysteria2-bbr | --fwp-h3 | --fwp-wg BACKEND_PORT] [--quic-stats] [--udp-ports PORTS] --listen 0.0.0.0:443 --credentials-dir PATH";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Primary,
    Hy2,
    Multi,
    QuicBbr,
    Hy2Bbr,
    PrivacyH3,
    PrivacyWg(u16),
}

struct Options {
    address: SocketAddrV4,
    dir: PathBuf,
    mode: Mode,
    stats: bool,
    udp_ports: Option<tunnel::datagram::Ports>,
}

fn options(mut args: impl Iterator<Item = OsString>) -> Result<Options> {
    let mut listen: Option<SocketAddrV4> = None;
    let mut dir = None;
    let mut mode = Mode::Primary;
    let mut stats = false;
    let mut udp_ports = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--listen") if listen.is_none() => {
                listen = Some(
                    args.next()
                        .context(USAGE)?
                        .to_str()
                        .context(USAGE)?
                        .parse()?,
                );
            }
            Some("--udp-ports") if udp_ports.is_none() => {
                let value = args.next().context(USAGE)?;
                udp_ports = Some(
                    tunnel::datagram::Ports::parse(value.to_str().context(USAGE)?)
                        .context(USAGE)?,
                );
            }
            Some("--credentials-dir") if dir.is_none() => {
                let value = args.next().context(USAGE)?;
                ensure!(
                    !value.is_empty() && !value.as_encoded_bytes().starts_with(b"--"),
                    USAGE
                );
                dir = Some(PathBuf::from(value));
            }
            Some("--hysteria2") if mode == Mode::Primary => mode = Mode::Hy2,
            Some("--multi") if mode == Mode::Primary => mode = Mode::Multi,
            Some("--quic-bbr") if mode == Mode::Primary => mode = Mode::QuicBbr,
            Some("--hysteria2-bbr") if mode == Mode::Primary => mode = Mode::Hy2Bbr,
            Some("--fwp-h3" | "--privacy-h3") if mode == Mode::Primary => mode = Mode::PrivacyH3,
            Some("--fwp-wg" | "--privacy-wg") if mode == Mode::Primary => {
                let arg = args.next().context(USAGE)?;
                let port = arg.to_str().context(USAGE)?;
                ensure!(
                    !port.starts_with('0') && port.bytes().all(|b| b.is_ascii_digit()),
                    USAGE
                );
                mode = Mode::PrivacyWg(port.parse()?);
            }
            Some("--quic-stats") if !stats => stats = true,
            _ => bail!(USAGE),
        }
    }
    ensure!(
        !stats || matches!(mode, Mode::QuicBbr | Mode::Hy2Bbr),
        USAGE
    );
    let address = listen.filter(|addr| addr.port() > 0).context(USAGE)?;
    if let Mode::PrivacyWg(backend) = mode {
        ensure!(backend != address.port() && udp_ports.is_none(), USAGE);
    }
    Ok(Options {
        address,
        dir: dir.context(USAGE)?,
        stats,
        udp_ports,
        mode,
    })
}

fn credential(dir: &Path, name: &str) -> Result<File> {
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
            meta.uid() == Uid::effective().as_raw()
                && meta.nlink() == 1
                && matches!(meta.mode() & 0o7777, 0o400 | 0o600),
            "unsafe key"
        );
    }
    Ok(file)
}

struct Identity {
    client_ca: CertificateDer<'static>,
    cert: CertificateDer<'static>,
    key: PrivatePkcs8KeyDer<'static>,
}

fn identity(dir: &Path) -> Result<Identity> {
    Ok(Identity {
        client_ca: CertificateDer::from_pem_reader(credential(dir, "client-ca.crt")?)?,
        cert: CertificateDer::from_pem_reader(credential(dir, "server.crt")?)?,
        key: PrivatePkcs8KeyDer::from_pem_reader(credential(dir, "server.key")?)?,
    })
}

fn tls_config(identity: Identity) -> Result<ServerConfig> {
    let provider = Arc::new(ring::default_provider());
    let mut roots = RootCertStore::empty();
    roots.add(identity.client_ca)?;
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

#[tokio::main]
async fn main() -> ExitCode {
    if let Err(error) = run().await {
        eprintln!("{error}");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

async fn run() -> Result<()> {
    let Options {
        address,
        dir,
        mode,
        stats,
        udp_ports,
    } = options(std::env::args_os().skip(1)).context(USAGE)?;
    if let Some(ports) = udp_ports {
        ports.enable()?;
    }
    let identity = identity(&dir).context("Cannot load server credentials")?;
    let sessions = Arc::new(Semaphore::new(match mode {
        Mode::Primary | Mode::Hy2 => 256,
        Mode::Multi | Mode::QuicBbr | Mode::Hy2Bbr | Mode::PrivacyH3 | Mode::PrivacyWg(_) => 128,
    }));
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
    let quic = match mode {
        Mode::QuicBbr | Mode::Hy2Bbr => Quic::bbr(stats)?,
        _ => Quic::Default,
    };
    if matches!(mode, Mode::Hy2 | Mode::Hy2Bbr) {
        return tunnel::hysteria2::Listener::bind(address, identity, quic)?
            .serve(sessions, handshakes, sources)
            .await;
    }
    if mode == Mode::QuicBbr {
        return tunnel::multi_quic::Listener::bind(address, identity, quic)?
            .serve(sessions, handshakes, sources)
            .await;
    }
    let udp = if mode == Mode::Multi {
        let peer = Identity {
            client_ca: identity.client_ca.clone(),
            cert: identity.cert.clone(),
            key: identity.key.clone_key(),
        };
        Some(tunnel::multi_quic::Listener::bind(address, peer, quic)?)
    } else {
        None
    };
    let tcp = serve_tcp(
        address,
        identity,
        mode,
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

fn tcp_transports() -> impl Iterator<Item = Transport> {
    Transport::ALL
        .iter()
        .copied()
        .filter(|kind| kind.listener() == Listener::Tcp)
}

async fn serve_tcp(
    address: SocketAddrV4,
    identity: Identity,
    mode: Mode,
    sessions: Arc<Semaphore>,
    handshakes: Arc<Semaphore>,
    sources: Arc<admission::Sources>,
) -> Result<()> {
    let expires = tunnel::hysteria2::deadline(&identity.cert)?;
    let mut config = tls_config(identity).context("Cannot load server credentials")?;
    config.alpn_protocols = if mode == Mode::Multi {
        tcp_transports().map(|p| p.alpn().to_vec()).collect()
    } else {
        vec![b"h2".to_vec(), b"http/1.1".to_vec()]
    };
    let tls = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind(address)
        .await
        .context("Cannot bind listener")?;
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
                if mode == Mode::Multi {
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
mod tests {
    use super::*;

    #[test]
    fn bbr_listeners_are_exclusive_and_statistics_require_opt_in() {
        let parse = |flags: &str| {
            options(
                format!("--listen 127.0.0.1:443 --credentials-dir credentials {flags}")
                    .split_whitespace()
                    .map(OsString::from),
            )
        };
        for (flag, mode) in [
            ("--hysteria2-bbr", Mode::Hy2Bbr),
            ("--quic-bbr", Mode::QuicBbr),
        ] {
            let options = parse(flag).unwrap();
            assert_eq!(options.mode, mode);
            assert!(!options.stats);
            let options = parse(&format!("--quic-stats {flag}")).unwrap();
            assert_eq!(options.mode, mode);
            assert!(options.stats);
            for bad in [
                "--multi",
                "--hysteria2",
                "--quic-bbr",
                "--hysteria2-bbr",
                "--quic-stats --quic-stats",
            ] {
                assert!(parse(&format!("{flag} {bad}")).is_err());
            }
        }
        for bad in ["", "--multi", "--hysteria2"] {
            assert!(parse(&format!("{bad} --quic-stats")).is_err());
        }
    }

    #[test]
    fn hysteria2_is_an_explicit_listener_choice() {
        let parse = |line: &str| options(line.split_whitespace().map(OsString::from));
        let required = "--listen 127.0.0.1:443 --credentials-dir credentials";
        assert_eq!(parse(required).unwrap().mode, Mode::Primary);
        assert_eq!(
            parse(&format!("--hysteria2 {required}")).unwrap().mode,
            Mode::Hy2
        );
        assert_eq!(
            parse(&format!("{required} --hysteria2")).unwrap().mode,
            Mode::Hy2
        );
        assert_eq!(
            parse(&format!("{required} --multi")).unwrap().mode,
            Mode::Multi
        );
        for bad in [
            "--multi --multi",
            "--multi --hysteria2",
            "--hysteria2 --multi",
        ] {
            assert!(parse(&format!("{required} {bad}")).is_err());
        }
        assert!(parse("--listen 127.0.0.1:8443 --credentials-dir --multi").is_err());
        assert!(parse(&format!("{required} --hysteria2 --hysteria2")).is_err());
        assert!(parse("--listen 127.0.0.1:443 --credentials-dir --hysteria2").is_err());
    }

    #[test]
    fn privacy_listeners_are_exclusive_and_cannot_use_the_public_port_for_local_wireguard() {
        let parse = |flags: &str| {
            options(
                format!("--listen 127.0.0.1:443 --credentials-dir credentials {flags}")
                    .split_whitespace()
                    .map(OsString::from),
            )
        };
        for flag in ["--fwp-wg", "--privacy-wg"] {
            assert_eq!(
                parse(&format!("{flag} 51821")).unwrap().mode,
                Mode::PrivacyWg(51821)
            );
        }
        for flag in ["--fwp-h3", "--privacy-h3"] {
            assert_eq!(
                parse(&format!("{flag} --udp-ports 443")).unwrap().mode,
                Mode::PrivacyH3
            );
        }
        for bad in [
            "--fwp-raw",
            "--privacy-unknown",
            "--fwp-wg 99 --privacy-h3",
            "--privacy-wg 99 --fwp-h3",
            "--privacy-h3 --fwp-h3",
            "--privacy-wg 99 --fwp-wg 99",
            "--fwp-wg",
            "--fwp-wg 0",
            "--fwp-wg 443",
            "--fwp-wg +10",
            "--fwp-wg 001",
            "--fwp-wg 65536",
            "--fwp-wg 99 --udp-ports 443",
            "--fwp-h3 --multi",
            "--multi --fwp-wg 99",
            "--fwp-h3 --fwp-wg 99",
            "--fwp-wg 99 --fwp-h3",
            "--fwp-h3 --quic-stats",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
