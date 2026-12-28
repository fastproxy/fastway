use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use rustls::{ConnectionCommon, SideData};
use zeroize::Zeroizing;

use crate::private_transport::Transport;

pub(super) fn password(
    tls: &ConnectionCommon<impl SideData>,
    kind: Transport,
) -> Result<Zeroizing<String>> {
    ensure!(
        matches!(kind, Transport::Naive | Transport::TrustTunnel)
            && tls.alpn_protocol() == Some(kind.alpn()),
        "incorrect private CONNECT transport"
    );
    let mut secret = Zeroizing::new([0u8; 32]);
    tls.export_keying_material(
        secret.as_mut_slice(),
        b"EXPORTER-fastway-http-connect",
        Some(kind.alpn()),
    )?;
    Ok(Zeroizing::new(STANDARD.encode(secret.as_slice())))
}
