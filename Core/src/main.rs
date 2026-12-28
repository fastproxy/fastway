mod config;
mod control;
mod egress;
mod outbound;
#[path = "../../Shared/private_transport.rs"]
pub mod private_transport;
mod proxy;
#[cfg(target_os = "linux")]
mod splice;
mod state;
mod subscription;

use std::{
    net::Ipv4Addr,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::PathBuf,
    sync::Arc,
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use tokio::{
    net::{TcpListener, UnixListener},
    signal::unix::{SignalKind, signal},
};

const USAGE: &str = "fastway-core --config PATH [--state-dir PATH] [--asset-dir PATH] [--proxy-port PORT] [--control-port PORT] [--control-socket PATH] [--max-connections COUNT] [--relay-buffer-kib SIZE] [--supervised | --check | --subscription-settings | --subscription-catalog [--provider NAME] | --set-subscription MINUTES [--provider NAME]]";

struct Options {
    config: PathBuf,
    state_dir: Option<PathBuf>,
    asset_dir: Option<PathBuf>,
    proxy_port: Option<u16>,
    control_port: Option<u16>,
    control_socket: Option<PathBuf>,
    max_connections: usize,
    relay_buffer_kib: usize,
    supervised: bool,
    check: bool,
    subscription_interval: Option<u64>,
    read_subscriptions: bool,
    subscription_catalog: bool,
    provider: Option<String>,
}

impl Options {
    fn parse() -> Result<Option<Self>> {
        let mut args = std::env::args_os().skip(1);
        let mut config = None;
        let mut options = Self {
            config: PathBuf::new(),
            state_dir: None,
            asset_dir: None,
            proxy_port: None,
            control_port: None,
            control_socket: None,
            max_connections: 512,
            relay_buffer_kib: 64,
            supervised: false,
            check: false,
            subscription_interval: None,
            read_subscriptions: false,
            subscription_catalog: false,
            provider: None,
        };
        while let Some(arg) = args.next() {
            let option = arg.to_str().context("invalid option")?;
            let mut value = || args.next().context("missing option value");
            match option {
                "--help" | "-h" => {
                    println!("{USAGE}");
                    return Ok(None);
                }
                "--version" => {
                    println!("fastway-core {}", env!("CARGO_PKG_VERSION"));
                    return Ok(None);
                }
                "-d" => options.asset_dir = Some(value()?.into()),
                "--config" | "-f" => config = Some(PathBuf::from(value()?)),
                "--asset-dir" => options.asset_dir = Some(value()?.into()),
                "--state-dir" => options.state_dir = Some(value()?.into()),
                "--proxy-port" => {
                    options.proxy_port = Some(value()?.to_str().context("invalid port")?.parse()?)
                }
                "--control-port" => {
                    options.control_port = Some(value()?.to_str().context("invalid port")?.parse()?)
                }
                "--control-socket" => options.control_socket = Some(value()?.into()),
                "--max-connections" => {
                    options.max_connections = value()?.to_str().context("invalid limit")?.parse()?
                }
                "--relay-buffer-kib" => {
                    options.relay_buffer_kib =
                        value()?.to_str().context("invalid buffer size")?.parse()?;
                }
                "--supervised" => options.supervised = true,
                "--check" | "-t" => options.check = true,
                "--subscription-settings" => options.read_subscriptions = true,
                "--subscription-catalog" => options.subscription_catalog = true,
                "--provider" => {
                    options.provider = Some(
                        value()?
                            .into_string()
                            .map_err(|_| anyhow::anyhow!("invalid provider name"))?,
                    )
                }
                "--set-subscription" => {
                    options.subscription_interval =
                        Some(value()?.to_str().context("invalid interval")?.parse()?)
                }
                _ => bail!("unknown option. {USAGE}"),
            }
        }
        options.config = config.context("a configuration path is required")?;
        ensure!(
            (1..=16_384).contains(&options.max_connections),
            "max connections must be 1–16384"
        );
        ensure!(
            (4..=256).contains(&options.relay_buffer_kib),
            "relay buffer must be 4–256 KiB"
        );
        Ok(Some(options))
    }
}

fn main() -> std::process::ExitCode {
    let result = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(anyhow::Error::from)
        .and_then(|runtime| runtime.block_on(run()));
    if let Err(error) = result {
        eprintln!("{error:#}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

async fn run() -> Result<()> {
    let Some(options) = Options::parse()? else {
        return Ok(());
    };
    if options.read_subscriptions {
        return subscription::settings(&options.config);
    }
    if let Some(minutes) = options.subscription_interval {
        return subscription::edit(&options.config, minutes, options.provider.as_deref());
    }
    let profile = state::read_profile(&options.config)
        .await
        .context("configuration could not be loaded")?;
    let config_path = std::fs::canonicalize(&options.config)?;
    let profile_dir = options.asset_dir.unwrap_or(
        config_path
            .parent()
            .context("cannot find profile directory")?
            .to_owned(),
    );
    if options.check {
        return state::State::check(profile, &profile_dir).await;
    }
    let state_dir = options
        .state_dir
        .unwrap_or_else(|| profile_dir.join(".fastway"));
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&state_dir)?;
    if options.subscription_catalog {
        return state::subscription_catalog(
            profile,
            profile_dir,
            state_dir,
            options.provider.as_deref(),
        )
        .await;
    }
    let listener = TcpListener::bind((
        Ipv4Addr::LOCALHOST,
        options.proxy_port.unwrap_or(profile.profile.mixed_port),
    ))
    .await?;
    let proxy_port = listener.local_addr()?.port();
    let controller = if let Some(port) = options.control_port {
        let token = std::env::var("FASTWAY_CONTROL_TOKEN")
            .context("FASTWAY_CONTROL_TOKEN is required for TCP control")?;
        ensure!(
            token.len() >= 24 && token.is_ascii(),
            "invalid control token"
        );
        Some((TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?, token))
    } else {
        None
    };
    let control_port = controller
        .as_ref()
        .map(|(listener, _)| listener.local_addr().map(|addr| addr.port()))
        .transpose()?;
    let state = Arc::new(
        state::State::new(
            profile,
            profile_dir,
            state_dir,
            proxy_port,
            options.control_socket.is_some(),
        )
        .await?,
    );
    state.start_background();
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut socket_guard = None;

    if let Some(path) = options.control_socket {
        let listener = UnixListener::bind(&path)?;
        socket_guard = Some(SocketGuard(path.clone()));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        let router = control::router(state.clone(), None);
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
    }
    if let Some((listener, token)) = controller {
        let router = control::router(state.clone(), Some(token));
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
    }

    println!(
        "{}",
        json!({"proxyPort": proxy_port, "controlPort": control_port})
    );
    tokio::select! {
        result = proxy::serve(listener, state, options.max_connections, options.relay_buffer_kib * 1024) => result?,
        _ = terminate.recv() => {},
        _ = interrupt.recv() => {},
        _ = parent_closed(options.supervised) => {}
    }
    drop(socket_guard);
    Ok(())
}

struct SocketGuard(PathBuf);
impl Drop for SocketGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn parent_closed(supervised: bool) {
    if !supervised {
        return std::future::pending().await;
    }
    let (closed, waiting) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
        let _ = closed.send(());
    });
    let _ = waiting.await;
}
