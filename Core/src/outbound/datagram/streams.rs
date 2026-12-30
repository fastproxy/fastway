use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf},
    sync::Mutex as AsyncMutex,
};
use xray_core_rs::{TcpOutbound, VlessUdpFraming, open_vless_udp_stream_with_resolver_and_dialer};
use xray_proxy::{trojan, vless, vmess};
use xray_transport::{
    ConnectorConfig, TlsClientConfig,
    stream::{HttpUpgradeConfig, TransportLayer, WebSocketConfig},
};

use super::*;
use crate::outbound::{BoxStream, node_definition, xray_config, xray_outbound};

enum Framing {
    Vless,
    Xudp,
    Trojan,
    Vmess,
}

struct Reader {
    stream: ReadHalf<BoxStream>,
    vless: vless::UdpResponseReader,
    buffered: BytesMut,
}

struct Writer {
    stream: WriteHalf<BoxStream>,
    first: bool,
}

struct Stream {
    reader: AsyncMutex<Reader>,
    writer: AsyncMutex<Option<Writer>>,
    target: Target,
    framing: Framing,
}

pub(super) async fn open(
    node: &Node,
    server: &Destination,
    target: Target,
    egress: &Egress,
) -> Result<Box<dyn Datagram>> {
    let encoding = node
        .xudp
        .or_else(|| node.packet_encoding.as_deref().map(|s| s == "xudp"));
    let (stream, framing): (BoxStream, _) = match node.kind.as_str() {
        "vless" => {
            let TcpOutbound::Vless(outbound) = xray_outbound(node_definition(node)?)? else {
                bail!("invalid VLESS outbound");
            };
            if let Some(xudp) = encoding
                && node.flow.as_deref().is_none_or(str::is_empty)
                && matches!(node.encryption.as_deref(), None | Some("none"))
            {
                let request = vless::VlessRequest {
                    user_id: node.uuid.as_deref().context("missing UUID")?.parse()?,
                    command: if xudp {
                        vless::VlessCommand::Mux
                    } else {
                        vless::VlessCommand::Udp
                    },
                    target: target.clone(),
                    flow: None,
                };
                let header = vless::encode_request_header(&request)?;
                let mut stream = dial(
                    server,
                    egress,
                    outbound.transport(),
                    outbound.transport_layer(),
                )
                .await?;
                stream.write_all(&header).await?;
                (
                    Box::new(vless::VlessResponseStream::new(stream)),
                    if xudp { Framing::Xudp } else { Framing::Vless },
                )
            } else {
                // The library enforces the Vision UDP/443 policy and handles
                // Reality, encryption and the negotiated response framing.
                let (stream, framing) = open_vless_udp_stream_with_resolver_and_dialer(
                    &outbound,
                    &target,
                    egress.resolver.as_ref(),
                    &egress.dialer,
                )
                .await?;
                let xudp = matches!(framing, VlessUdpFraming::Xudp);
                ensure!(
                    encoding.is_none_or(|requested| requested == xudp),
                    "incompatible UDP encoding"
                );
                (
                    Box::new(stream),
                    if xudp { Framing::Xudp } else { Framing::Vless },
                )
            }
        }
        "trojan" => {
            let auth =
                trojan::TrojanAuth::new(node.password.as_deref().context("missing password")?)?;
            let header = trojan::encode_request_header(&auth, &target)?;
            let mut stream = carrier(node, server, egress).await?;
            stream.write_all(header.as_bytes()).await?;
            (Box::new(stream), Framing::Trojan)
        }
        "vmess" => {
            let id = uuid::Uuid::parse_str(node.uuid.as_deref().context("missing UUID")?)?;
            let cipher = vmess::Cipher::parse(node.cipher.as_deref().unwrap_or("auto"))?;
            let account = vmess::Account::new(id.as_bytes(), cipher, Default::default());
            let stream = carrier(node, server, egress).await?;
            if encoding == Some(true) {
                (
                    Box::new(vmess::ClientStream::new_mux(stream, &account)?),
                    Framing::Xudp,
                )
            } else {
                (
                    Box::new(vmess::ClientStream::new(stream, &account, &target)?),
                    Framing::Vmess,
                )
            }
        }
        _ => bail!("unexpected UDP carrier"),
    };
    let (reader, writer) = tokio::io::split(stream);
    Ok(Box::new(Stream {
        reader: AsyncMutex::new(Reader {
            stream: reader,
            vless: Default::default(),
            buffered: BytesMut::new(),
        }),
        writer: AsyncMutex::new(Some(Writer {
            stream: writer,
            first: true,
        })),
        target,
        framing,
    }))
}

async fn dial(
    server: &Destination,
    egress: &Egress,
    security: &ConnectorConfig,
    transport: &TransportLayer,
) -> Result<xray_transport::BoxedTransportStream> {
    let candidates = match server.ip {
        Some(ip) => vec![SocketAddr::new(ip, server.port)],
        None => egress
            .resolver
            .resolve_all(&server.host, server.port)
            .await?
            .socket_addrs()
            .to_vec(),
    };
    Ok(egress
        .dialer
        .connect_stream(
            security,
            transport,
            &server.xray_target(),
            &candidates,
            None,
        )
        .await?)
}

async fn carrier(
    node: &Node,
    server: &Destination,
    egress: &Egress,
) -> Result<xray_transport::BoxedTransportStream> {
    use xray_config::{StreamSecurity, StreamTransport};
    let parsed = xray_config(node_definition(node)?)?;
    let settings = &parsed.outbounds[0].stream;
    let host = node.servername.as_ref().unwrap_or(&server.host);
    let security = match &settings.security {
        StreamSecurity::None if node.kind == "vmess" && !node.tls => ConnectorConfig::Tcp,
        StreamSecurity::Tls(tls) if !tls.allow_insecure => ConnectorConfig::Tls(TlsClientConfig {
            server_name: host.clone(),
            allow_insecure: false,
            alpn: tls.alpn.clone(),
            fingerprint: tls.fingerprint.clone(),
            pinned_peer_cert_sha256: tls.pinned_peer_cert_sha256.clone(),
            verify_peer_cert_by_name: tls.verify_peer_cert_by_name.clone(),
        }),
        _ => bail!("unsupported UDP security"),
    };
    let transport = match &settings.transport {
        StreamTransport::Raw if raw_tcp(node) => TransportLayer::Raw,
        StreamTransport::WebSocket(ws) => TransportLayer::WebSocket(WebSocketConfig {
            path: ws.path.clone(),
            host: ws.host.as_ref().unwrap_or(host).clone(),
            headers: ws.headers.clone(),
            early_data_bytes: ws.early_data_bytes,
            heartbeat_period_secs: ws.heartbeat_period_secs,
        }),
        StreamTransport::HttpUpgrade(http) => TransportLayer::HttpUpgrade(HttpUpgradeConfig {
            path: http.path.clone(),
            host: http.host.as_ref().unwrap_or(host).clone(),
            headers: http.headers.clone(),
        }),
        _ => bail!("unsupported UDP transport"),
    };
    dial(server, egress, &security, &transport).await
}

#[async_trait]
impl Datagram for Stream {
    async fn send(&self, payload: &[u8]) -> Result<()> {
        let mut owner = self.writer.lock().await;
        let first = owner.as_ref().context("UDP writer closed")?.first;
        let framed;
        let data = match self.framing {
            Framing::Vmess => {
                ensure!(
                    !payload.is_empty() && payload.len() <= vmess::MAX_DATAGRAM_PAYLOAD,
                    "invalid VMess datagram"
                );
                payload
            }
            Framing::Vless => {
                framed = vless::encode_udp_packet(payload)?;
                &framed[..]
            }
            Framing::Xudp => {
                ensure!(!payload.is_empty(), "empty XUDP datagram");
                framed = if first {
                    vless::encode_xudp_new_packet(&self.target, payload, rand::random())?
                } else {
                    vless::encode_xudp_keep_packet(Some(&self.target), payload)?
                };
                &framed[..]
            }
            Framing::Trojan => {
                framed = trojan::encode_udp_packet(&trojan::UdpPacket {
                    target: self.target.clone(),
                    payload,
                })?;
                &framed[..]
            }
        };
        let mut writer = owner.take().unwrap();
        writer.stream.write_all(data).await?;
        writer.stream.flush().await?;
        writer.first = false;
        *owner = Some(writer);
        Ok(())
    }

    async fn recv(&self) -> Result<Bytes> {
        let mut reader = self.reader.lock().await;
        let Reader {
            stream,
            vless,
            buffered,
        } = &mut *reader;
        loop {
            match self.framing {
                Framing::Vmess => {
                    let mut data = BytesMut::with_capacity(65536);
                    ensure!(stream.read_buf(&mut data).await? != 0, "VMess closed");
                    return Ok(data.freeze());
                }
                Framing::Vless => return Ok(vless.read_udp_packet(stream).await?),
                Framing::Xudp => {
                    let packet = vless.read_xudp_packet(stream).await?;
                    if packet
                        .source
                        .as_ref()
                        .is_none_or(|source| accepts(&self.target, source))
                    {
                        return Ok(packet.payload);
                    }
                }
                Framing::Trojan => match trojan::decode_udp_packet(buffered) {
                    Ok((packet, used)) => {
                        let valid = accepts(&self.target, &packet.target);
                        let start = used - packet.payload.len();
                        let wire = buffered.split_to(used);
                        if valid {
                            return Ok(wire.freeze().slice(start..));
                        }
                    }
                    Err(trojan::WireError::Incomplete) => {
                        let left = trojan::MAX_UDP_FRAME_LENGTH - buffered.len();
                        ensure!(left > 0, "oversized Trojan frame");
                        buffered.reserve(left.min(4096));
                        ensure!(
                            stream.take(left as u64).read_buf(buffered).await? > 0,
                            "Trojan closed"
                        );
                    }
                    Err(error) => return Err(error.into()),
                },
            }
        }
    }
}
