use anyhow::{Result, bail, ensure};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use tokio_rustls::client::TlsStream;
use xray_proxy::{
    trojan,
    vless::{self, VlessCommand, VlessRequest},
};

use super::{BoxStream, Destination};
use crate::{
    outbound::{anytls, socks4},
    private_transport::Transport,
};

#[path = "../../../../Shared/private_tcp_auth.rs"]
mod auth;

pub(super) async fn connect(
    kind: Transport,
    mut tls: TlsStream<TcpStream>,
    target: &Destination,
) -> Result<BoxStream> {
    let session = tls.get_ref().1;
    match kind {
        Transport::AnyTls => {
            let hash = auth::anytls(session)?;
            return anytls::open_private(tls, target, hash).await;
        }
        Transport::Vless => {
            let header = vless::encode_request_header(&VlessRequest {
                user_id: uuid::Uuid::from_bytes(auth::vless(session)?),
                command: VlessCommand::Tcp,
                target: target.xray_target(),
                flow: None,
            })?;
            exchange(&mut tls, &header, [0, 0]).await?;
        }
        Transport::Trojan => {
            let password = auth::trojan(session)?;
            let header = trojan::encode_request_header(
                &trojan::TrojanAuth::new(&password)?,
                &target.xray_target(),
            )?;
            exchange(&mut tls, header.as_bytes(), auth::TROJAN_CONNECTED).await?;
        }
        Transport::Socks5 => {
            exchange(&mut tls, &[5, 1, 0], [5, 0]).await?;
            let addr = target.ssr_target();
            let mut request = vec![5, 1, 0, addr.atyp()];
            request.extend_from_slice(&addr.addr_bytes());
            request.extend_from_slice(&target.port.to_be_bytes());
            exchange(&mut tls, &request, [5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        }
        Transport::Socks4 | Transport::Socks4a => {
            let client = socks4::Client::anonymous(kind == Transport::Socks4a);
            tls = socks4::Client::open(tls, &client.request(target)?).await?;
        }
        _ => bail!("unsupported private TCP protocol"),
    }
    Ok(Box::new(tls))
}

async fn exchange<const N: usize>(
    tls: &mut TlsStream<TcpStream>,
    request: &[u8],
    expected: [u8; N],
) -> Result<()> {
    tls.write_all(request).await?;
    tls.flush().await?;
    let mut response = [0; N];
    tls.read_exact(&mut response).await?;
    ensure!(response == expected, "private TCP request rejected");
    Ok(())
}

#[cfg(test)]
mod tests;
