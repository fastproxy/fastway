#[cfg(not(target_os = "android"))]
use std::time::Duration;
use std::{net::SocketAddr, path::PathBuf};
#[cfg(not(target_os = "android"))]
use tokio::{sync::Semaphore, time::timeout};

#[cfg(target_os = "macos")]
#[path = "process/darwin.rs"]
mod platform;
#[cfg(target_os = "linux")]
#[path = "process/linux.rs"]
mod platform;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) struct Source {
    pub local: SocketAddr,
    pub remote: SocketAddr,
}

impl Source {
    #[cfg(target_os = "android")]
    pub(crate) async fn executable(&self, _: bool) -> Option<PathBuf> {
        None
    }

    #[cfg(not(target_os = "android"))]
    pub(crate) async fn executable(&self, udp: bool) -> Option<PathBuf> {
        // No port cache: after close the kernel can immediately reuse a tuple.
        static SLOTS: Semaphore = Semaphore::const_new(4);
        let source = *self;
        timeout(Duration::from_millis(300), async move {
            let slot = SLOTS.acquire().await.ok()?;
            tokio::task::spawn_blocking(move || {
                let _slot = slot;
                platform::resolve(source, udp)
            })
            .await
            .ok()?
        })
        .await
        .ok()?
    }

    #[cfg(not(target_os = "android"))]
    fn matches(self, local: SocketAddr, remote: SocketAddr, udp: bool) -> bool {
        let src = self.local.ip().to_canonical();
        let local_ip = local.ip().to_canonical();
        let remote_ip = remote.ip().to_canonical();
        local.port() == self.local.port()
            && src.is_ipv4() == local_ip.is_ipv4()
            && (src == local_ip || (udp && local_ip.is_unspecified()))
            && ((remote.port() == self.remote.port()
                && remote_ip == self.remote.ip().to_canonical())
                || (udp && remote.port() == 0 && remote_ip.is_unspecified()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream, UdpSocket};

    #[tokio::test]
    async fn identifies_local_clients_on_both_families() {
        let path = std::env::current_exe().unwrap().canonicalize().unwrap();
        for bind in ["127.0.0.1:0", "[::1]:0"] {
            let listener = TcpListener::bind(bind).unwrap();
            let _client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (server, local) = listener.accept().unwrap();
            let mut source = Source {
                local,
                remote: server.local_addr().unwrap(),
            };
            assert_eq!(source.executable(false).await.as_ref(), Some(&path));
            source.remote.set_port(0);
            assert_eq!(source.executable(false).await, None);

            let target = UdpSocket::bind(bind).unwrap();
            let client = UdpSocket::bind(bind).unwrap();
            let remote = target.local_addr().unwrap();
            client.send_to(b"single", remote).unwrap();
            let (_, local) = target.recv_from(&mut [0; 16]).unwrap();
            let source = Source { local, remote };
            assert_eq!(source.executable(true).await.as_ref(), Some(&path));
            let wildcard = UdpSocket::bind(if remote.is_ipv4() {
                "0.0.0.0:0"
            } else {
                "[::]:0"
            })
            .unwrap();
            wildcard.send_to(b"wildcard", remote).unwrap();
            let (_, observed) = target.recv_from(&mut [0; 16]).unwrap();
            assert_eq!(
                Source {
                    local: observed,
                    remote
                }
                .executable(true)
                .await
                .as_ref(),
                Some(&path)
            );
            client.connect(remote).unwrap();
            client.send(b"connected").unwrap();
            assert_eq!(source.executable(true).await.as_ref(), Some(&path));
            let unrelated = UdpSocket::bind(bind).unwrap();
            assert_eq!(
                Source {
                    local,
                    remote: unrelated.local_addr().unwrap()
                }
                .executable(true)
                .await,
                None
            );
        }
    }
}
