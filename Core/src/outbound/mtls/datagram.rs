use std::{
    net::SocketAddrV4,
    sync::{LazyLock, OnceLock},
};

use anyhow::{Result, bail, ensure};
use async_trait::async_trait;
use bytes::Bytes;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf, split},
    sync::Mutex,
};

use super::{
    BoxStream, Destination, PrivatePeers, Transport,
    dedicated::{Client, Path},
};
use crate::{
    egress::Egress,
    outbound::{Connector, datagram::Datagram},
    private_udp as wire,
};

static SERVICE: LazyLock<Destination> = LazyLock::new(|| {
    let addr = wire::SERVICE.parse::<SocketAddrV4>().unwrap();
    Destination::from_ip((*addr.ip()).into(), addr.port()).unwrap()
});

// UDP bursts must not use the TCP carrier's stream slots or congestion window.
// Keep the identity, handshake pacing and egress checks on the same client.
#[derive(Default)]
pub(super) struct Sessions<T> {
    tcp: T,
    udp: OnceLock<Box<T>>,
}

impl<T: Default> Sessions<T> {
    pub(super) fn for_target(&self, target: &Destination) -> &T {
        if target == &*SERVICE {
            self.udp.get_or_init(Box::default)
        } else {
            &self.tcp
        }
    }
}

struct Association {
    reader: Mutex<ReadHalf<BoxStream>>,
    writer: Mutex<(WriteHalf<BoxStream>, Vec<u8>)>,
}

impl PrivatePeers {
    pub(crate) async fn open_datagram(
        &self,
        connector: &Connector,
        pinned: Option<Transport>,
        target: &Destination,
        egress: &Egress,
    ) -> Result<(Box<dyn Datagram>, Option<(Transport, bool)>)> {
        let peer = match (connector, pinned) {
            (Connector::FastwayMtls(_), Some(kind)) => Some(self.peer(kind)?),
            (Connector::Auxiliary(peer), None) => Some(peer.as_ref()),
            (_, Some(_)) => bail!("unexpected private UDP transport override"),
            _ => None,
        };
        let permitted = match target.ip {
            Some(ip) => {
                wire::public_ip(ip)
                    && (ip.is_ipv4() || peer.is_none_or(|p| p.kind != Transport::Socks4))
            }
            None => {
                peer.is_none_or(|p| p.kind != Transport::Socks4) && wire::valid_domain(&target.host)
            }
        };
        ensure!(
            permitted && matches!(target.port, 80 | 443 | 1024..),
            "invalid private UDP destination"
        );
        let mut waited = false;
        let (mut stream, actual, reused) = match (connector, peer) {
            (_, Some(peer)) => {
                let (stream, reused) = peer
                    .open_stream(
                        &SERVICE,
                        &egress.dialer,
                        egress.resolver.as_ref(),
                        &mut waited,
                    )
                    .await?;
                (stream, peer.kind, reused)
            }
            (Connector::FastwayMtls(client), None) => {
                let stream = client
                    .open_stream(
                        &SERVICE,
                        &egress.dialer,
                        egress.resolver.as_ref(),
                        None,
                        &mut waited,
                    )
                    .await?;
                let reused = stream.h2_reused();
                let actual = if stream.private_multiplexed() {
                    Transport::H2
                } else {
                    Transport::H1
                };
                (stream, actual, reused)
            }
            (Connector::Dedicated(Client(Path::WireGuard(client))), None) => {
                return Ok((client.datagram(target, &egress.dialer).await?, None));
            }
            (Connector::Dedicated(Client(Path::Http3(client))), None) => {
                return Ok((client.connect_udp(target, &egress.dialer).await?, None));
            }
            (Connector::Dedicated(Client(Path::Hysteria2(client))), None) => {
                let (stream, reused) = client.open(&SERVICE, &egress.dialer, &mut waited).await?;
                (stream, Transport::Hy2, reused)
            }
            _ => bail!("unavailable private UDP transport"),
        };
        wire::check_version(&mut stream).await?;
        let address = super::authority(target);
        ensure!(
            address.len() <= wire::MAX_AUTHORITY,
            "private UDP destination too long"
        );
        let mut frame = Vec::with_capacity(wire::MAGIC.len() + 2 + address.len());
        frame.extend_from_slice(wire::MAGIC);
        frame.extend_from_slice(&(address.len() as u16).to_be_bytes());
        frame.extend_from_slice(address.as_bytes());
        stream.write_all(&frame).await?;
        stream.flush().await?;
        ensure!(
            stream.read_u8().await? == 0,
            "private UDP destination denied"
        );
        let (reader, writer) = split(stream);
        Ok((
            Box::new(Association {
                reader: Mutex::new(reader),
                writer: Mutex::new((writer, frame)),
            }),
            Some((actual, reused)),
        ))
    }
}

#[async_trait]
impl Datagram for Association {
    async fn send(&self, payload: &[u8]) -> Result<()> {
        ensure!(
            payload.len() <= wire::MAX_PACKET,
            "private UDP packet too large"
        );
        let mut state = self.writer.lock().await;
        let (writer, frame) = &mut *state;
        frame.truncate(2);
        frame.extend_from_slice(payload);
        wire::write_packet(writer, frame).await?;
        Ok(())
    }

    async fn recv(&self) -> Result<Bytes> {
        let mut packet = Vec::new();
        wire::read_packet(&mut *self.reader.lock().await, &mut packet).await?;
        Ok(packet.into())
    }
}
