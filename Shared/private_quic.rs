use anyhow::{Result, anyhow, bail};
use bytes::BufMut;
use quinn::Connection;

use crate::private_transport::Transport;

pub(super) const STREAMS: u32 = 64;
pub(super) const SESSION_WINDOW: u32 = 4 * 1024 * 1024;

pub(super) fn tuic_auth(kind: Transport, connection: &Connection) -> Result<Vec<u8>> {
    let export = |out: &mut [u8], label: &[u8], context: &[u8]| {
        connection
            .export_keying_material(out, label, context)
            .map_err(|_| anyhow!("TUIC credential export failed"))
    };
    match kind {
        Transport::Tuic => {
            let mut credentials = [0; 48];
            export(&mut credentials, b"EXPORTER-fastway-tuic-v5", b"")?;
            let (uuid, password) = credentials.split_at_mut(16);
            uuid[6] = (uuid[6] & 0x0f) | 0x40;
            uuid[8] = (uuid[8] & 0x3f) | 0x80;
            let mut auth = vec![0; 50];
            auth[0] = 5;
            auth[2..18].copy_from_slice(uuid);
            export(&mut auth[18..], uuid, password)?;
            Ok(auth)
        }
        Transport::Tuic4 => {
            let mut token = [0; 32];
            export(&mut token, b"EXPORTER-fastway-tuic-v4", b"")?;
            let mut auth = vec![4, 0];
            auth.extend_from_slice(blake3::hash(&token).as_bytes());
            Ok(auth)
        }
        _ => bail!("expected TUIC"),
    }
}

pub(super) fn hysteria_hello(accepted: Option<bool>) -> Vec<u8> {
    const RATE: u64 = 125_000_000;
    let mut hello = Vec::with_capacity(31);
    let marker: &[u8] = if let Some(accepted) = accepted {
        hello.put_u8(u8::from(accepted));
        b""
    } else {
        hello.put_u8(3);
        b"fastway-mtls"
    };
    hello.put_u64(RATE);
    hello.put_u64(RATE);
    hello.put_u16(marker.len() as u16);
    hello.extend_from_slice(marker);
    hello
}

pub(super) fn reply(kind: Transport, accepted: bool) -> &'static [u8] {
    match (kind, accepted) {
        // Standard TUIC v5 has no CONNECT reply. This private ALPN adds one
        // byte so a denied destination never appears to have connected.
        (Transport::Tuic, true) => &[0],
        (Transport::Tuic, false) => &[1],
        (Transport::Tuic4, true) => &[4, 0xff, 0],
        (Transport::Tuic4, false) => &[4, 0xff, 1],
        (Transport::Hysteria, true) => &[1, 0, 0, 0, 0, 0, 0],
        (Transport::Hysteria, false) => &[0; 7],
        _ => unreachable!("not a raw QUIC request"),
    }
}
