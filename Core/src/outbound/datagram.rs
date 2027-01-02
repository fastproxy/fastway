use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use bytes::{BufMut, Bytes, BytesMut};
use std::{cell::Cell, io, net::SocketAddr, sync::Mutex};
use tokio::net::{TcpStream, UdpSocket};
use xray_proxy::{inbound::SocksAccount, outbound as socks, shadowsocks};
use xray_routing::{Network, Target, TargetAddr};
use xray_transport::{DnsResolver, protect_udp_socket};

use super::{Destination, dial_direct, no_transport_options, raw_tcp, transport};
use crate::{config::Node, egress::Egress};

mod hysteria2;
mod streams;
#[cfg(test)]
mod tests;
mod tuic;

#[async_trait]
pub(crate) trait Datagram: Send + Sync {
    async fn send(&self, payload: &[u8]) -> Result<()>;
    async fn recv(&self) -> Result<Bytes>;
}

#[derive(Debug, thiserror::Error)]
#[error("datagram exceeds path capacity")]
pub(crate) struct DatagramTooLarge;

#[derive(PartialEq, Eq)]
enum Encoding {
    Default,
    Native,
    Xudp,
}

fn encoding(node: &Node) -> Option<Encoding> {
    if node.udp == Some(false)
        || node.udp_over_tcp == Some(true)
        || node.packet_addr == Some(true)
        || node.extra.contains_key("udp-over-tcp-version")
        || node.max_udp_relay_packet_size == Some(0)
        || transport::validate_options(node).is_err()
    {
        return None;
    }
    match (node.packet_encoding.as_deref(), node.xudp) {
        (Some("xudp"), None | Some(true)) | (None, Some(true)) => Some(Encoding::Xudp),
        (Some("" | "none"), None | Some(false)) | (None, Some(false)) => Some(Encoding::Native),
        (None, None) => Some(Encoding::Default),
        _ => None,
    }
}

pub(crate) fn allows_wireguard(node: &Node) -> bool {
    node.uses_local_identity()
        && node.network.as_deref() == Some("h2")
        && matches!(encoding(node), Some(Encoding::Default | Encoding::Native))
}

pub(crate) fn supported(node: &Node) -> bool {
    let Some(encoding) = encoding(node) else {
        return false;
    };
    if encoding == Encoding::Xudp && !matches!(node.kind.as_str(), "vless" | "vmess") {
        return false;
    }
    match node.kind.as_str() {
        "fastway-mtls" => node.udp == Some(true),
        "socks5" => raw_tcp(node) && !node.tls && node.reality_opts.is_none(),
        "ss" => {
            raw_tcp(node)
                && !node.tls
                && node.reality_opts.is_none()
                && node.cipher.as_deref().is_some_and(|cipher| {
                    let cipher = cipher.to_ascii_lowercase();
                    shadowsocks::aead2017::Cipher::parse(&cipher).is_some()
                        || xray_proxy::shadowsocks2022::Cipher::parse(&cipher).is_ok()
                })
        }
        "hysteria2" => no_transport_options(node),
        "tuic" => {
            no_transport_options(node)
                && matches!(
                    node.udp_relay_mode.as_deref(),
                    None | Some("quic" | "native")
                )
        }
        "vless" => node.flow.as_deref().is_none_or(str::is_empty) || encoding != Encoding::Native,
        "trojan" | "vmess" => {
            (raw_tcp(node)
                || matches!(
                    node.network.as_deref(),
                    Some("ws" | "websocket" | "httpupgrade" | "http-upgrade")
                ))
                && node.reality_opts.is_none()
        }
        _ => false,
    }
}

pub(crate) async fn open(
    node: Option<&Node>,
    destination: &Destination,
    egress: &Egress,
) -> Result<Box<dyn Datagram>> {
    let Some(node) = node else {
        return Ok(Box::new(connected(destination, egress).await?));
    };
    ensure!(supported(node), "unsupported UDP route");
    let server = Destination::new(&node.server, node.port)?;
    let mut target = destination.xray_target();
    target.network = Network::Udp;
    match node.kind.as_str() {
        "socks5" => Socks::open(node, &server, target, egress).await,
        "ss" => {
            let method = shadowsocks::Method::new(
                node.cipher.as_deref().context("missing cipher")?,
                node.password.as_deref().context("missing password")?,
            )?;
            Ok(Box::new(Shadowsocks {
                session: Mutex::new(shadowsocks::UdpSession::new(&method)?),
                socket: connected(&server, egress).await?,
                target,
            }))
        }
        "hysteria2" => hysteria2::open(node, &server, target, egress).await,
        "tuic" => tuic::open(super::quic::roots(), node, destination, target, egress).await,
        "trojan" | "vmess" | "vless" => streams::open(node, &server, target, egress).await,
        _ => bail!("unsupported UDP protocol"),
    }
}

// The proxy resolves a domain. An IP answer on this destination-specific
// association is legitimate, but its port must still match.
fn accepts(target: &Target, source: &Target) -> bool {
    source.network == Network::Udp
        && target.port == source.port
        && match (&target.addr, &source.addr) {
            (TargetAddr::Ip(a), TargetAddr::Ip(b)) => a.to_canonical() == b.to_canonical(),
            (TargetAddr::Domain(a), TargetAddr::Domain(b)) => {
                a.eq_ignore_ascii_case(b.trim_end_matches('.'))
            }
            (TargetAddr::Domain(_), TargetAddr::Ip(ip)) => {
                !ip.is_unspecified() && !ip.is_multicast()
            }
            _ => false,
        }
}

async fn resolve(destination: &Destination, egress: &Egress) -> Result<SocketAddr> {
    Ok(match destination.ip {
        Some(ip) => SocketAddr::new(ip, destination.port),
        None => {
            egress
                .resolver
                .resolve(&destination.host, destination.port)
                .await?
        }
    })
}

async fn bind(peer: SocketAddr, egress: &Egress) -> Result<UdpSocket> {
    let socket = UdpSocket::bind(if peer.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    })
    .await?;
    #[cfg(target_os = "macos")]
    socket2::SockRef::from(&socket).set_send_buffer_size(65535)?;
    protect_udp_socket(&socket, egress.dialer.socket_protector())?;
    Ok(socket)
}

async fn connected(destination: &Destination, egress: &Egress) -> Result<UdpSocket> {
    let peer = resolve(destination, egress).await?;
    let socket = bind(peer, egress).await?;
    socket.connect(peer).await?;
    Ok(socket)
}

const UDP_BUFFER_SIZE: usize = 1 << 16;

thread_local! {
    static RECEIVE_BUFFER: Cell<BytesMut> = Cell::new(BytesMut::new());
}

pub(crate) struct ReceivedPacket(BytesMut);

impl std::ops::Deref for ReceivedPacket {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for ReceivedPacket {
    fn drop(&mut self) {
        self.0.clear();
        RECEIVE_BUFFER.set(std::mem::take(&mut self.0));
    }
}

pub(crate) async fn receive_packet(
    socket: &UdpSocket,
    capacity: usize,
) -> io::Result<(ReceivedPacket, SocketAddr)> {
    loop {
        socket.readable().await?;
        let mut packet = ReceivedPacket(RECEIVE_BUFFER.take());
        packet.0.reserve(UDP_BUFFER_SIZE);
        let mut buffer = (&mut packet.0).limit(capacity);
        match socket.try_recv_buf_from(&mut buffer) {
            Ok((_, peer)) => return Ok((packet, peer)),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
            Err(error) => return Err(error),
        }
    }
}

#[async_trait]
impl Datagram for UdpSocket {
    async fn send(&self, payload: &[u8]) -> Result<()> {
        ensure!(
            self.send(payload).await? == payload.len(),
            "short UDP write"
        );
        Ok(())
    }

    async fn recv(&self) -> Result<Bytes> {
        let (buf, _) = receive_packet(self, UDP_BUFFER_SIZE).await?;
        Ok(Bytes::copy_from_slice(&buf))
    }
}

struct Socks {
    control: TcpStream,
    socket: UdpSocket,
    relay: SocketAddr,
    target: Target,
}

impl Socks {
    async fn open(
        node: &Node,
        server: &Destination,
        target: Target,
        egress: &Egress,
    ) -> Result<Box<dyn Datagram>> {
        let account = match (&node.username, &node.password) {
            (None, None) => None,
            (Some(user), Some(pass)) if !user.is_empty() && !pass.is_empty() => Some(
                SocksAccount::new(user.as_bytes(), pass.as_bytes())
                    .context("invalid SOCKS credentials")?,
            ),
            _ => bail!("missing SOCKS credentials"),
        };
        let mut control = dial_direct(server, &egress.dialer, egress.resolver.as_ref()).await?;
        let peer = control.peer_addr()?;
        let socket = bind(peer, egress).await?;
        let relay = socks::socks5_udp_associate(
            &mut control,
            account.as_ref(),
            socket.local_addr()?,
            peer.ip(),
        )
        .await?;
        ensure!(
            relay.ip() == peer.ip().to_canonical(),
            "SOCKS relay changed server address"
        );
        socket.connect(relay).await?;
        Ok(Box::new(Self {
            control,
            socket,
            relay,
            target,
        }))
    }
}

#[async_trait]
impl Datagram for Socks {
    async fn send(&self, payload: &[u8]) -> Result<()> {
        match self.control.try_read(&mut [0]) {
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            _ => bail!("SOCKS UDP association closed"),
        }
        Datagram::send(
            &self.socket,
            &socks::encode_socks5_udp_request(&self.target, payload)?,
        )
        .await
    }

    async fn recv(&self) -> Result<Bytes> {
        let mut control = [0u8];
        loop {
            let (buf, peer) = tokio::select! {
                biased;
                _ = self.control.peek(&mut control) => bail!("SOCKS UDP association closed"),
                packet = receive_packet(&self.socket, socks::MAX_SOCKS_UDP_DATAGRAM_LENGTH + 1) => packet?,
            };
            if buf.len() <= socks::MAX_SOCKS_UDP_DATAGRAM_LENGTH
                && buf.starts_with(&[0, 0])
                && let Ok(packet) = socks::decode_socks5_udp_reply(self.relay, peer, &buf)
                && accepts(&self.target, &packet.target)
            {
                return Ok(packet.payload);
            }
        }
    }
}

struct Shadowsocks {
    socket: UdpSocket,
    session: Mutex<shadowsocks::UdpSession>,
    target: Target,
}

#[async_trait]
impl Datagram for Shadowsocks {
    async fn send(&self, payload: &[u8]) -> Result<()> {
        let packet = self.session.lock().unwrap().encode(&self.target, payload)?;
        Datagram::send(&self.socket, &packet).await
    }

    async fn recv(&self) -> Result<Bytes> {
        loop {
            let (buf, _) =
                receive_packet(&self.socket, shadowsocks::MAX_UDP_WIRE_LENGTH + 1).await?;
            if let Ok((source, payload)) = self.session.lock().unwrap().decode(&buf)
                && accepts(&self.target, &source)
            {
                return Ok(payload.into());
            }
        }
    }
}
