mod company;
mod config;
mod control;
mod egress;
mod import;
#[cfg(feature = "mobile")]
pub mod mobile;
mod openconnect;
mod outbound;
#[path = "../../Shared/private_transport.rs"]
pub mod private_transport;
#[path = "../../Shared/private_udp.rs"]
mod private_udp;
mod process;
mod proxy;
mod ruledata;
#[cfg(target_os = "linux")]
mod splice;
mod state;
mod subscription;
#[cfg(target_os = "macos")]
mod tun;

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

const USAGE: &str = "fastway-core --config PATH [--state-dir PATH] [--asset-dir PATH] [--proxy-port PORT] [--control-port PORT] [--control-socket PATH] [--max-connections COUNT] [--relay-buffer-kib SIZE] [--supervised | --check | --check-import [--scripted ORIGINAL] | --profile-json | --subscription-settings | --subscription-catalog [--provider NAME] | --set-subscription MINUTES [--provider NAME] | --add-subscription MINUTES | --remove-subscription NAME | --set-auto-policy adaptive|url-test]";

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
    check_import: bool,
    scripted: Option<PathBuf>,
    profile_json: bool,
    subscription_edit: Option<subscription::Edit>,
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
            check_import: false,
            scripted: None,
            profile_json: false,
            subscription_edit: None,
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
                "--check-import" => options.check_import = true,
                "--scripted" => options.scripted = Some(value()?.into()),
                "--profile-json" => options.profile_json = true,
                "--subscription-settings" => options.read_subscriptions = true,
                "--subscription-catalog" => options.subscription_catalog = true,
                "--provider" => {
                    options.provider = Some(
                        value()?
                            .into_string()
                            .map_err(|_| anyhow::anyhow!("invalid provider name"))?,
                    )
                }
                "--set-subscription"
                | "--add-subscription"
                | "--remove-subscription"
                | "--set-auto-policy" => {
                    use subscription::Edit;
                    ensure!(
                        options.subscription_edit.is_none(),
                        "incompatible subscription operations"
                    );
                    let value = value()?;
                    let value = value.to_str().context("invalid subscription option")?;
                    options.subscription_edit = Some(match option {
                        "--set-auto-policy" => Edit::AutoPolicy(value.to_owned()),
                        "--remove-subscription" => Edit::Remove(value.to_owned()),
                        "--add-subscription" => Edit::Add(value.parse()?),
                        _ => Edit::Set(value.parse()?),
                    });
                }
                _ => bail!("unknown option. {USAGE}"),
            }
        }
        options.config = config.context("a configuration path is required")?;
        ensure!(
            options.scripted.is_none() || options.check_import,
            "--scripted requires --check-import"
        );
        ensure!(
            [
                options.check,
                options.check_import,
                options.profile_json,
                options.supervised,
                options.read_subscriptions,
                options.subscription_catalog,
                options.subscription_edit.is_some()
            ]
            .into_iter()
            .filter(|b| *b)
            .count()
                <= 1,
            "incompatible operation flags"
        );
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

pub fn run_cli() -> std::process::ExitCode {
    let args = std::env::args_os();
    if args.len() == 2 {
        let helper = match args.last().as_deref().and_then(|arg| arg.to_str()) {
            Some("--openconnect-bridge") => Some(openconnect::bridge()),
            Some("--openconnect-supervisor") => Some(openconnect::supervise()),
            _ => None,
        };
        if let Some(result) = helper {
            return std::process::ExitCode::from(u8::from(result.is_err()));
        }
    }
    if let Err(error) = run() {
        eprintln!("{error:#}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

fn run() -> Result<()> {
    let Some(options) = Options::parse()? else {
        return Ok(());
    };
    if options.profile_json {
        return import::export(&options.config);
    }
    if options.read_subscriptions {
        return subscription::settings(&options.config);
    }
    if let Some(edit) = options.subscription_edit {
        return subscription::edit(&options.config, edit, options.provider.as_deref());
    }
    let mut runtime = if options.check || options.check_import {
        tokio::runtime::Builder::new_current_thread()
    } else {
        tokio::runtime::Builder::new_multi_thread()
    };
    runtime.enable_all().build()?.block_on(run_async(options))
}

async fn run_async(options: Options) -> Result<()> {
    if options.check_import {
        return import::check(
            &options.config,
            options.asset_dir.as_deref(),
            options.scripted.as_deref(),
        )
        .await;
    }
    let profile = config::CompiledProfile::load(&options.config)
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
    let mut state = state::State::new(
        profile,
        profile_dir,
        state_dir,
        proxy_port,
        options.control_socket.is_some(),
    )
    .await?;
    if options.supervised {
        state.configure_company()?;
    }
    let state = Arc::new(state);
    let permits = Arc::new(tokio::sync::Semaphore::new(options.max_connections));
    #[cfg(target_os = "macos")]
    let _tun = options
        .supervised
        .then(|| {
            tun::listen(
                proxy_port,
                state.clone(),
                permits.clone(),
                options.relay_buffer_kib * 1024,
            )
        })
        .transpose()?;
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
    let shutdown = tokio_util::sync::CancellationToken::new();
    let parent = async {
        if let Some(vpn) = &state.company {
            vpn.supervise(shutdown.clone()).await;
        } else {
            parent_closed(options.supervised).await;
        }
    };
    tokio::pin!(parent);
    let result = tokio::select! {
        result = proxy::serve(listener, state.clone(), permits, options.relay_buffer_kib * 1024) => result,
        _ = terminate.recv() => Ok(()),
        _ = interrupt.recv() => Ok(()),
        _ = &mut parent => return Ok(()),
    };
    if state.company.is_some() {
        shutdown.cancel();
        parent.await;
    }
    drop(socket_guard);
    Ok(result?)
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
