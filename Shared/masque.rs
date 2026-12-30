use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{Arc, Mutex},
};

use anyhow::{Result, bail};
use bytes::{Buf, BufMut, Bytes, BytesMut};
use tokio::sync::mpsc;

pub(super) const PREFIX: &str = "/.well-known/masque/udp/";
pub(super) const RECEIVE_BUFFER: usize = 64 * 1024;
pub(super) const CAPSULE: &str = "capsule-protocol";

pub(super) fn accepts_capsules(headers: &http::HeaderMap) -> bool {
    let mut values = headers.get_all(CAPSULE).iter();
    values.next().is_some_and(|value| value == "?1") && values.next().is_none()
}

// RFC 9297 quarter stream ID followed by the RFC 9298 UDP payload context.
pub(super) fn packet(id: u64, payload: &[u8]) -> Bytes {
    let mut buf = BytesMut::with_capacity(9 + payload.len());
    match id {
        0..64 => buf.put_u8(id as u8),
        64..16384 => buf.put_u16(0x4000 | id as u16),
        16384..1073741824 => buf.put_u32(0x8000_0000 | id as u32),
        _ => buf.put_u64(0xc000_0000_0000_0000 | id),
    }
    buf.put_u8(0);
    buf.extend_from_slice(payload);
    buf.freeze()
}

fn varint(buf: &mut Bytes) -> Option<u64> {
    let first = *buf.first()?;
    let n = 1 << (first >> 6);
    let tail = buf.get(1..n)?;
    let id = tail
        .iter()
        .fold(u64::from(first & 63), |id, &b| (id << 8) | u64::from(b));
    buf.advance(n);
    Some(id)
}

#[derive(Clone, Default)]
pub(super) struct Routes(Arc<Mutex<HashMap<u64, mpsc::Sender<Bytes>>>>);

pub(super) struct Route {
    routes: Routes,
    id: u64,
    pub(super) incoming: mpsc::Receiver<Bytes>,
}

impl Route {
    pub(super) async fn recv_udp(&mut self) -> Option<Bytes> {
        while let Some(mut data) = self.incoming.recv().await {
            if varint(&mut data) == Some(0) {
                return Some(data);
            }
        }
        None
    }
}

impl Drop for Route {
    fn drop(&mut self) {
        self.routes.0.lock().unwrap().remove(&self.id);
    }
}

impl Routes {
    pub(super) fn register(&self, id: u64) -> Result<Route> {
        let mut routes = self.0.lock().unwrap();
        let Entry::Vacant(slot) = routes.entry(id) else {
            bail!("duplicate HTTP datagram stream")
        };
        let (tx, incoming) = mpsc::channel(16);
        slot.insert(tx);
        Ok(Route {
            routes: self.clone(),
            id,
            incoming,
        })
    }

    fn dispatch(&self, mut bytes: Bytes) -> Result<()> {
        let Some(id) = varint(&mut bytes).filter(|id| *id < 1 << 60) else {
            bail!("invalid HTTP datagram stream ID")
        };
        if let Some(tx) = self.0.lock().unwrap().get(&id) {
            let _ = tx.try_send(bytes);
        }
        Ok(())
    }

    pub(super) async fn receive(&self, connection: &quinn::Connection) {
        while let Ok(bytes) = connection.read_datagram().await {
            if self.dispatch(bytes).is_err() {
                connection.close(0x33u32.into(), b"");
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn quarter_stream_ids_and_contexts_use_quic_integers() -> Result<()> {
        let routes = Routes::default();
        for (id, prefix) in [
            (0, &[0][..]),
            (63, &[63]),
            (64, &[0x40, 64]),
            (16383, &[0x7f, 0xff]),
            (16384, &[0x80, 0, 0x40, 0]),
            (1 << 30, &[0xc0, 0, 0, 0, 0x40, 0, 0, 0]),
        ] {
            let mut route = routes.register(id)?;
            assert_eq!(packet(id, b"d"), [prefix, &[0, b'd']].concat());
            routes.dispatch(packet(id, b"d"))?;
            assert_eq!(route.recv_udp().await.unwrap(), b"d"[..]);
        }
        let mut stream = routes.register(0)?;
        for malformed in [&[][..], &[0x40], &[0x80, 0], &[0xd0, 0, 0, 0, 0, 0, 0, 0]] {
            assert!(routes.dispatch(Bytes::copy_from_slice(malformed)).is_err());
        }
        for ignored in [&[0][..], &[0, 1, 7], &[0, 64], &[1, 0, 8]] {
            routes.dispatch(Bytes::copy_from_slice(ignored))?;
        }
        routes.dispatch(Bytes::from_static(&[0x40, 0, 0x40, 0]))?;
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), stream.recv_udp())
                .await?
                .unwrap()
                .is_empty()
        );
        assert!(stream.incoming.try_recv().is_err());
        Ok(())
    }
}
