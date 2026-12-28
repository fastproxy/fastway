use anyhow::{Result, bail, ensure};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
};
use tokio_rustls::client::TlsStream;
use xray_proxy::{shadowsocks, vmess};

use super::{BoxStream, Destination};
use crate::private_transport::Transport;

#[path = "../../../../Shared/private_ss.rs"]
mod private_ss;

pub(super) async fn connect(
    kind: Transport,
    tls: TlsStream<TcpStream>,
    target: &Destination,
) -> Result<BoxStream> {
    let key = tls.get_ref().1.export_keying_material(
        [0; 32],
        b"EXPORTER-fastway-encrypted-v1",
        Some(kind.alpn()),
    )?;
    open(kind, tls, key, target).await
}

async fn open(
    kind: Transport,
    socket: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
    key: [u8; 32],
    target: &Destination,
) -> Result<BoxStream> {
    let mut stream: BoxStream = match kind {
        Transport::Shadowsocks => {
            let method = shadowsocks::Method::new("aes-256-gcm", &private_ss::password(&key))?;
            Box::new(shadowsocks::ClientStream::new(
                socket,
                &method,
                &target.xray_target(),
            )?)
        }
        Transport::Ssr => {
            let target = target.ssr_target();
            let mut addr = vec![target.atyp()];
            addr.extend(target.addr_bytes());
            addr.extend(target.port().to_be_bytes());
            let mut stream = private_ss::stream(socket, &key, true)?;
            stream.write_all(&addr).await?;
            Box::new(stream)
        }
        Transport::VMess => {
            let account = vmess::Account::new(
                key[..16].try_into()?,
                vmess::Cipher::Aes128Gcm,
                vmess::Options::default(),
            );
            Box::new(vmess::ClientStream::new(
                socket,
                &account,
                &target.xray_target(),
            )?)
        }
        _ => bail!("unsupported private record protocol"),
    };
    stream.flush().await?;
    ensure!(stream.read_u8().await? == 0, "private request refused");
    Ok(stream)
}

#[cfg(test)]
#[path = "../../../../Server/src/tunnel/encrypted/peer.rs"]
mod peer;

#[cfg(test)]
mod tests;
