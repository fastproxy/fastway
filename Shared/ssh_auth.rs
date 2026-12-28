use base64::{Engine, engine::general_purpose::STANDARD};
use rustls::{ConnectionCommon, SideData};
use zeroize::Zeroizing;

pub(super) fn password(
    session: &ConnectionCommon<impl SideData>,
) -> Result<Zeroizing<String>, rustls::Error> {
    let mut bytes = Zeroizing::new([0; 32]);
    session.export_keying_material(bytes.as_mut_slice(), b"EXPORTER-fastway-ssh", None)?;
    Ok(Zeroizing::new(STANDARD.encode(bytes.as_slice())))
}
