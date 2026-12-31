#[path = "../../Shared/tun_flow.rs"]
mod wire;

use crate::{process::Source, state::State};
use std::{
    fs, io,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::PathBuf,
    sync::Arc,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::Semaphore,
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use wire::{HANDSHAKE, Header, MAGIC};

pub(crate) struct Listener {
    path: PathBuf,
    task: JoinHandle<()>,
    inode: u64,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
        if fs::symlink_metadata(&self.path).is_ok_and(|m| m.ino() == self.inode) {
            let _ = fs::remove_file(&self.path);
            let _ = fs::remove_dir(self.path.parent().unwrap());
        }
    }
}

fn bind(path: &std::path::Path) -> io::Result<UnixListener> {
    let dir = path.parent().unwrap();
    fs::DirBuilder::new().mode(0o700).create(dir)?;
    let listener = match UnixListener::bind(path) {
        Ok(listener) => listener,
        Err(e) => {
            let _ = fs::remove_dir(dir);
            return Err(e);
        }
    };
    if let Err(e) = fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
        let _ = fs::remove_file(path);
        let _ = fs::remove_dir(dir);
        return Err(e);
    }
    Ok(listener)
}

pub(crate) fn listen(
    port: u16,
    state: Arc<State>,
    permits: Arc<Semaphore>,
    buffer: usize,
) -> io::Result<Listener> {
    let path = wire::socket_path(std::process::id() as i32, port);
    let listener = bind(&path)?;
    let inode = fs::symlink_metadata(&path)?.ino();
    let uid = unsafe { libc::geteuid() };
    let task = tokio::spawn(async move {
        while let Ok((mut registration, _)) = listener.accept().await {
            let Some(pid) = peer(&registration, 0) else {
                continue;
            };
            if !matches!(
                timeout(HANDSHAKE, register(&mut registration)).await,
                Ok(Ok(()))
            ) {
                continue;
            }
            let mut flows = JoinSet::new();
            let mut byte = [0];
            loop {
                let accepted = tokio::select! {
                    biased;
                    _ = registration.read(&mut byte) => break,
                    _ = flows.join_next(), if !flows.is_empty() => continue,
                    result = listener.accept() => result,
                };
                let Ok((stream, _)) = accepted else {
                    return;
                };
                if peer(&stream, uid) != Some(pid) {
                    continue;
                }
                let Ok(permit) = permits.clone().try_acquire_owned() else {
                    continue;
                };
                let state = state.clone();
                flows.spawn(async move {
                    let _permit = permit;
                    let _ = forward(stream, state, buffer).await;
                });
            }
        }
    });
    Ok(Listener { path, task, inode })
}

async fn forward(mut stream: UnixStream, state: Arc<State>, buffer: usize) -> anyhow::Result<()> {
    let header = timeout(HANDSHAKE, Header::read(&mut stream)).await??;
    let source = Source {
        local: header.local,
        remote: header.remote,
    };
    let host = header
        .domain
        .unwrap_or_else(|| header.remote.ip().to_string());
    crate::proxy::tun_flow(stream, state, source, host, header.udp, buffer).await
}

fn peer(stream: &UnixStream, uid: u32) -> Option<i32> {
    let cred = stream.peer_cred().ok()?;
    cred.pid().filter(|&pid| pid > 1 && cred.uid() == uid)
}

async fn register(registration: &mut UnixStream) -> io::Result<()> {
    wire::check_version(registration).await?;
    registration.write_all(MAGIC).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CompiledProfile, Mode};
    use serde_json::json;
    use tokio::net::{TcpListener, TcpStream, UdpSocket};

    mod company;

    async fn routed_flow(
        header: Header,
    ) -> (UnixStream, Arc<State>, JoinHandle<anyhow::Result<()>>) {
        let path = std::env::current_exe().unwrap().canonicalize().unwrap();
        let network = if header.udp { "udp" } else { "tcp" };
        let rule = format!(
            "AND,((NETWORK,{network}),(PROCESS-PATH,{})),DIRECT",
            path.display()
        );
        let profile = json!({
            "proxies":[{"name":"mock", "type":"http","server":"127.0.0.1","port":1}],
            "rules":[rule, "MATCH,REJECT"]
        });
        let profile = CompiledProfile::parse(&serde_json::to_vec(&profile).unwrap()).unwrap();
        let state = Arc::new(
            State::new(profile, ".".into(), ".".into(), 0, true)
                .await
                .unwrap(),
        );
        let (worker, task) = start_flow(header, &state).await;
        (worker, state, task)
    }

    async fn start_flow(
        header: Header,
        state: &Arc<State>,
    ) -> (UnixStream, JoinHandle<anyhow::Result<()>>) {
        let (mut worker, core) = UnixStream::pair().unwrap();
        let task = tokio::spawn(forward(core, state.clone(), 4096));
        let json = serde_json::to_vec(&header).unwrap();
        worker.write_all(MAGIC).await.unwrap();
        worker.write_u16(json.len() as u16).await.unwrap();
        worker.write_all(&json).await.unwrap();
        (worker, task)
    }

    #[tokio::test]
    async fn tcp_preserves_process_tuple_and_half_close() {
        timeout(HANDSHAKE, async {
            let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let remote = target.local_addr().unwrap();
            let _client = TcpStream::connect(remote).await.unwrap();
            let (_intercepted, local) = target.accept().await.unwrap();
            let (mut worker, state, task) = routed_flow(Header {
                local,
                remote,
                udp: false,
                domain: None,
            })
            .await;
            worker.write_all(b"request").await.unwrap();
            worker.shutdown().await.unwrap();
            let (mut origin, _) = target.accept().await.unwrap();
            let mut bytes = Vec::new();
            origin.read_to_end(&mut bytes).await.unwrap();
            assert_eq!(bytes, b"request");
            assert_eq!(
                state.stats.connections()["connections"][0]["metadata"]["network"],
                "tcp"
            );
            origin.write_all(b"reply").await.unwrap();
            origin.shutdown().await.unwrap();
            bytes.clear();
            worker.read_to_end(&mut bytes).await.unwrap();
            assert_eq!(bytes, b"reply");
            task.await.unwrap().unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn udp_preserves_process_tuple_and_closes_on_policy_change() {
        timeout(HANDSHAKE, async {
            let target = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let (mut worker, state, task) = routed_flow(Header {
                local: client.local_addr().unwrap(),
                remote: target.local_addr().unwrap(),
                udp: true,
                domain: None,
            })
            .await;
            for payload in [b"one".as_slice(), b"", b"another"] {
                worker.write_u16(payload.len() as u16).await.unwrap();
                worker.write_all(payload).await.unwrap();
                let mut bytes = [0; 128];
                let (count, peer) = target.recv_from(&mut bytes).await.unwrap();
                assert_eq!(&bytes[..count], payload);
                target.send_to(payload, peer).await.unwrap();
                assert_eq!(worker.read_u16().await.unwrap() as usize, payload.len());
                worker.read_exact(&mut bytes[..count]).await.unwrap();
                assert_eq!(&bytes[..count], payload);
            }
            let snapshot = state.stats.connections();
            let flow = &snapshot["connections"][0];
            assert_eq!(flow["metadata"]["network"], "udp");
            assert_eq!(flow["chains"], json!(["DIRECT"]));
            state.set_mode(Mode::Global);
            task.await.unwrap().unwrap();
            assert_eq!(worker.read(&mut [0]).await.unwrap(), 0);
            assert_eq!(state.stats.connections()["connections"], json!([]));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn private_listener_checks_credentials_and_preserves_an_existing_path() {
        let path = wire::socket_path(std::process::id() as i32, 0);
        let socket = bind(&path).unwrap();
        let guard = Listener {
            inode: fs::symlink_metadata(&path).unwrap().ino(),
            path: path.clone(),
            task: tokio::spawn(async {}),
        };
        assert!(bind(&path).is_err());
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let mut client = UnixStream::connect(&path).await.unwrap();
        let (mut server, _) = socket.accept().await.unwrap();
        let uid = unsafe { libc::geteuid() };
        assert_eq!(peer(&server, uid), Some(std::process::id() as i32));
        assert_eq!(peer(&server, uid.wrapping_add(1)), None);
        client.write_all(b"FWT0").await.unwrap();
        assert!(register(&mut server).await.is_err());
        client.write_all(MAGIC).await.unwrap();
        register(&mut server).await.unwrap();
        wire::check_version(&mut client).await.unwrap();
        drop(guard);
        assert!(!path.parent().unwrap().exists());
    }

    #[tokio::test]
    async fn listener_does_not_unlink_replacement() {
        let path = wire::socket_path(std::process::id() as i32, 1);
        let _socket = bind(&path).unwrap();
        let guard = Listener {
            inode: fs::symlink_metadata(&path).unwrap().ino(),
            path: path.clone(),
            task: tokio::spawn(async {}),
        };
        let old = path.with_extension("old");
        fs::rename(&path, &old).unwrap();
        fs::write(&path, b"replacement").unwrap();
        drop(guard);
        assert_eq!(fs::read(&path).unwrap(), b"replacement");
        fs::remove_file(&path).unwrap();
        fs::remove_file(old).unwrap();
        fs::remove_dir(path.parent().unwrap()).unwrap();
    }
}
