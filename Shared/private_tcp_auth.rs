use rustls::{ConnectionCommon, Error, SideData};
use sha2::{Digest, Sha256};

pub(super) const TROJAN_CONNECTED: [u8; 1] = [0];

pub(super) fn anytls(tls: &ConnectionCommon<impl SideData>) -> Result<[u8; 32], Error> {
    let password = tls.export_keying_material([0; 32], b"EXPORTER-fastway-anytls", None)?;
    Ok(Sha256::digest(password).into())
}

pub(super) fn vless(tls: &ConnectionCommon<impl SideData>) -> Result<[u8; 16], Error> {
    tls.export_keying_material([0; 16], b"EXPORTER-fastway-vless", None)
}

pub(super) fn trojan(tls: &ConnectionCommon<impl SideData>) -> Result<String, Error> {
    let bytes = tls.export_keying_material([0; 16], b"EXPORTER-fastway-trojan", None)?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}
