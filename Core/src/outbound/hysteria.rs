use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use bytes::BufMut;
use quinn::{RecvStream, TransportConfig, rustls::RootCertStore};
use tokio::io::AsyncReadExt;
use xray_transport::{DnsResolver, TransportDialer};

use super::{BoxStream, Destination, Node, quic};

pub(crate) struct Client {
    server: quic::Server,
    hello: Vec<u8>,
    upload: u64,
}

impl Client {
    pub(super) fn new(node: &Node) -> Result<Self> {
        Self::with_roots(node, quic::roots())
    }

    fn with_roots(node: &Node, roots: Arc<RootCertStore>) -> Result<Self> {
        ensure!(
            matches!(node.protocol.as_deref(), None | Some("udp"))
                && matches!(node.network.as_deref(), None | Some("quic" | "udp"))
                && node.ports.is_none()
                && node.hop_interval.is_none()
                && node.obfs.is_none()
                && node.obfs_password.is_none()
                && node.reality_opts.is_none()
                && node.flow.is_none()
                && node.client_fingerprint.is_none()
                && node.password.is_none()
                && node.uuid.is_none(),
            "unsupported Hysteria options"
        );
        let upload = bandwidth(node.up.as_deref())?;
        let download = bandwidth(node.down.as_deref())?;
        let auth = match (&node.auth_str, &node.auth) {
            (Some(text), None) => text.as_bytes().to_vec(),
            (None, Some(encoded)) => STANDARD
                .decode(encoded)
                .or_else(|_| STANDARD_NO_PAD.decode(encoded))
                .map_err(|_| anyhow::anyhow!("invalid Hysteria base64 authentication"))?,
            (None, None) => Vec::new(),
            _ => bail!("conflicting Hysteria authentication options"),
        };
        let auth_len = u16::try_from(auth.len()).context("Hysteria authentication too long")?;
        let mut hello = Vec::with_capacity(19 + auth.len());
        hello.put_u8(3);
        hello.put_u64(upload);
        hello.put_u64(download);
        hello.put_u16(auth_len);
        hello.extend_from_slice(&auth);
        let mut transport = TransportConfig::default();
        transport.keep_alive_interval(Some(Duration::from_secs(10)));
        Ok(Self {
            server: quic::Server::new(node, roots, b"hysteria", transport)?,
            hello,
            upload,
        })
    }

    pub(super) async fn connect(
        &self,
        target: &Destination,
        dialer: &TransportDialer,
        resolver: &dyn DnsResolver,
    ) -> Result<BoxStream> {
        let connection = self.server.connect(dialer, resolver).await?;
        let (mut control, mut reply) = connection.open_bi().await?;
        control.write_all(&self.hello).await?;
        ensure!(
            reply.read_u8().await? == 1,
            "Hysteria authentication denied"
        );
        let _server_send = reply.read_u64().await?;
        let server_receive = reply.read_u64().await?;
        ensure!(server_receive > 0, "invalid Hysteria upload limit");
        discard_message(&mut reply).await?;

        let (mut send, mut recv) = connection.open_bi().await?;
        let mut request = Vec::with_capacity(5 + target.host.len());
        request.put_u8(0);
        request.put_u16(target.host.len() as u16);
        request.extend_from_slice(target.host.as_bytes());
        request.put_u16(target.port);
        send.write_all(&request).await?;
        ensure!(recv.read_u8().await? == 1, "Hysteria connection denied");
        let _udp_session = recv.read_u32().await?;
        discard_message(&mut recv).await?;
        Ok(Box::new(
            quic::Tunnel::new(send, recv).limit_upload(self.upload.min(server_receive)),
        ))
    }
}

async fn discard_message(stream: &mut RecvStream) -> Result<()> {
    let len = stream.read_u16().await?;
    stream.read_exact(&mut vec![0; usize::from(len)]).await?;
    Ok(())
}

fn bandwidth(raw: Option<&str>) -> Result<u64> {
    let text = raw
        .context("Hysteria requires upload and download rates")?
        .trim();
    let (number, unit) = text.split_at(
        text.find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(text.len()),
    );
    let multiplier = match unit.trim() {
        "Bps" => 1.0,
        "KBps" | "kBps" => 1_000.0,
        "MBps" => 1_000_000.0,
        "GBps" => 1_000_000_000.0,
        "bps" => 0.125,
        "Kbps" | "kbps" => 125.0,
        "" | "Mbps" | "mbps" => 125_000.0,
        "Gbps" | "gbps" => 125_000_000.0,
        _ => bail!("unsupported Hysteria bandwidth unit"),
    };
    let bytes = number.parse::<f64>()? * multiplier;
    ensure!(
        (16_384.0..u64::MAX as f64).contains(&bytes),
        "invalid Hysteria bandwidth"
    );
    Ok(bytes as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbound::Connector;
    use quinn::crypto::rustls::HandshakeData;
    use serde_json::{Value, json};
    use tokio::{io::AsyncWriteExt, time::timeout};
    use xray_transport::SystemDnsResolver;

    fn fixture() -> Value {
        json!({
            "name":"local", "type":"hysteria", "server":"127.0.0.1", "port":443,
            "up":"8", "down":"2.5 MBps", "auth-str":"synthetic", "sni":"certificate.test"
        })
    }

    #[test]
    fn validates_hysteria_options() -> Result<()> {
        Connector::from_node(&serde_json::from_value(fixture())?)?;
        for (key, value) in [
            ("auth", json!("dGVzdA==")),
            ("auth-str", json!("x".repeat(65536))),
            ("up", Value::Null),
            ("down", json!("123 Kbps")),
            ("up", json!("123 invalid")),
            ("down", json!("1e12")),
            ("up", json!("9999999999999999999 Gbps")),
            ("protocol", json!("faketcp")),
            ("network", json!("ws")),
            ("ports", json!("443-444")),
            ("obfs", json!("xplus")),
            ("skip-cert-verify", json!(true)),
            ("alpn", json!([])),
        ] {
            let mut fields = fixture();
            fields[key] = value;
            assert!(
                Connector::from_node(&serde_json::from_value(fields)?).is_err(),
                "{key}"
            );
        }
        let mut fields = fixture();
        fields["auth-str"] = Value::Null;
        fields["auth"] = json!("!");
        assert!(Connector::from_node(&serde_json::from_value(fields)?).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn requires_both_approvals_before_transferring_data() -> Result<()> {
        let (server, roots) = quic::test_server(&[b"hysteria", b"custom"])?;
        let target = Destination::new("target.test", 443)?;
        let dialer = Arc::new(TransportDialer::system()?);
        for (authenticated, connected) in [(false, false), (true, false), (true, true)] {
            let mut node: Node = serde_json::from_value(fixture())?;
            node.port = server.local_addr()?.port();
            if connected {
                node.alpn = Some(vec!["custom".into()]);
                node.auth_str = None;
                node.auth = Some(STANDARD.encode(b"synthetic"));
            }
            let connector = Connector::Hysteria(Client::with_roots(&node, roots.clone())?);
            let peer = async {
                let conn = server.accept().await.unwrap().await?;
                let handshake = conn
                    .handshake_data()
                    .unwrap()
                    .downcast::<HandshakeData>()
                    .unwrap();
                let alpn = if connected { "custom" } else { "hysteria" };
                assert_eq!(handshake.protocol.unwrap(), alpn.as_bytes());
                let (mut control, mut hello) = conn.accept_bi().await?;
                assert_eq!(hello.read_u8().await?, 3);
                assert_eq!(hello.read_u64().await?, 1_000_000);
                assert_eq!(hello.read_u64().await?, 2_500_000);
                assert_eq!(hello.read_u16().await?, 9);
                let mut auth = [0; 9];
                hello.read_exact(&mut auth).await?;
                assert_eq!(&auth, b"synthetic");
                let mut reply = vec![u8::from(authenticated)];
                reply.put_u64(2_500_000);
                reply.put_u64(100_000);
                reply.extend_from_slice(b"\0\x02ok");
                control.write_all(&reply).await?;
                if !authenticated {
                    assert!(conn.accept_bi().await.is_err());
                    return Ok::<_, anyhow::Error>(());
                }
                let (mut send, mut recv) = conn.accept_bi().await?;
                let mut request = [0; 16];
                recv.read_exact(&mut request).await?;
                assert_eq!(&request, b"\0\0\x0btarget.test\x01\xbb");
                send.write_all(&[u8::from(connected), 0, 0, 0, 0, 0, 2, b'o', b'k'])
                    .await?;
                if connected {
                    send.write_all(b"welcome").await?;
                    assert_eq!(recv.read_to_end(4096).await?, vec![0x88; 4096]);
                    send.write_all(b"bye").await?;
                    send.finish()?;
                }
                conn.closed().await;
                Ok(())
            };
            let app = async {
                let result = connector
                    .connect(&target, &dialer, &SystemDnsResolver)
                    .await;
                if !connected {
                    assert!(result.is_err());
                    return Ok::<_, anyhow::Error>(());
                }
                let mut tunnel = result?;
                let mut greeting = [0; 7];
                tunnel.read_exact(&mut greeting).await?;
                assert_eq!(&greeting, b"welcome");
                tunnel.write_all(&[0x88; 4096]).await?;
                tunnel.shutdown().await?;
                let mut reply = Vec::new();
                tunnel.read_to_end(&mut reply).await?;
                assert_eq!(reply, b"bye");
                Ok(())
            };
            timeout(Duration::from_secs(5), async {
                tokio::try_join!(peer, app)
            })
            .await??;
        }
        Ok(())
    }
}
