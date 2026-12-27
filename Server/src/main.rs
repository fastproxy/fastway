mod admission;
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
use rustls::{
    RootCertStore, ServerConfig,
    crypto::ring,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, pem::PemObject},
    server::WebPkiClientVerifier,
};
use tokio::{net::TcpListener, sync::Semaphore, time::timeout};
use tokio_rustls::TlsAcceptor;

const HANDSHAKE: Duration = Duration::from_secs(8);
const USAGE: &str = "fastway-server [--hysteria2] --listen 0.0.0.0:443 --credentials-dir PATH";

struct Options {
    address: SocketAddrV4,
    dir: PathBuf,
    hysteria2: bool,
}

fn options(mut args: impl Iterator<Item = OsString>) -> Result<Options> {
    let mut listen: Option<SocketAddrV4> = None;
    let mut dir = None;
    let mut hysteria2 = false;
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
            Some("--credentials-dir") if dir.is_none() => {
                let value = args.next().context(USAGE)?;
                ensure!(!value.is_empty() && value != "--hysteria2", USAGE);
                dir = Some(PathBuf::from(value));
            }
            Some("--hysteria2") if !hysteria2 => hysteria2 = true,
            _ => bail!(USAGE),
        }
    }
    Ok(Options {
        address: listen.filter(|addr| addr.port() > 0).context(USAGE)?,
        dir: dir.context(USAGE)?,
        hysteria2,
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
        hysteria2,
    } = options(std::env::args_os().skip(1)).context(USAGE)?;
    let identity = identity(&dir).context("Cannot load server credentials")?;
    let sessions = Arc::new(Semaphore::new(256));
    let handshakes = Arc::new(Semaphore::new(32));
    let sources = Arc::new(admission::Sources::default());
    if hysteria2 {
        return tunnel::hysteria2::Listener::bind(address, identity)?
            .serve(sessions, handshakes, sources)
            .await;
    }
    let mut config = tls_config(identity).context("Cannot load server credentials")?;
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hysteria2_is_an_explicit_listener_choice() {
        let parse = |line: &str| options(line.split_whitespace().map(OsString::from));
        let required = "--listen 127.0.0.1:443 --credentials-dir credentials";
        assert!(!parse(required).unwrap().hysteria2);
        assert!(parse(&format!("--hysteria2 {required}")).unwrap().hysteria2);
        assert!(parse(&format!("{required} --hysteria2")).unwrap().hysteria2);
        assert!(parse(&format!("{required} --hysteria2 --hysteria2")).is_err());
        assert!(parse("--listen 127.0.0.1:443 --credentials-dir --hysteria2").is_err());
    }
}
