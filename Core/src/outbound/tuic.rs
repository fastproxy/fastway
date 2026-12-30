use std::{io, net::IpAddr, sync::Arc, time::Duration};

use anyhow::{Result, anyhow, bail, ensure};
use bytes::Bytes;
use quinn::{
    Connection, TransportConfig,
    congestion::{BbrConfig, CubicConfig, NewRenoConfig},
    rustls::RootCertStore,
};
use tokio::time::{sleep, timeout};
use uuid::Uuid;
use xray_transport::{DnsResolver, TransportDialer};

use super::{BoxStream, Destination, Node, quic};

const HEARTBEAT: Duration = Duration::from_secs(10);

pub(crate) struct Client {
    server: quic::Server,
    credentials: Credentials,
}

enum Credentials {
    V4([u8; 32]),
    V5 { id: Uuid, password: String },
}

impl Credentials {
    fn from_node(node: &Node) -> Result<Self> {
        let credentials = match (&node.token, &node.uuid, &node.password) {
            (Some(token), None, None) if !token.is_empty() => {
                Self::V4(*blake3::hash(token.as_bytes()).as_bytes())
            }
            (None, Some(id), Some(password)) if !password.is_empty() => Self::V5 {
                id: id.parse()?,
                password: password.clone(),
            },
            _ => bail!("TUIC requires either a v4 token or a v5 UUID and password"),
        };
        ensure!(
            node.version.is_none_or(|v| v == credentials.version()),
            "TUIC version does not match credentials"
        );
        Ok(credentials)
    }

    fn version(&self) -> u8 {
        match self {
            Self::V4(_) => 4,
            Self::V5 { .. } => 5,
        }
    }

    async fn authenticate(&self, connection: &Connection) -> Result<()> {
        let mut auth = [0; 50];
        auth[0] = self.version();
        let len = match self {
            Self::V4(hash) => {
                auth[2..34].copy_from_slice(hash);
                34
            }
            Self::V5 { id, password } => {
                auth[2..18].copy_from_slice(id.as_bytes());
                connection
                    .export_keying_material(&mut auth[18..], id.as_bytes(), password.as_bytes())
                    .map_err(|_| anyhow!("TUIC key export failed"))?;
                50
            }
        };
        let mut stream = connection.open_uni().await?;
        stream.write_all(&auth[..len]).await?;
        stream.finish()?;
        Ok(())
    }
}

impl Client {
    pub(super) fn new(node: &Node) -> Result<Self> {
        Self::with_roots(node, quic::roots())
    }

    pub(super) fn with_roots(node: &Node, roots: Arc<RootCertStore>) -> Result<Self> {
        Self::with_transport(node, roots, quic::transport())
    }

    pub(super) fn with_transport(
        node: &Node,
        roots: Arc<RootCertStore>,
        mut transport: TransportConfig,
    ) -> Result<Self> {
        ensure!(
            matches!(node.network.as_deref(), None | Some("quic"))
                && node.reality_opts.is_none()
                && node.flow.as_deref().is_none_or(str::is_empty)
                && node.obfs.is_none(),
            "unsupported TUIC transport"
        );
        let credentials = Credentials::from_node(node)?;
        transport.congestion_controller_factory(match node.congestion_controller.as_deref() {
            None | Some("cubic") => Arc::new(CubicConfig::default()),
            Some("bbr") => Arc::new(BbrConfig::default()),
            Some("new_reno" | "new-reno" | "reno") => Arc::new(NewRenoConfig::default()),
            _ => bail!("unsupported TUIC congestion controller"),
        });
        Ok(Self {
            server: quic::Server::new(node, roots, b"h3", transport)?,
            credentials,
        })
    }

    pub(super) async fn authenticate(
        &self,
        dialer: &TransportDialer,
        resolver: &dyn DnsResolver,
    ) -> Result<(Connection, u8)> {
        let connection = self.server.connect(dialer, resolver).await?;
        self.credentials.authenticate(&connection).await?;
        Ok((connection, self.credentials.version()))
    }

    pub(super) async fn connect(
        &self,
        target: &Destination,
        dialer: &TransportDialer,
        resolver: &dyn DnsResolver,
    ) -> Result<BoxStream> {
        let (connection, version) = self.authenticate(dialer, resolver).await?;
        let (mut send, mut recv) = connection.open_bi().await?;
        send.write_all(&connect_header(version, target)).await?;
        // Only v4 acknowledges Connect. In v5 the next byte is application data.
        if let Credentials::V4(_) = self.credentials {
            let mut reply = [0; 3];
            timeout(Duration::from_secs(5), recv.read_exact(&mut reply)).await??;
            ensure!(
                reply == [4, 0xff, 0],
                "TUIC v4 connect rejected or invalid response"
            );
        }
        Ok(Box::new(
            quic::Tunnel::new(send, recv).with_heartbeat(heartbeats(connection, version)),
        ))
    }
}

pub(super) async fn heartbeats(connection: Connection, version: u8) {
    loop {
        sleep(HEARTBEAT).await;
        if version == 4 {
            let _ = timeout(HEARTBEAT, async {
                let mut stream = connection.open_uni().await?;
                stream.write_all(&[4, 4]).await?;
                stream.finish()?;
                io::Result::Ok(())
            })
            .await;
        } else {
            let _ = connection.send_datagram(Bytes::from_static(&[5, 4]));
        }
    }
}

pub(super) fn connect_header(version: u8, target: &Destination) -> Vec<u8> {
    let mut header = vec![version, 1];
    match target.ip {
        Some(IpAddr::V4(ip)) => {
            header.push(1);
            header.extend_from_slice(&ip.octets());
        }
        Some(IpAddr::V6(ip)) => {
            header.push(2);
            header.extend_from_slice(&ip.octets());
        }
        None => {
            header.extend_from_slice(&[0, target.host.len() as u8]);
            header.extend_from_slice(target.host.as_bytes());
        }
    }
    header.extend_from_slice(&target.port.to_be_bytes());
    header
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbound::Connector;
    use anyhow::Context;
    use quinn::{Endpoint, crypto::rustls::HandshakeData};
    use serde_json::{Value, json};
    use std::net::SocketAddr;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use xray_transport::{SocketHandle, SocketProtector, TransportError};

    const ID: &str = "00112233-4455-4677-8899-aabbccddeeff";

    fn fixture() -> Value {
        json!({
            "name": "local", "type": "tuic", "server": "proxy.test", "port": 443,
            "uuid": ID, "password": "example password", "sni": "certificate.test",
        })
    }

    #[test]
    fn validates_v5_credentials_and_transport() -> Result<()> {
        assert!(matches!(
            Connector::from_node(&serde_json::from_value(fixture())?)?,
            Connector::Tuic(_)
        ));
        for (field, value) in [
            ("uuid", Value::Null),
            ("uuid", json!("bad")),
            ("password", Value::Null),
            ("password", json!("")),
            ("sni", json!("invalid name")),
            ("network", json!("tcp")),
            ("reality-opts", json!({"public-key":"key"})),
            ("skip-cert-verify", json!(true)),
            ("alpn", json!([])),
            ("alpn", json!([""])),
            ("alpn", json!(["X".repeat(256)])),
            ("congestion-controller", json!("unknown")),
        ] {
            let mut data = fixture();
            data[field] = value;
            let node = serde_json::from_value(data)?;
            assert!(Connector::from_node(&node).is_err(), "{field}");
        }
        Ok(())
    }

    struct Resolver(SocketAddr);

    #[async_trait::async_trait]
    impl DnsResolver for Resolver {
        async fn resolve(&self, name: &str, port: u16) -> Result<SocketAddr, TransportError> {
            assert_eq!((name, port), ("proxy.test", 443));
            Ok(self.0)
        }
    }

    struct Refuse;

    impl SocketProtector for Refuse {
        fn protect(&self, _: SocketHandle) -> io::Result<()> {
            Err(io::ErrorKind::PermissionDenied.into())
        }
    }

    #[tokio::test]
    async fn refuses_unprotected_socket() -> Result<()> {
        let connector = Connector::from_node(&serde_json::from_value(fixture())?)?;
        let dialer = Arc::new(TransportDialer::system()?.with_socket_protector(Arc::new(Refuse)));
        let target = Destination::new("target.test", 443)?;
        let resolver = Resolver("127.0.0.1:12345".parse()?);
        let error = timeout(
            Duration::from_secs(1),
            connector.connect(&target, &dialer, &resolver),
        )
        .await?
        .err()
        .context("opened an unprotected socket")?;
        assert!(matches!(
            error.downcast_ref::<TransportError>(),
            Some(TransportError::SocketProtection(_))
        ));
        Ok(())
    }

    fn server() -> Result<(Endpoint, Arc<RootCertStore>)> {
        quic::test_server(&[b"tuic-test", b"h3"])
    }

    #[tokio::test]
    async fn rejects_wrong_certificate_name_even_with_sni_disabled() -> Result<()> {
        let (server, roots) = server()?;
        let mut node: Node = serde_json::from_value(fixture())?;
        node.servername = Some("different.test".into());
        node.disable_sni = true;
        let client = Client::with_roots(&node, roots)?;
        let target = Destination::new("target.test", 443)?;
        let dialer = TransportDialer::system()?;
        let resolver = Resolver(server.local_addr()?);
        let (result, _) = timeout(Duration::from_secs(5), async {
            tokio::join!(client.connect(&target, &dialer, &resolver), async {
                server.accept().await.unwrap().await
            })
        })
        .await?;
        let error = result.err().context("unexpected TLS success")?;
        assert!(matches!(
            error.downcast_ref::<quinn::ConnectionError>(),
            Some(quinn::ConnectionError::TransportError(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn verified_quic_peer_receives_auth_then_relays_both_half_closes() -> Result<()> {
        let (server, roots) = server()?;
        let resolver = Resolver(server.local_addr()?);
        let dialer = Arc::new(TransportDialer::system()?);
        for (host, expected) in [
            ("target.test", &b"\x05\x01\x00\x0btarget.test\x01\xbb"[..]),
            ("192.0.2.1", &b"\x05\x01\x01\xc0\x00\x02\x01\x01\xbb"[..]),
            (
                "::1",
                &b"\x05\x01\x02\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x01\x01\xbb"[..],
            ),
        ] {
            let target = Destination::new(host, 443)?;
            let server_first = target.ip.is_some();
            let mut node: Node = serde_json::from_value(fixture())?;
            if server_first {
                node.disable_sni = true;
                node.alpn = Some(vec!["tuic-test".into()]);
                node.congestion_controller = Some("bbr".into());
            }
            let connector = Connector::Tuic(Client::with_roots(&node, roots.clone())?);
            let upload = vec![0x55; 128 * 1024];
            let download = vec![0xaa; 64 * 1024];
            let peer = async {
                let connection = server.accept().await.unwrap().await?;
                let handshake = connection
                    .handshake_data()
                    .unwrap()
                    .downcast::<HandshakeData>()
                    .unwrap();
                assert_eq!(
                    handshake.server_name.as_deref(),
                    (!server_first).then_some("certificate.test")
                );
                let alpn = if server_first { "tuic-test" } else { "h3" };
                assert_eq!(handshake.protocol.unwrap(), alpn.as_bytes());
                let auth = connection.accept_uni().await?.read_to_end(50).await?;
                let id = Uuid::parse_str(ID)?;
                let mut token = [0; 32];
                connection
                    .export_keying_material(&mut token, id.as_bytes(), b"example password")
                    .unwrap();
                assert_eq!(auth[..2], [5, 0]);
                assert_eq!(&auth[2..18], id.as_bytes());
                assert_eq!(auth[18..], token);

                let (mut send, mut recv) = connection.accept_bi().await?;
                let mut header = vec![0; expected.len()];
                recv.read_exact(&mut header).await?;
                assert_eq!(header, expected);
                if server_first {
                    send.write_all(&download).await?;
                    send.finish()?;
                }
                assert_eq!(recv.read_to_end(upload.len()).await?, upload);
                if !server_first {
                    send.write_all(&download).await?;
                    send.finish()?;
                }
                connection.closed().await;
                Ok::<_, anyhow::Error>(())
            };
            let app = async {
                let mut stream = connector.connect(&target, &dialer, &resolver).await?;
                let mut bytes = Vec::new();
                if server_first {
                    stream.read_to_end(&mut bytes).await?;
                }
                stream.write_all(&upload).await?;
                stream.shutdown().await?;
                if !server_first {
                    stream.read_to_end(&mut bytes).await?;
                }
                assert_eq!(bytes, download);
                Ok::<_, anyhow::Error>(())
            };
            timeout(Duration::from_secs(10), async {
                tokio::try_join!(peer, app)
            })
            .await??;
        }
        Ok(())
    }
    fn v4_fixture() -> Value {
        json!({
            "name": "local", "type": "tuic", "server": "proxy.test", "port": 443,
            "token": "abc", "sni": "certificate.test",
        })
    }

    #[test]
    fn rejects_empty_mixed_and_mismatched_tuic_credentials() -> Result<()> {
        assert!(matches!(
            Connector::from_node(&serde_json::from_value(v4_fixture())?)?,
            Connector::Tuic(_)
        ));
        for (mut data, field, value) in [
            (v4_fixture(), "token", json!("")),
            (v4_fixture(), "token", Value::Null),
            (v4_fixture(), "uuid", json!(ID)),
            (v4_fixture(), "password", json!("unexpected")),
            (v4_fixture(), "version", json!(5)),
            (v4_fixture(), "port-hopping", json!("443,445")),
            (fixture(), "token", json!("mixed")),
            (fixture(), "version", json!(4)),
        ] {
            data[field] = value;
            assert!(
                Connector::from_node(&serde_json::from_value(data)?).is_err(),
                "{field}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn v4_authenticates_and_requires_a_positive_connect_response() -> Result<()> {
        let (server, roots) = server()?;
        let resolver = Resolver(server.local_addr()?);
        let dialer = Arc::new(TransportDialer::system()?);
        let node = serde_json::from_value(v4_fixture())?;
        let connector = Connector::Tuic(Client::with_roots(&node, roots)?);
        let target = Destination::new("target.test", 443)?;
        for (reply, accepted) in [
            (&b"\x04\xff\x00data"[..], true),
            (&b"\x04\xff\xff"[..], false),
            (&b"\x04\xff\x01"[..], false),
            (&b"\x05\xff\x00"[..], false),
            (&b"\x04\x00\x00"[..], false),
            (&b"\x04\xff"[..], false),
        ] {
            let peer = async {
                let connection = server.accept().await.unwrap().await?;
                let auth = connection.accept_uni().await?.read_to_end(34).await?;
                let hash = blake3::Hash::from_hex(
                    "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85",
                )?;
                assert_eq!(auth[..2], [4, 0]);
                assert_eq!(&auth[2..], hash.as_bytes());
                let (mut send, mut recv) = connection.accept_bi().await?;
                let expected = b"\x04\x01\x00\x0btarget.test\x01\xbb";
                let mut header = [0; 17];
                recv.read_exact(&mut header).await?;
                assert_eq!(&header, expected);
                send.write_all(reply).await?;
                send.finish()?;
                if accepted {
                    assert_eq!(recv.read_to_end(4).await?, b"ping");
                }
                connection.closed().await;
                Ok::<_, anyhow::Error>(())
            };
            let app = async {
                let result = connector.connect(&target, &dialer, &resolver).await;
                if accepted {
                    let mut stream = result?;
                    let mut data = Vec::new();
                    stream.read_to_end(&mut data).await?;
                    assert_eq!(data, b"data");
                    stream.write_all(b"ping").await?;
                    stream.shutdown().await?;
                } else {
                    assert!(result.is_err(), "accepted {reply:?}");
                }
                Ok::<_, anyhow::Error>(())
            };
            timeout(Duration::from_secs(10), async {
                tokio::try_join!(peer, app)
            })
            .await??;
        }
        Ok(())
    }
}
