#[path = "../../../Shared/snell.rs"]
mod wire;

use std::{future::ready, io, sync::Arc, time::Duration};

use anyhow::{Context, Result, ensure};
use bytes::BytesMut;
use futures_util::{StreamExt, TryStreamExt, stream};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use tokio_util::{
    codec::{FramedRead, FramedWrite},
    io::{SinkWriter, StreamReader},
};

use super::{BoxStream, Destination, Node, simple_obfs};
use wire::{Direction, Format, Records, invalid, random};

enum Reply {
    OnFirstRead,
    BeforeForwarding,
}

pub struct Client {
    format: Format,
    psk: Arc<str>,
    command: u8,
    obfs: Option<simple_obfs::Mode>,
}

impl Client {
    pub(super) fn new(node: &Node) -> Result<Self> {
        let format = node
            .version
            .and_then(Format::from_version)
            .context("unsupported Snell version")?;
        let psk = node
            .psk
            .as_ref()
            .filter(|psk| !psk.trim().is_empty() && psk.len() <= 4096)
            .context("invalid Snell PSK")?;
        ensure!(
            !node.tls
                && node.reality_opts.is_none()
                && node.obfs.is_none()
                && node.obfs_param.is_none()
                && node.reuse != Some(true),
            "unsupported Snell transport options"
        );
        let obfs = node
            .obfs_opts
            .as_deref()
            .map(|opts| simple_obfs::Mode::new(node, opts))
            .transpose()?;
        ensure!(
            !matches!(
                (&format, &obfs),
                (Format::V4And5, Some(simple_obfs::Mode::Tls { .. }))
            ),
            "unsupported Snell TLS obfuscation"
        );
        Ok(Self {
            format,
            command: if node.version == Some(2) { 5 } else { 1 },
            obfs,
            psk: Arc::from(psk.as_str()),
        })
    }

    pub(super) async fn connect(
        &self,
        socket: TcpStream,
        target: &Destination,
    ) -> Result<BoxStream> {
        let socket: BoxStream = match &self.obfs {
            Some(mode) => mode.wrap(socket),
            None => Box::new(socket),
        };
        self.connect_stream(socket, target, Reply::OnFirstRead)
            .await
    }

    pub(super) async fn private(
        socket: BoxStream,
        target: &Destination,
        psk: String,
    ) -> Result<BoxStream> {
        Self {
            format: Format::PAIRED,
            psk: Arc::from(psk),
            command: 1,
            obfs: None,
        }
        .connect_stream(socket, target, Reply::BeforeForwarding)
        .await
    }

    async fn connect_stream(
        &self,
        mut socket: BoxStream,
        target: &Destination,
        acknowledgment: Reply,
    ) -> Result<BoxStream> {
        let mut salt = [0; 16];
        random(&mut salt)?;
        let mut tx = Direction::new(self.format, &self.psk, &salt)?;
        let mut request = vec![1, self.command, 0, u8::try_from(target.host.len())?];
        request.extend_from_slice(target.host.as_bytes());
        request.extend_from_slice(&target.port.to_be_bytes());
        let mut wire = BytesMut::from(&salt[..]);
        tx.frame(&request, &mut wire)?;
        socket.write_all(&wire).await?;
        socket.flush().await?;

        // Peers can defer CONNECT status until the target sends its first bytes.
        let (mut input, output) = tokio::io::split(socket);
        let writer = SinkWriter::new(FramedWrite::new(output, tx));
        let psk = self.psk.clone();
        let format = self.format;
        let reply = stream::once(async move {
            tokio::time::timeout(Duration::from_secs(30), async {
                let mut reply_salt = [0; 16];
                input.read_exact(&mut reply_salt).await?;
                if salt == reply_salt {
                    return Err(invalid());
                }
                let rx = Direction::new(format, &psk, &reply_salt)?;
                let mut frames = FramedRead::new(input, Records { rx, body: None });
                let first = frames.try_next().await?.ok_or_else(invalid)?;
                if first.first() != Some(&0) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Snell CONNECT denied",
                    ));
                }
                let data = frames
                    .take_while(|record| ready(!matches!(record, Ok(data) if data.is_empty())));
                Ok(stream::iter([Ok(first.slice(1..))]).chain(data))
            })
            .await?
        })
        .try_flatten();
        let mut reply = Box::pin(reply);
        if matches!(acknowledgment, Reply::BeforeForwarding) {
            ensure!(
                reply.try_next().await?.is_some_and(|data| data.is_empty()),
                "invalid private Snell reply"
            );
        }
        let reader = StreamReader::new(reply);
        Ok(Box::new(tokio::io::join(reader, writer)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbound::Connector;
    use serde_json::json;
    use xray_transport::{SystemDnsResolver, TransportDialer};

    fn fixture(port: u16, version: u8) -> serde_json::Value {
        json!({
            "name":"test","server":"127.0.0.1","port":port,"type":"snell",
            "psk":"fastway-loopback-sn","version":version
        })
    }

    #[test]
    fn snell_requires_explicit_supported_settings() {
        for change in [
            json!({"psk":null}),
            json!({"psk":""}),
            json!({"version":null}),
            json!({"version":0}),
            json!({"version":6}),
            json!({"network":"ws"}),
            json!({"tls":true}),
            json!({"obfs":"tls"}),
            json!({"reuse":true}),
            json!({"obfs-opts":{"mode":"tls"}}),
        ] {
            let mut candidate = fixture(1234, 4);
            candidate
                .as_object_mut()
                .unwrap()
                .extend(change.as_object().unwrap().clone());
            let candidate = serde_json::from_value::<Node>(candidate).unwrap();
            assert!(Connector::from_node(&candidate).is_err(), "{change}");
        }
    }

    // Independently encoded with Go's crypto/cipher and x/crypto/argon2.
    // Each reply carries a success byte and the first two target bytes.
    const SALT: &[u8; 16] = b"fake-reply-salt!";
    const V3: &[u8] = &[
        84, 120, 189, 178, 166, 203, 17, 31, 116, 28, 186, 163, 117, 129, 217, 160, 55, 32, 53,
        126, 8, 94, 215, 241, 240, 132, 163, 154, 92, 247, 218, 43, 130, 57, 25, 34, 112,
    ];
    const V4: &[u8] = &[
        80, 123, 47, 134, 117, 96, 49, 48, 138, 207, 112, 113, 167, 206, 27, 59, 184, 167, 131, 56,
        3, 146, 246, 53, 1, 8, 3, 215, 0, 126, 2, 94, 4, 241, 240, 132, 163, 154, 92, 247, 218, 43,
        130, 57, 25, 34, 112,
    ];

    #[tokio::test]
    async fn snell_connect_and_multiframe_transfer() -> Result<()> {
        use tokio::net::TcpListener;

        for (version, status) in [(2, V3), (3, V3), (4, V4), (5, V4)] {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let config: Node =
                serde_json::from_value(fixture(listener.local_addr()?.port(), version))?;
            let target = Destination::new("loop.test", 443)?;
            let data = (0..50_000).map(|n| n as u8).collect::<Vec<_>>();
            let peer = async {
                let (mut socket, _) = listener.accept().await?;
                let mut salt = [0; 16];
                socket.read_exact(&mut salt).await?;
                let format = if version <= 3 {
                    Format::V2And3
                } else {
                    Format::V4And5
                };
                let psk = config.psk.as_ref().unwrap();
                let rx = Direction::new(format, psk, &salt)?;
                let mut records = FramedRead::new(socket, Records { rx, body: None });
                let request = records.try_next().await?.unwrap();
                assert_eq!(request[0], 1);
                assert_eq!(request[1], if version == 2 { 5 } else { 1 });
                assert_eq!(&request[2..], b"\x00\x09loop.test\x01\xbb");
                let initial = records.try_next().await?.unwrap();
                assert_eq!(&initial[..], b"hello");
                records.get_mut().write_all(SALT).await?;
                for piece in status.chunks(3) {
                    records.get_mut().write_all(piece).await?;
                }
                let mut received = Vec::new();
                while let Some(bytes) = records.try_next().await? {
                    received.extend_from_slice(&bytes);
                }
                assert_eq!(received, data);
                Ok::<_, anyhow::Error>(())
            };
            let client = async {
                let dialer = Arc::new(TransportDialer::system()?);
                let mut stream = Connector::from_node(&config)?
                    .connect(&target, &dialer, &SystemDnsResolver)
                    .await?;
                stream.write_all(b"hello").await?;
                stream.flush().await?;
                let mut greeting = [0; 2];
                stream.read_exact(&mut greeting).await?;
                assert_eq!(&greeting, b"OK");
                stream.write_all(&data).await?;
                stream.shutdown().await?;
                Ok::<_, anyhow::Error>(())
            };
            tokio::time::timeout(std::time::Duration::from_secs(4), async {
                tokio::try_join!(client, peer)
            })
            .await??;
        }
        Ok(())
    }

    #[tokio::test]
    async fn private_snell_requires_a_verified_success_reply_before_returning() -> Result<()> {
        let client = Client::new(&serde_json::from_value(fixture(1234, 4))?)?;
        let target = Destination::new("echo.test", 443)?;
        for reply in [&[0][..], &[2, 1, 0], &[]] {
            let (socket, mut peer) = tokio::io::duplex(4096);
            let mut wire = BytesMut::from(&SALT[..]);
            Direction::new(Format::V4And5, &client.psk, SALT)?.frame(reply, &mut wire)?;
            peer.write_all(&wire).await?;
            peer.shutdown().await?;
            let result = client
                .connect_stream(Box::new(socket), &target, Reply::BeforeForwarding)
                .await;
            assert_eq!(result.is_ok(), reply == [0], "reply {reply:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn snell_rejects_corrupt_or_denied_connections() -> Result<()> {
        use tokio::net::TcpListener;
        let config: Node = serde_json::from_value(fixture(1234, 4))?;
        let client = Client::new(&config)?;
        let mut denied = BytesMut::new();
        Direction::new(Format::V4And5, config.psk.as_ref().unwrap(), SALT)?
            .frame(&[2, 1, 0], &mut denied)?;
        let mut oversized = BytesMut::new();
        Direction::new(Format::V4And5, config.psk.as_ref().unwrap(), SALT)?
            .seal(&[4, 0, 0, 0, 0, 0xff, 0xff], &mut oversized)?;
        let mut bad_tag = V4.to_vec();
        *bad_tag.last_mut().unwrap() ^= 1;
        let mut bad_header = V4.to_vec();
        bad_header[0] ^= 1;
        for response in [
            &denied[..],
            &oversized,
            &bad_tag,
            &bad_header,
            &V4[..23],
            V3,
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let socket = TcpStream::connect(listener.local_addr()?).await?;
            let (mut peer, _) = listener.accept().await?;
            peer.write_all(SALT).await?;
            peer.write_all(response).await?;
            peer.shutdown().await?;
            let mut stream = client
                .connect(socket, &Destination::new("loop.test", 80)?)
                .await?;
            assert!(stream.read_u8().await.is_err());
        }
        Ok(())
    }
}
