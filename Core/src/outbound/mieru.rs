#[path = "../../../Shared/mieru.rs"]
mod wire;

use anyhow::{Context, Result, ensure};
use bytes::{BufMut, BytesMut};
use rand::Rng;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

use super::{BoxStream, Destination, Node, no_transport_options, verified_tls};
use wire::{
    Direction, NONCE, OPEN, PAIRED_USER, Sender, UP, cipher, hint, invalid, now, secret, tunnel,
};

pub(crate) struct Client {
    user: String,
    secret: [u8; 32],
    tls: Option<verified_tls::Client>,
}

impl Client {
    pub(super) fn new(node: &Node) -> Result<Self> {
        ensure!(
            no_transport_options(node)
                && node
                    .network
                    .as_deref()
                    .is_none_or(|s| s.eq_ignore_ascii_case("tcp"))
                && node
                    .multiplexing
                    .as_deref()
                    .is_none_or(|s| matches!(s, "MULTIPLEXING_OFF" | "MULTIPLEXING_LOW"))
                && node.version.is_none_or(|v| v == 3)
                && node.reality_opts.is_none()
                && node.client_fingerprint.is_none()
                && node.uuid.is_none()
                && node.cipher.is_none()
                && node
                    .extra
                    .keys()
                    .all(|k| matches!(k.as_str(), "udp" | "tfo" | "udp-over-tcp")),
            "unsupported Mieru transport"
        );
        let user = node.username.as_ref().context("missing Mieru username")?;
        let password = node.password.as_ref().context("missing Mieru password")?;
        ensure!(
            [user, password]
                .iter()
                .all(|s| (1..=64).contains(&s.len()) && !s.contains('\0')),
            "invalid Mieru credentials"
        );
        let tls = if node.tls {
            Some(verified_tls::Client::new(node, verified_tls::roots())?)
        } else {
            ensure!(
                node.servername.is_none() && node.alpn.is_none() && !node.tls13,
                "Mieru TLS options without TLS"
            );
            None
        };
        Ok(Self {
            user: user.clone(),
            secret: secret(user, password),
            tls,
        })
    }

    pub(super) async fn connect(
        &self,
        socket: TcpStream,
        target: &Destination,
    ) -> Result<BoxStream> {
        let stream: BoxStream = match &self.tls {
            Some(tls) => Box::new(tls.connect(socket).await?),
            None => Box::new(socket),
        };
        self.connect_stream(stream, target, false).await
    }

    pub(super) async fn private(
        stream: BoxStream,
        target: &Destination,
        password: &str,
    ) -> Result<BoxStream> {
        Self {
            user: PAIRED_USER.into(),
            secret: secret(PAIRED_USER, password),
            tls: None,
        }
        .connect_stream(stream, target, true)
        .await
    }

    async fn connect_stream(
        &self,
        mut stream: BoxStream,
        target: &Destination,
        private: bool,
    ) -> Result<BoxStream> {
        let id = rand::rng().random_range(1..=u32::MAX);
        let cipher = cipher(&self.secret, now()?);
        let mut nonce: [u8; NONCE] = rand::random();
        let hint = hint(&self.user, &nonce);
        nonce[20..].copy_from_slice(&hint);
        let mut tx = Sender::new(
            Direction {
                cipher: cipher.clone(),
                nonce,
                id,
                seq: 0,
            },
            UP,
        );
        let target = target.ssr_target();
        let mut request = vec![5, 1, 0, target.atyp()];
        request.extend_from_slice(&target.addr_bytes());
        request.put_u16(target.port());
        let mut wire = BytesMut::from(&nonce[..]);
        tx.segment(OPEN, &request, &mut wire)?;
        stream.write_all(&wire).await?;
        stream.flush().await?;
        let mut reply_nonce = [0; NONCE];
        stream.read_exact(&mut reply_nonce).await?;
        ensure!(nonce != reply_nonce, "unexpected Mieru nonce");
        let rx = Direction {
            cipher,
            nonce: reply_nonce,
            id,
            seq: 0,
        };
        let mut stream = tunnel(stream, rx, tx, private);
        read_response(&mut stream).await?;
        Ok(Box::new(stream))
    }
}

async fn read_response(reader: &mut (impl AsyncRead + Unpin)) -> Result<()> {
    let mut head = [0; 4];
    reader.read_exact(&mut head).await?;
    ensure!(head[..3] == [5, 0, 0], "Mieru CONNECT denied");
    let len = match head[3] {
        1 => 4,
        3 => reader.read_u8().await? as usize,
        4 => 16,
        _ => return Err(invalid().into()),
    };
    ensure!(len > 0, "empty Mieru response address");
    reader.read_exact(&mut [0; 257][..len + 2]).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::wire::{HEADER, OPENED, TAG};
    use super::*;
    use crate::outbound::Connector;
    use serde_json::json;
    use std::time::Duration;
    use tokio::{net::TcpListener, time::timeout};

    fn fixture() -> serde_json::Value {
        json!({"name": "local", "type": "mieru", "server": "127.0.0.1", "port": 443,
            "username": "user", "password": "pass", "transport": "TCP"})
    }

    #[test]
    fn requires_credentials_and_supported_transport() {
        for (key, value) in [
            ("transport", json!("UDP")),
            ("username", json!("")),
            ("password", json!(null)),
            ("password", json!("p".repeat(65))),
            ("version", json!(2)),
            ("tls13", json!(true)),
            ("sni", json!("test.invalid")),
            ("skip-cert-verify", json!(true)),
            ("port-range", json!("100-110")),
            ("multiplexing", json!("MULTIPLEXING_HIGH")),
        ] {
            let mut config = fixture();
            config[key] = value;
            assert!(
                Connector::from_node(&serde_json::from_value(config).unwrap()).is_err(),
                "{key}"
            );
        }
    }

    #[tokio::test]
    async fn accepts_only_the_authenticated_session_and_successful_connect() -> Result<()> {
        for (success, tamper, deny) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let client = Client::new(&serde_json::from_value(fixture())?)?;
            let target = Destination::new("echo.test", 443)?;
            let dial = async {
                let socket = TcpStream::connect(listener.local_addr()?).await?;
                let result = client.connect(socket, &target).await;
                assert_eq!(result.is_ok(), success);
                if success {
                    let mut hello = [0; 5];
                    result?.read_exact(&mut hello).await?;
                    assert_eq!(&hello, b"hello");
                }
                Ok::<_, anyhow::Error>(())
            };
            let server = async {
                let (mut socket, _) = listener.accept().await?;
                let mut nonce = [0; NONCE];
                socket.read_exact(&mut nonce).await?;
                let mut header = [0; HEADER + TAG];
                socket.read_exact(&mut header).await?;
                let mut rx = Direction {
                    cipher: cipher(&client.secret, now()?),
                    nonce,
                    id: 0,
                    seq: 0,
                };
                rx.open(&mut header)?;
                assert_eq!(header[0], OPEN);
                let len = u16::from_be_bytes([header[15], header[16]]) as usize;
                let mut request = vec![0; len + TAG];
                socket.read_exact(&mut request).await?;
                rx.open(&mut request)?;
                assert_eq!(&request[..len], b"\x05\x01\x00\x03\x09echo.test\x01\xbb");
                let mut response = b"\x05\x00\x00\x01\x7f\x00\x00\x01\x01\xbbhello".to_vec();
                if deny {
                    response[1] = 2;
                }
                header[0] = OPENED;
                header[15..17].copy_from_slice(&(response.len() as u16).to_be_bytes());
                header[17] = 2;
                rx.nonce = rand::random();
                let mut out = BytesMut::from(&rx.nonce[..]);
                rx.seal(&header[..HEADER], &mut out)?;
                rx.seal(&response, &mut out)?;
                if tamper {
                    *out.last_mut().unwrap() ^= 1;
                }
                out.put_u16(0);
                socket.write_all(&out).await?;
                Ok::<_, anyhow::Error>(())
            };
            timeout(Duration::from_secs(3), async {
                tokio::try_join!(dial, server)
            })
            .await??;
        }
        Ok(())
    }
}
