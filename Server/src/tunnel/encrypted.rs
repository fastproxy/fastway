use anyhow::{Context, Result};
use tokio::{io::AsyncWriteExt, net::TcpStream, time::timeout};
use tokio_rustls::server::TlsStream;

use super::{DIAL, HEADER, Target, relay};
use crate::private_transport::Transport;

mod peer;
#[path = "../../../Shared/private_ss.rs"]
mod private_ss;

pub(crate) async fn serve(kind: Transport, tls: TlsStream<TcpStream>) -> Result<()> {
    let key = tls.get_ref().1.export_keying_material(
        [0; 32],
        b"EXPORTER-fastway-encrypted-v1",
        Some(kind.alpn()),
    )?;
    tunnel(kind, tls, key).await
}

async fn tunnel(kind: Transport, socket: impl peer::Wire + 'static, key: [u8; 32]) -> Result<()> {
    let (address, mut client) = timeout(HEADER, peer::accept(kind, socket, key)).await??;
    let target = Target::parse(&address).context("invalid private target")?;
    let upstream = timeout(DIAL, target.connect()).await??;
    upstream.set_nodelay(true)?;
    timeout(HEADER, acknowledge_connect(client.as_mut())).await??;
    Ok(relay(client, upstream).await?)
}

async fn acknowledge_connect(client: &mut dyn peer::Wire) -> std::io::Result<()> {
    client.write_u8(0).await?;
    client.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, duplex},
        time::error::Elapsed,
    };

    #[tokio::test]
    async fn no_ack_for_denied_address_or_port() -> Result<()> {
        for kind in [Transport::Shadowsocks, Transport::Ssr] {
            for port in [443u16, 22] {
                let (client, server) = duplex(512);
                let mut client = private_ss::stream(client, &[17; 32], kind == Transport::Ssr)?;
                let mut request = vec![1, 127, 0, 0, 1];
                request.extend(port.to_be_bytes());
                client.write_all(&request).await?;
                client.flush().await?;
                let err = tunnel(kind, server, [17; 32]).await.unwrap_err();
                if port == 443 {
                    assert_eq!(
                        err.downcast_ref::<std::io::Error>().unwrap().kind(),
                        std::io::ErrorKind::PermissionDenied
                    );
                }
                assert_eq!(client.read(&mut [0; 1]).await?, 0);
            }
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn bounded_partial_header() -> Result<()> {
        for kind in [Transport::Shadowsocks, Transport::Ssr, Transport::VMess] {
            let (mut client, server) = duplex(32);
            client.write_all(&[1; 7]).await?;
            let error = tunnel(kind, server, [4; 32]).await.unwrap_err();
            assert!(error.is::<Elapsed>());
        }
        Ok(())
    }
}
