use anyhow::{Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

use super::{BoxStream, Destination};
use crate::{
    outbound::{mieru, snell},
    private_transport::Transport,
};

pub(super) async fn connect(
    kind: Transport,
    tls: TlsStream<TcpStream>,
    target: &Destination,
) -> Result<BoxStream> {
    let key = tls.get_ref().1.export_keying_material(
        [0u8; 32],
        b"EXPORTER-fastway-inner",
        Some(kind.alpn()),
    )?;
    let password = STANDARD_NO_PAD.encode(key);
    match kind {
        Transport::Snell => snell::Client::private(Box::new(tls), target, password).await,
        Transport::Mieru => mieru::Client::private(Box::new(tls), target, &password).await,
        _ => bail!("invalid paired transport"),
    }
}
