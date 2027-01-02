use super::Engine;
use crate::{outbound::Destination, process::Source, proxy};
use anyhow::Result;
use std::net::SocketAddr;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::UnixStream,
};

fn destination(remote: SocketAddr, domain: Option<String>) -> Result<Destination> {
    match domain {
        Some(host) => Destination::new(&host, remote.port()),
        None => Destination::from_ip(remote.ip(), remote.port()),
    }
}

impl Engine {
    pub fn traffic(&self) -> (u64, u64) {
        let (up, down, _) = self.state.stats.totals();
        (up, down)
    }

    pub async fn tcp(
        &self,
        local: SocketAddr,
        remote: SocketAddr,
        domain: Option<String>,
        stream: impl AsyncRead + AsyncWrite + Unpin,
    ) -> Result<()> {
        self.tcp_with_result(local, remote, domain, stream, |_| {})
            .await
    }

    /// Signal whether the upstream accepted this flow before relaying data.
    pub async fn tcp_with_result(
        &self,
        local: SocketAddr,
        remote: SocketAddr,
        domain: Option<String>,
        stream: impl AsyncRead + AsyncWrite + Unpin,
        on_dial: impl FnOnce(bool),
    ) -> Result<()> {
        proxy::tun_tcp(
            stream,
            &self.state,
            Source { local, remote },
            destination(remote, domain)?,
            32 * 1024,
            on_dial,
        )
        .await
    }

    pub async fn udp(
        &self,
        local: SocketAddr,
        remote: SocketAddr,
        domain: Option<String>,
        stream: UnixStream,
    ) -> Result<()> {
        anyhow::ensure!(
            matches!(self.session, super::Session::Subscriptions { .. }),
            "private UDP unavailable"
        );
        proxy::tun_udp(
            stream,
            &self.state,
            Source { local, remote },
            destination(remote, domain)?,
        )
        .await
    }
}
