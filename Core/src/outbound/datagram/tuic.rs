use bytes::{Buf, BufMut};
use futures_util::future::BoxFuture;
use quinn::Connection;
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::atomic::{AtomicU16, Ordering},
    time::Duration,
};
use tokio::{sync::Mutex as AsyncMutex, time::Instant};

use super::*;
use crate::outbound::{
    quic,
    tuic::{Client, connect_header, heartbeats},
};

const MAX_PACKET: usize = u16::MAX as usize;
const MAX_PENDING: usize = 8;

pub(super) async fn open(
    roots: std::sync::Arc<quinn::rustls::RootCertStore>,
    node: &Node,
    destination: &Destination,
    target: Target,
    egress: &Egress,
) -> Result<Box<dyn Datagram>> {
    let mut transport = quic::transport();
    if node.token.is_none() && node.udp_relay_mode.as_deref() != Some("quic") {
        // Quinn drops the oldest fragment when its queue fills. Allow one
        // complete v5 packet plus the headers on up to 255 fragments.
        transport.datagram_receive_buffer_size(Some(MAX_PACKET + 255 * 11 + 260));
    }
    let client = Client::with_transport(node, roots, transport)?;
    Tuic::connect(client, node, destination, target, egress).await
}

struct Tuic {
    connection: Connection,
    version: u8,
    stream_mode: bool,
    limit: usize,
    association: u32,
    packet_id: AtomicU16,
    address: Vec<u8>,
    target: Target,
    heartbeat: AsyncMutex<BoxFuture<'static, ()>>,
    pending: Mutex<HashMap<u16, Assembly>>,
}

struct Assembly {
    created: Instant,
    parts: Vec<Option<Bytes>>,
    bytes: usize,
    count: usize,
}

impl Tuic {
    async fn connect(
        client: Client,
        node: &Node,
        destination: &Destination,
        target: Target,
        egress: &Egress,
    ) -> Result<Box<dyn Datagram>> {
        let (connection, version) = client
            .authenticate(&egress.dialer, egress.resolver.as_ref())
            .await?;
        let stream_mode = node.udp_relay_mode.as_deref() == Some("quic");
        if stream_mode {
            connection.set_max_concurrent_uni_streams(8u32.into());
        } else {
            ensure!(
                connection.max_datagram_size().is_some(),
                "TUIC datagrams disabled"
            );
        }
        Ok(Box::new(Self {
            heartbeat: AsyncMutex::new(Box::pin(heartbeats(connection.clone(), version))),
            connection,
            version,
            stream_mode,
            limit: node
                .max_udp_relay_packet_size
                .map_or(MAX_PACKET, usize::from),
            association: if version == 4 {
                rand::random()
            } else {
                u32::from(rand::random::<u16>())
            },
            packet_id: AtomicU16::new(0),
            address: connect_header(version, destination).split_off(2),
            target,
            pending: Default::default(),
        }))
    }

    async fn write(&self, frame: Bytes) -> Result<()> {
        if self.stream_mode {
            let mut stream = self.connection.open_uni().await?;
            stream.write_all(&frame).await?;
            stream.finish()?;
        } else {
            self.connection.send_datagram_wait(frame).await?;
        }
        Ok(())
    }

    async fn read(&self) -> Result<Bytes> {
        if self.stream_mode {
            let mut stream = self.connection.accept_uni().await?;
            Ok(stream.read_to_end(MAX_PACKET + 270).await?.into())
        } else {
            Ok(self.connection.read_datagram().await?)
        }
    }

    fn decode(&self, mut packet: Bytes) -> Option<Bytes> {
        if packet.try_get_u8().ok()? != self.version || packet.try_get_u8().ok()? != 2 {
            return None;
        }
        let (id, total, index) = if self.version == 4 {
            if packet.try_get_u32().ok()? != self.association {
                return None;
            }
            (0, 1, 0)
        } else {
            if u32::from(packet.try_get_u16().ok()?) != self.association {
                return None;
            }
            (
                packet.try_get_u16().ok()?,
                usize::from(packet.try_get_u8().ok()?),
                usize::from(packet.try_get_u8().ok()?),
            )
        };
        let len = usize::from(packet.try_get_u16().ok()?);
        if index >= total {
            return None;
        }
        if index == 0 {
            if !accepts(&self.target, &read_address(&mut packet)?) {
                return None;
            }
        } else if packet.try_get_u8().ok()? != 0xff {
            return None;
        }
        if packet.len() != len {
            return None;
        }
        if total == 1 {
            return Some(packet);
        }

        let mut pending = self.pending.lock().unwrap();
        pending.retain(|_, item| item.created.elapsed() < Duration::from_secs(5));
        if pending.len() >= MAX_PENDING && !pending.contains_key(&id) {
            return None;
        }
        let item = pending.entry(id).or_insert_with(|| Assembly {
            created: Instant::now(),
            parts: vec![None; total],
            count: 0,
            bytes: 0,
        });
        if item.parts.len() != total || item.parts[index].is_some() || item.bytes + len > MAX_PACKET
        {
            pending.remove(&id);
            return None;
        }
        item.parts[index] = Some(packet);
        item.bytes += len;
        item.count += 1;
        if item.count < total {
            return None;
        }
        let mut result = BytesMut::with_capacity(item.bytes);
        for part in pending.remove(&id)?.parts.into_iter().flatten() {
            result.extend_from_slice(&part);
        }
        Some(result.freeze())
    }
}

fn read_address(packet: &mut Bytes) -> Option<Target> {
    let addr = match packet.try_get_u8().ok()? {
        0 => {
            let len = usize::from(packet.try_get_u8().ok()?);
            let domain = std::str::from_utf8(packet.get(..len)?).ok()?.to_owned();
            packet.advance(len);
            TargetAddr::Domain(domain)
        }
        1 => TargetAddr::Ip(IpAddr::V4(Ipv4Addr::from(packet.try_get_u32().ok()?))),
        2 => TargetAddr::Ip(IpAddr::V6(Ipv6Addr::from(packet.try_get_u128().ok()?))),
        _ => return None,
    };
    Some(Target::new(addr, packet.try_get_u16().ok()?, Network::Udp))
}

#[async_trait]
impl Datagram for Tuic {
    async fn send(&self, payload: &[u8]) -> Result<()> {
        ensure!(payload.len() <= MAX_PACKET, "TUIC packet too large");
        let header = if self.version == 4 { 8 } else { 10 };
        let chunk = if self.stream_mode {
            self.limit
        } else {
            self.connection
                .max_datagram_size()
                .context("TUIC datagrams disabled")?
                .saturating_sub(header + self.address.len())
                .min(self.limit)
        };
        ensure!(chunk > 0, "TUIC path MTU too small");
        let count = u8::try_from(payload.len().div_ceil(chunk).max(1))?;
        ensure!(self.version == 5 || count == 1, "TUIC v4 does not fragment");
        let packet_id = self.packet_id.fetch_add(1, Ordering::Relaxed);
        for index in 0..count {
            let start = usize::from(index) * chunk;
            let data = &payload[start..(start + chunk).min(payload.len())];
            let mut frame = BytesMut::with_capacity(header + self.address.len() + data.len());
            frame.put_u8(self.version);
            frame.put_u8(2);
            if self.version == 4 {
                frame.put_u32(self.association);
            } else {
                frame.put_u16(self.association as u16);
                frame.put_u16(packet_id);
                frame.put_u8(count);
                frame.put_u8(index);
            }
            frame.put_u16(data.len() as u16);
            if index == 0 {
                frame.extend_from_slice(&self.address);
            } else {
                frame.put_u8(0xff);
            }
            frame.extend_from_slice(data);
            self.write(frame.freeze()).await?;
        }
        Ok(())
    }

    async fn recv(&self) -> Result<Bytes> {
        let mut heartbeat = self.heartbeat.lock().await;
        loop {
            tokio::select! {
                _ = &mut *heartbeat => bail!("TUIC heartbeat stopped"),
                packet = self.read() => if let Some(data) = self.decode(packet?) {
                    return Ok(data);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{egress::configure, outbound::quic::test_server};
    use tokio::time::timeout;

    #[tokio::test]
    async fn authenticated_relays_validate_association_and_reassemble_reordered_fragments()
    -> Result<()> {
        for version in [4, 5] {
            for mode in ["quic", "native"] {
                let (endpoint, roots) = test_server(&[b"h3"])?;
                let id = uuid::Uuid::new_v4();
                let node = Node {
                    name: "local".into(),
                    kind: "tuic".into(),
                    server: "127.0.0.1".into(),
                    port: endpoint.local_addr()?.port(),
                    servername: Some("certificate.test".into()),
                    token: (version == 4).then(|| "local".into()),
                    password: (version == 5).then(|| "local".into()),
                    uuid: (version == 5).then(|| id.to_string()),
                    udp_relay_mode: Some(mode.into()),
                    max_udp_relay_packet_size: (version == 5).then_some(2),
                    ..Default::default()
                };
                let peer = async {
                    let conn = endpoint.accept().await.unwrap().await?;
                    let auth = conn.accept_uni().await?.read_to_end(50).await?;
                    assert_eq!(auth[..2], [version, 0]);
                    if version == 4 {
                        assert_eq!(&auth[2..], blake3::hash(b"local").as_bytes());
                    } else {
                        let mut token = [0; 32];
                        conn.export_keying_material(&mut token, id.as_bytes(), b"local")
                            .unwrap();
                        assert_eq!(&auth[2..18], id.as_bytes());
                        assert_eq!(auth[18..], token);
                    }
                    let read = async || -> Result<Vec<u8>> {
                        if mode == "native" {
                            Ok(conn.read_datagram().await?.to_vec())
                        } else {
                            Ok(conn.accept_uni().await?.read_to_end(128).await?)
                        }
                    };
                    let write = async |data: Vec<u8>| -> Result<()> {
                        if mode == "native" {
                            conn.send_datagram(data.into())?;
                        } else {
                            let mut stream = conn.open_uni().await?;
                            stream.write_all(&data).await?;
                            stream.finish()?;
                        }
                        Ok(())
                    };
                    let mut first = read().await?;
                    assert_eq!(first[..2], [version, 2]);
                    if version == 4 {
                        assert_eq!(&first[6..], b"\0\x04\0\x0cservice.test\0\x35ping");
                    } else {
                        let mut second = read().await?;
                        if first[7] == 1 {
                            std::mem::swap(&mut first, &mut second);
                        }
                        assert_eq!(&first[6..], b"\x02\0\0\x02\0\x0cservice.test\0\x35pi");
                        assert_eq!(first[..6], second[..6]);
                        assert_eq!(&second[6..], b"\x02\x01\0\x02\xffng");
                        write(second).await?;
                    }
                    let mut invalid = first.clone();
                    invalid[2] ^= 1;
                    write(invalid).await?;
                    let pos = first.len() - if version == 4 { 3 } else { 1 };
                    first[pos] = b'o';
                    write(first).await?;
                    conn.closed().await;
                    Ok::<_, anyhow::Error>(())
                };
                let client = async {
                    let destination = Destination::new("service.test", 53)?;
                    let mut target = destination.xray_target();
                    target.network = Network::Udp;
                    let flow = open(roots, &node, &destination, target, &configure(None)?).await?;
                    flow.send(b"ping").await?;
                    assert_eq!(flow.recv().await?, b"pong"[..]);
                    Ok(())
                };
                timeout(Duration::from_secs(5), async {
                    tokio::try_join!(peer, client)
                })
                .await??;
            }
        }
        Ok(())
    }
}
