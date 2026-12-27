mod admission;
mod target;
mod tunnel;

use std::{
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
use rustls::{
    RootCertStore, ServerConfig,
    crypto::ring,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, pem::PemObject},
    server::WebPkiClientVerifier,
};
use tokio::{net::TcpListener, sync::Semaphore, time::timeout};
use tokio_rustls::TlsAcceptor;

const HANDSHAKE: Duration = Duration::from_secs(8);
const USAGE: &str = "fastway-server --listen 0.0.0.0:443 --credentials-dir PATH";

fn options() -> Result<(SocketAddrV4, PathBuf)> {
    let mut args = std::env::args_os().skip(1);
    let mut listen: Option<SocketAddrV4> = None;
    let mut dir = None;
    while let Some(arg) = args.next() {
        let value = args.next().context(USAGE)?;
        match arg.to_str() {
            Some("--listen") if listen.is_none() => {
                listen = Some(value.to_str().context(USAGE)?.parse()?);
            }
            Some("--credentials-dir") if dir.is_none() => dir = Some(PathBuf::from(value)),
            _ => bail!(USAGE),
        }
    }
    Ok((
        listen.filter(|addr| addr.port() > 0).context(USAGE)?,
        dir.context(USAGE)?,
    ))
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

fn acceptor(dir: &Path) -> Result<TlsAcceptor> {
    let provider = Arc::new(ring::default_provider());
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from_pem_reader(credential(
        dir,
        "client-ca.crt",
    )?)?)?;
    let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .clear_root_hint_subjects()
        .build()?;
    let cert = CertificateDer::from_pem_reader(credential(dir, "server.crt")?)?;
    let key = PrivatePkcs8KeyDer::from_pem_reader(credential(dir, "server.key")?)?;
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![cert], key.into())?;
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    config.send_tls13_tickets = 0;
    Ok(TlsAcceptor::from(Arc::new(config)))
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
    let (address, dir) = options().context(USAGE)?;
    let tls = acceptor(&dir).context("Cannot load server credentials")?;
    let listener = TcpListener::bind(address)
        .await
        .context("Cannot bind listener")?;
    let sessions = Arc::new(Semaphore::new(256));
    let handshakes = Arc::new(Semaphore::new(32));
    let sources = Arc::new(admission::Sources::default());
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
            match client.get_ref().1.alpn_protocol() {
                Some(b"h2") => {
                    let _ = tunnel::multiplex::serve(client, sessions).await;
                }
                Some(b"http/1.1") | None => {
                    let _ = tunnel::serve(client).await;
                }
                Some(_) => (),
            }
        });
    }
}
