mod bridge;
mod gateway;
pub(crate) use bridge::bridge;

use std::{
    env, io,
    net::Ipv4Addr,
    os::fd::{AsRawFd, OwnedFd},
    os::unix::net::UnixStream as StdStream,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use anyhow::{Result, ensure};
use nix::{sys::socket, unistd::dup};
use serde::Deserialize;
use tokio::{
    io::{AsyncWriteExt, Interest, unix::AsyncFd},
    net::{UnixDatagram, UnixStream, unix::pipe},
    process::Command,
    sync::oneshot,
    task::JoinSet,
    time::timeout,
};
use tokio_util::sync::CancellationToken;
use zeroize::{Zeroize, Zeroizing};

const EXECUTABLE: &str = "FASTWAY_OPENCONNECT_EXECUTABLE";
const HANDSHAKE: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Login {
    gateway: String,
    username: String,
    group: String,
    ca: String,
    certificate: String,
    key_password: String,
    password: String,
}

impl Drop for Login {
    fn drop(&mut self) {
        self.key_password.zeroize();
        self.password.zeroize();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    Missing,
    Invalid,
    Timeout,
    Failed,
}

impl From<io::Error> for Failure {
    fn from(_: io::Error) -> Self {
        Self::Failed
    }
}

pub(crate) struct Link {
    pub address: Ipv4Addr,
    pub mtu: u16,
    pub dns: Option<Ipv4Addr>,
    pub socket: UnixDatagram,
}

fn file(name: &str, extensions: &[&str]) -> bool {
    let path = Path::new(name);
    path.is_absolute()
        && path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| extensions.iter().any(|ext| ext.eq_ignore_ascii_case(s)))
        && path.is_file()
}

fn gateway(value: &str) -> bool {
    let Some((scheme, rest)) = value.split_once("://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or_default();
    scheme.eq_ignore_ascii_case("https")
        && !authority.is_empty()
        && !authority.contains(['@', '%'])
        && !authority.ends_with(':')
        && !value.contains(['\\', '?', '#'])
        && !value.chars().any(|c| c.is_whitespace() || c.is_control())
        && url::Url::parse(value).is_ok_and(|url| url.has_host() && url.port() != Some(0))
}

impl Login {
    fn config(&self) -> Result<Zeroizing<String>, Failure> {
        let fields = [
            ("server", &self.gateway),
            ("cafile", &self.ca),
            ("certificate", &self.certificate),
            ("user", &self.username),
            ("authgroup", &self.group),
            ("key-password", &self.key_password),
        ];
        if self.key_password.len() > 512
            || self.password.len() > 512
            || self.password.contains(['\0', '\r', '\n'])
            || fields.iter().any(|(_, value)| {
                value.starts_with([' ', '\t']) || value.contains(['\0', '\r', '\n'])
            })
            || !gateway(&self.gateway)
            || !file(&self.ca, &["pem", "crt", "cer"])
            || !file(&self.certificate, &["p12", "pfx"])
        {
            return Err(Failure::Invalid);
        }
        let mut config = Zeroizing::new(String::with_capacity(8192));
        for (key, value) in fields {
            if !value.is_empty() {
                config.push_str(key);
                config.push('=');
                config.push_str(value);
                config.push('\n');
            }
        }
        if !self.password.is_empty() {
            config.push_str("passwd-on-stdin\n");
        }
        Ok(config)
    }
}

fn executable() -> Result<PathBuf, Failure> {
    if let Some(value) = env::var_os(EXECUTABLE) {
        let path = PathBuf::from(value);
        if !path.is_absolute() {
            return Err(Failure::Invalid);
        }
        return path.is_file().then_some(path).ok_or(Failure::Missing);
    }
    let paths = [
        "/opt/homebrew/sbin/openconnect",
        "/opt/homebrew/bin/openconnect",
        "/usr/local/sbin/openconnect",
        "/usr/local/bin/openconnect",
        "/usr/sbin/openconnect",
        "/usr/bin/openconnect",
    ]
    .into_iter()
    .map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let paths = paths.chain(env::var_os("HOME").map(|home| {
        PathBuf::from(home).join("Library/Application Support/Fastway/Tools/openconnect")
    }));
    paths
        .filter(|path| path.is_absolute())
        .find(|path| path.is_file())
        .ok_or(Failure::Missing)
}

pub(crate) async fn run(
    login: Login,
    stop: CancellationToken,
    ready: oneshot::Sender<Link>,
    physical: Option<Arc<crate::egress::Egress>>,
) -> Result<(), Failure> {
    if stop.is_cancelled() {
        return Ok(());
    }
    let mut config = login.config()?;
    let executable = executable()?;
    let relay_stop = stop.child_token();
    let mut relay = JoinSet::new();
    let _gateway_port_reservation = if let Some(physical) = physical {
        let gateway = Arc::new(gateway::Relay::bind(&login.gateway, physical, &mut config).await?);
        relay.spawn(gateway.clone().serve(relay_stop.clone()));
        Some(gateway)
    } else {
        config.push_str("no-proxy\n");
        None
    };
    let (socket, peer) = StdStream::pair()?;
    socket.set_nonblocking(true)?;
    let socket = UnixStream::from_std(socket)?;
    let (mut writer, reader) = pipe::pipe()?;
    let mut child = Command::new(env::current_exe()?)
        .arg("--openconnect-supervisor")
        .env_clear()
        .env(EXECUTABLE, executable)
        .stdin(Stdio::piped())
        .stdout(OwnedFd::from(peer))
        .stderr(reader.into_blocking_fd()?)
        .spawn()?;
    let mut password = child.stdin.take().ok_or(Failure::Failed)?;
    let connect = async {
        writer.write_all(config.as_bytes()).await?;
        drop(writer);
        drop(config);
        if !login.password.is_empty() {
            password.write_all(login.password.as_bytes()).await?;
            password.write_all(b"\n").await?;
        }
        drop(password);
        drop(login);
        bridge::receive(&socket).await
    };
    let session = async {
        let link = timeout(HANDSHAKE, connect)
            .await
            .map_err(|_| Failure::Timeout)??;
        ready.send(link).map_err(|_| Failure::Failed)?;
        std::future::pending().await
    };
    let result = tokio::select! {
        biased;
        _ = stop.cancelled() => Ok(()),
        _ = child.wait() => Err(Failure::Failed),
        _ = relay.join_next(), if !relay.is_empty() => Err(Failure::Failed),
        result = session => result,
    };
    relay_stop.cancel();
    drop(socket);
    if timeout(Duration::from_secs(3), child.wait()).await.is_err() {
        let _ = child.kill().await;
        relay.shutdown().await;
        return Err(Failure::Failed);
    }
    relay.shutdown().await;
    result
}

#[tokio::main(flavor = "current_thread")]
pub(crate) async fn supervise() -> Result<()> {
    let control = dup(io::stdout())?;
    ensure!(socket::getsockopt(&control, socket::sockopt::SockType)? == socket::SockType::Stream);
    let config = dup(io::stderr())?;
    // OwnedFd keeps this descriptor open and stable for the registration.
    let peer = unsafe { AsyncFd::register_with_interest(control, Interest::READABLE)? };
    let executable = PathBuf::from(env::var_os(EXECUTABLE).unwrap_or_default());
    ensure!(executable.is_absolute());
    let mut child = Command::new(executable)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "en_US.UTF-8")
        .env("FASTWAY_BRIDGE", env::current_exe()?)
        .env("FASTWAY_BRIDGE_FD", peer.as_raw_fd().to_string())
        .args([
            "--protocol=anyconnect",
            "--non-inter",
            "--no-external-auth",
            "--no-system-trust",
            "--disable-ipv6",
            "--reconnect-timeout=0",
            "--script-tun",
            "--script",
            r#"exec "$FASTWAY_BRIDGE" --openconnect-bridge"#,
        ])
        .arg(format!("--config=/dev/fd/{}", config.as_raw_fd()))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    drop(config);
    tokio::select! {
        result = child.wait() => { result?; }
        _ = peer.readable() => {
            if let Some(pid) = child.id() {
                // We own this unreaped child, so the PID cannot have been recycled.
                unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM); }
            }
            if timeout(Duration::from_secs(1), child.wait()).await.is_err() {
                child.kill().await?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
