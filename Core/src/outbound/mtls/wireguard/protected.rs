use std::{
    io,
    net::{Ipv4Addr, UdpSocket as StdUdpSocket},
    os::fd::BorrowedFd,
    sync::Arc,
    time::Duration,
};

use anyhow::{Result, ensure};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UdpSocket,
    time::{Instant, timeout},
};
use tokio_util::task::AbortOnDropHandle;
use xray_transport::{SocketHandle, SocketProtector, TransportDialer, protect_udp_socket};
use xray_wireguard::{Client as Tunnel, Config};

use super::super::Client as Control;
use super::dns::Upstream;
use crate::{config::Node, egress::NoFallback};

#[path = "../../../../../Shared/privacy_wg.rs"]
mod wire;

pub(super) struct Setup {
    control: Control,
    pub(super) dns: Upstream,
}

impl Setup {
    pub(super) fn new(node: &Node, dns: Upstream) -> Result<Self> {
        let mut control = Control::build(node, node.port, false, None)?;
        Arc::make_mut(&mut control.tls).alpn_protocols.clear();
        Ok(Self { control, dns })
    }

    pub(super) async fn start(
        &self,
        mut config: Config,
        dialer: &Arc<TransportDialer>,
    ) -> Result<(Tunnel, AbortOnDropHandle<()>)> {
        let mut tls = self
            .control
            .authenticate(
                dialer,
                &NoFallback,
                None,
                Instant::now() + Duration::from_secs(5),
                &mut false,
            )
            .await?;
        ensure!(tls.get_ref().1.alpn_protocol().is_none(), "unexpected ALPN");
        tls.write_all(wire::OPEN).await?;
        tls.flush().await?;
        let mut reply = [0; wire::READY.len()];
        tls.read_exact(&mut reply).await?;
        ensure!(reply == wire::READY, "device not admitted");
        let keys = wire::Keys::derive(tls.get_ref().1)?;
        let outer = UdpSocket::bind(if config.peers[0].endpoint.is_ipv6() {
            "[::]:0"
        } else {
            "0.0.0.0:0"
        })
        .await?;
        protect_udp_socket(&outer, dialer.socket_protector())?;
        outer.connect(config.peers[0].endpoint).await?;
        let challenge = register(&outer, &keys.registration).await?;
        tls.write_all(&challenge).await?;
        tls.flush().await?;
        ensure!(
            tls.read_u8().await? == wire::ACCEPTED,
            "registration denied"
        );

        let local = StdUdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        local.set_nonblocking(true)?;
        config.peers[0].endpoint = local.local_addr()?;
        let pairing = Arc::new(Loopback(local.try_clone()?));
        // The empty mask list selects Xray's connected, non-roaming socket.
        let tunnel = Tunnel::start_with_masks(config, Some(Arc::default()), Some(pairing)).await?;
        let local = UdpSocket::from_std(local)?;
        ensure!(
            local.peer_addr()?.ip().is_loopback(),
            "invalid local carrier"
        );
        let device = tunnel.clone();
        let relay = tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = tls.read_u8() => (),
                _ = transfer(&local, &outer, &keys) => (),
            }
            device.close();
        });
        Ok((tunnel, AbortOnDropHandle::new(relay)))
    }
}

struct Loopback(StdUdpSocket);

impl SocketProtector for Loopback {
    fn protect(&self, socket: SocketHandle) -> io::Result<()> {
        // Xray holds the bound socket open for the duration of this callback.
        let fd = unsafe { BorrowedFd::borrow_raw(socket.raw() as _) };
        let bound: StdUdpSocket = fd.try_clone_to_owned()?.into();
        self.0
            .connect((Ipv4Addr::LOCALHOST, bound.local_addr()?.port()))
    }
}

async fn register(socket: &UdpSocket, proof: &[u8]) -> io::Result<[u8; wire::TOKEN_LEN]> {
    let mut response = [0; wire::TOKEN_LEN + 1];
    for _ in 0..5 {
        socket.send(proof).await?;
        if let Ok(size) = timeout(Duration::from_millis(350), socket.recv(&mut response)).await
            && size? == wire::TOKEN_LEN
        {
            return Ok(response[..wire::TOKEN_LEN].try_into().unwrap());
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}

async fn transfer(local: &UdpSocket, outer: &UdpSocket, keys: &wire::Keys) -> io::Result<()> {
    let mut outgoing = [0; wire::MAX_PACKET + 1];
    let mut incoming = [0; wire::MAX_PACKET + 1];
    loop {
        tokio::select! {
            result = local.recv(&mut outgoing) => {
                let packet = &mut outgoing[..result?];
                if keys.upload.protect(packet) {
                    outer.send(packet).await?;
                }
            }
            result = outer.recv(&mut incoming) => {
                let packet = &mut incoming[..result?];
                if keys.download.restore(packet) {
                    local.send(packet).await?;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
