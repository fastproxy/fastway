//! https://www.openssh.org/txt/socks4.protocol
//! https://www.openssh.org/txt/socks4a.protocol
use std::net::IpAddr;

use anyhow::{Result, bail, ensure};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::{Destination, Node, raw_tcp};

pub(crate) struct Client {
    user: String,
    remote_dns: bool,
}

impl Client {
    pub(super) fn new(node: &Node) -> Result<Self> {
        let user = node.username.as_deref().unwrap_or_default();
        ensure!(
            raw_tcp(node)
                && !node.tls
                && node.servername.is_none()
                && node.alpn.is_none()
                && node.reality_opts.is_none()
                && node.client_fingerprint.is_none()
                && node.password.is_none()
                && node.uuid.is_none()
                && node.cipher.is_none()
                && node
                    .extra
                    .keys()
                    .all(|k| matches!(k.as_str(), "tfo" | "udp"))
                && user.len() <= 255
                && !user.contains(char::is_control),
            "unsupported SOCKS4 options"
        );
        Ok(Self {
            user: user.to_owned(),
            remote_dns: node.kind == "socks4a",
        })
    }

    pub(super) fn anonymous(remote_dns: bool) -> Self {
        Self {
            user: String::new(),
            remote_dns,
        }
    }

    pub(super) fn request(&self, target: &Destination) -> Result<Vec<u8>> {
        let ip = match target.ip {
            Some(IpAddr::V4(ip)) if !ip.octets().starts_with(&[0, 0, 0]) => ip.octets(),
            None if self.remote_dns => [0, 0, 0, 1],
            _ => bail!("destination cannot be encoded by SOCKS4"),
        };
        let mut request = vec![4, 1];
        request.extend_from_slice(&target.port.to_be_bytes());
        request.extend_from_slice(&ip);
        request.extend_from_slice(self.user.as_bytes());
        request.push(0);
        if target.ip.is_none() {
            request.extend_from_slice(target.host.as_bytes());
            request.push(0);
        }
        Ok(request)
    }

    pub(super) async fn open<S: AsyncRead + AsyncWrite + Unpin>(
        mut stream: S,
        request: &[u8],
    ) -> Result<S> {
        stream.write_all(request).await?;
        stream.flush().await?;
        let mut response = [0; 8];
        stream.read_exact(&mut response).await?;
        ensure!(response[..2] == [0, 90], "SOCKS4 CONNECT denied");
        Ok(stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::NodeList;
    use tokio::net::{TcpListener, TcpStream};

    #[tokio::test]
    async fn distinguishes_ipv4_and_remote_dns_and_rejects_denial() -> Result<()> {
        let list = NodeList::parse(b"socks4://user@s.test:1080\nsocks4a://user@s.test:1080")?;
        let ipv4 = Client::new(&list.proxies[0])?;
        let remote = Client::new(&list.proxies[1])?;
        let target = Destination::new("echo.test", 443)?;
        assert!(ipv4.request(&target).is_err());
        assert!(remote.request(&Destination::new("::1", 80)?).is_err());
        let request = remote.request(&target)?;
        assert_eq!(request, b"\x04\x01\x01\xbb\0\0\0\x01user\0echo.test\0");
        let ip = Destination::new("127.0.0.1", 80)?;
        assert_eq!(ipv4.request(&ip)?, b"\x04\x01\0\x50\x7f\0\0\x01user\0");
        assert_eq!(ipv4.request(&ip)?, remote.request(&ip)?);
        for code in [90, 91] {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let socket = TcpStream::connect(listener.local_addr()?).await?;
            let mut peer = listener.accept().await?.0;
            let responder = async {
                let mut data = vec![0; request.len()];
                peer.read_exact(&mut data).await?;
                assert_eq!(data, request);
                peer.write_all(&[0, code, 0, 0, 0, 0, 0, 0, 42]).await
            };
            let (reply, sent) = tokio::join!(Client::open(socket, &request), responder);
            sent?;
            if code == 90 {
                assert_eq!(reply?.read_u8().await?, 42);
            } else {
                assert!(reply.is_err());
            }
        }
        assert!(NodeList::parse(b"socks4a://user:pw@s.test:1080").is_err());
        Ok(())
    }
}
