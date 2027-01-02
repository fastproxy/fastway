use std::{io, sync::Arc, time::Duration};

use super::*;
use crate::{egress::configure, outbound::quic::test_server};
use quinn::rustls;
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::timeout,
};
use xray_proxy::hysteria::{decode_udp_message, encode_udp_message};
use xray_transport::{SocketHandle, SocketProtector, TlsConnector, TransportDialer};

const LIMIT: Duration = Duration::from_secs(6);
const ID: &str = "00112233-4455-4677-8899-aabbccddeeff";

fn node(kind: &str, port: u16) -> Node {
    serde_json::from_value(json!({
        "name":"local", "type":kind, "server":"127.0.0.1", "port":port,
    }))
    .unwrap()
}

async fn request(node: &Node, egress: &Egress) -> Result<()> {
    let target = Destination::new("service.test", 53)?;
    let flow = open(Some(node), &target, egress).await?;
    flow.send(b"ping").await?;
    assert_eq!(flow.recv().await?, b"pong"[..]);
    Ok(())
}

#[tokio::test]
async fn direct_ignores_foreign_peers_and_preserves_empty_packets() -> Result<()> {
    let server = UdpSocket::bind("127.0.0.1:0").await?;
    let stranger = UdpSocket::bind("127.0.0.1:0").await?;
    let target = Destination::new("127.0.0.1", server.local_addr()?.port())?;
    let flow = open(None, &target, &configure(None)?).await?;
    timeout(LIMIT, async {
        for datagram in [&b"first"[..], b"", b"third"] {
            flow.send(datagram).await?;
            let mut pkt = [0; 32];
            let (len, client) = server.recv_from(&mut pkt).await?;
            assert_eq!(&pkt[..len], datagram);
            stranger.send_to(b"stray", client).await?;
            server.send_to(datagram, client).await?;
            assert_eq!(flow.recv().await?, datagram);
        }
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[tokio::test]
async fn receive_limits_and_packet_contents_survive_socket_interleaving() -> Result<()> {
    let sender = UdpSocket::bind("127.0.0.1:0").await?;
    let first = UdpSocket::bind("127.0.0.1:0").await?;
    let second = UdpSocket::bind("127.0.0.1:0").await?;
    timeout(LIMIT, async {
        sender.send_to(&[7; 4096], first.local_addr()?).await?;
        let (original, peer) = receive_packet(&first, 4096).await?;
        assert_eq!(peer, sender.local_addr()?);
        for payload in [&b"12345"[..], b"", b"abc"] {
            sender.send_to(payload, second.local_addr()?).await?;
            let (packet, peer) = receive_packet(&second, 4).await?;
            assert_eq!(peer, sender.local_addr()?);
            assert_eq!(&*packet, &payload[..payload.len().min(4)]);
        }
        assert_eq!(&*original, &[7; 4096]);
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

struct Deny;
impl SocketProtector for Deny {
    fn protect(&self, _: SocketHandle) -> io::Result<()> {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}

#[test]
fn paired_wireguard_respects_native_udp_options_without_enabling_generic_udp() {
    let mut paired = node("fastway-mtls", 443);
    assert!(!allows_wireguard(&paired));
    paired.network = Some("h2".into());
    assert!(allows_wireguard(&paired));
    assert!(!supported(&paired));
    paired.udp = Some(false);
    assert!(!allows_wireguard(&paired));
    paired.udp = Some(true);
    paired.udp_over_tcp = Some(true);
    assert!(!allows_wireguard(&paired));
    paired.udp_over_tcp = None;
    paired.packet_encoding = Some("xudp".into());
    assert!(!allows_wireguard(&paired));
    paired.packet_encoding = Some("none".into());
    assert!(allows_wireguard(&paired));
    paired.packet_addr = Some(true);
    assert!(!allows_wireguard(&paired));
}

#[tokio::test]
async fn no_unprotected_egress_or_unsupported_udp() -> Result<()> {
    let mut egress = configure(None)?;
    egress.dialer = Arc::new(TransportDialer::system()?.with_socket_protector(Arc::new(Deny)));
    let target = Destination::new("127.0.0.1", 9001)?;
    assert!(open(None, &target, &egress).await.is_err());
    for kind in [
        "socks5",
        "ss",
        "tuic",
        "hysteria2",
        "vless",
        "trojan",
        "vmess",
    ] {
        let mut node = node(kind, 9002);
        if matches!(kind, "tuic" | "vless" | "vmess") {
            node.uuid = Some(ID.into());
        }
        if matches!(kind, "tuic" | "hysteria2" | "trojan" | "ss") {
            node.password = Some("local".into());
        }
        if kind == "ss" {
            node.cipher = Some("aes-128-gcm".into());
        }
        assert!(supported(&node));
        assert!(
            timeout(LIMIT, open(Some(&node), &target, &egress))
                .await?
                .is_err()
        );
        node.udp = Some(false);
        assert!(!supported(&node));
    }
    for kind in ["fastway-mtls", "http", "https", "socks4", "ssh", "ssr"] {
        assert!(!supported(&node(kind, 9002)));
    }
    let mut socks = node("socks5", 9002);
    socks.tls = true;
    assert!(!supported(&socks));
    Ok(())
}

#[tokio::test]
async fn authenticated_socks_uses_remote_dns_and_only_its_relay_until_control_closes() -> Result<()>
{
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let relay = UdpSocket::bind("127.0.0.1:0").await?;
    let mut node = node("socks5", server.local_addr()?.port());
    node.username = Some("user".to_owned());
    node.password = Some("pass".to_owned());
    let peer = async {
        let (mut control, _) = server.accept().await?;
        let mut greeting = [0; 3];
        control.read_exact(&mut greeting).await?;
        assert_eq!(greeting, [5, 1, 2]);
        control.write_all(&[5, 2]).await?;
        let mut auth = [0; 11];
        control.read_exact(&mut auth).await?;
        assert_eq!(&auth, b"\x01\x04user\x04pass");
        control.write_all(&[1, 0]).await?;
        let mut request = [0; 10];
        control.read_exact(&mut request).await?;
        assert_eq!(&request[..4], &[5, 3, 0, 1]);
        let mut reply = [5, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        reply[8..].copy_from_slice(&relay.local_addr()?.port().to_be_bytes());
        control.write_all(&reply).await?;
        let mut buf = [0; 128];
        let (len, from) = relay.recv_from(&mut buf).await?;
        assert_eq!(from.port().to_be_bytes(), request[8..]);
        assert_eq!(&buf[..len], b"\0\0\0\x03\x0cservice.test\0\x35ping");
        let stranger = UdpSocket::bind("127.0.0.1:0").await?;
        stranger
            .send_to(b"\0\0\0\x01\xc0\0\x02\x01\0\x35stray", from)
            .await?;
        relay
            .send_to(b"\0\x01\0\x01\xc0\0\x02\x01\0\x35reserved", from)
            .await?;
        relay
            .send_to(b"\0\0\x01\x01\xc0\0\x02\x01\0\x35fragment", from)
            .await?;
        relay
            .send_to(b"\0\0\0\x01\xc0\0\x02\x01\0\x36wrong-port", from)
            .await?;
        relay
            .send_to(b"\0\0\0\x01\xc0\0\x02\x01\0\x35pong", from)
            .await?;
        let (len, _) = relay.recv_from(&mut buf).await?;
        assert!(buf[..len].ends_with(b"again"));
        Ok::<_, anyhow::Error>(())
    };
    let client = async {
        let target = Destination::new("service.test", 53)?;
        let flow = open(Some(&node), &target, &configure(None)?).await?;
        flow.send(b"ping").await?;
        assert_eq!(flow.recv().await?, b"pong"[..]);
        flow.send(b"again").await?;
        assert!(flow.recv().await.is_err());
        assert!(flow.send(b"closed").await.is_err());
        Ok(())
    };
    timeout(LIMIT, async { tokio::try_join!(peer, client) }).await??;
    Ok(())
}

#[tokio::test]
async fn socks_rejects_auth_downgrade_and_relay_redirection() -> Result<()> {
    for downgrade in [true, false] {
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let mut node = node("socks5", server.local_addr()?.port());
        if downgrade {
            node.username = Some("user".into());
            node.password = Some("pass".into());
        }
        let peer = async {
            let (mut stream, _) = server.accept().await?;
            let mut buf = [0; 10];
            stream.read_exact(&mut buf[..3]).await?;
            stream.write_all(&[5, 0]).await?;
            if !downgrade {
                stream.read_exact(&mut buf).await?;
                stream.write_all(&[5, 0, 0, 1, 127, 0, 0, 2, 0, 53]).await?;
            }
            assert_eq!(stream.read(&mut buf).await?, 0);
            Ok::<_, anyhow::Error>(())
        };
        let client = async {
            let target = Destination::new("service.test", 53)?;
            assert!(open(Some(&node), &target, &configure(None)?).await.is_err());
            Ok(())
        };
        timeout(LIMIT, async { tokio::try_join!(peer, client) }).await??;
    }
    Ok(())
}

#[tokio::test]
async fn shadowsocks_authenticates_datagrams_before_accepting_a_reply() -> Result<()> {
    let socket = UdpSocket::bind("127.0.0.1:0").await?;
    let mut node = node("ss", socket.local_addr()?.port());
    node.cipher = Some("aes-128-gcm".into());
    node.password = Some("local".into());
    let peer = async {
        let mut session =
            shadowsocks::UdpSession::new(&shadowsocks::Method::new("aes-128-gcm", "local")?)?;
        let mut buf = [0; 512];
        let (len, client) = socket.recv_from(&mut buf).await?;
        let (target, data) = session.decode(&buf[..len])?;
        assert_eq!(target.addr, TargetAddr::Domain("service.test".into()));
        assert_eq!(data, b"ping");
        let mut corrupt = session.encode(&target, b"invalid")?;
        corrupt[0] ^= 1;
        socket.send_to(&corrupt, client).await?;
        socket
            .send_to(&session.encode(&target, b"pong")?, client)
            .await?;
        Ok::<_, anyhow::Error>(())
    };
    let egress = configure(None)?;
    timeout(LIMIT, async {
        tokio::try_join!(peer, request(&node, &egress))
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn vless_carries_dns_and_explicit_xudp_over_a_single_stream() -> Result<()> {
    for xudp in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let mut node = node("vless", listener.local_addr()?.port());
        node.uuid = Some(ID.into());
        node.xudp = xudp.then_some(true);
        let peer = async {
            let (mut stream, _) = listener.accept().await?;
            let mut header = [0; 19];
            stream.read_exact(&mut header).await?;
            assert_eq!(&header[1..17], uuid::Uuid::parse_str(ID)?.as_bytes());
            assert_eq!(header[18], if xudp { 3 } else { 2 });
            if xudp {
                let mut metadata = vec![0; usize::from(stream.read_u16().await?)];
                stream.read_exact(&mut metadata).await?;
                assert_eq!(
                    &metadata[..metadata.len() - 8],
                    b"\0\0\x01\x01\x02\0\x35\x02\x0cservice.test"
                );
            } else {
                let mut addr = [0; 16];
                stream.read_exact(&mut addr).await?;
                assert_eq!(&addr, b"\0\x35\x02\x0cservice.test");
            }
            let mut packet = [0; 6];
            stream.read_exact(&mut packet).await?;
            assert_eq!(&packet, b"\0\x04ping");
            stream.write_all(&[0, 0]).await?;
            if xudp {
                stream.write_all(&[0, 4, 0, 0, 2, 1]).await?;
            }
            stream.write_all(b"\0\x04pong").await?;
            Ok::<_, anyhow::Error>(())
        };
        let egress = configure(None)?;
        timeout(LIMIT, async {
            tokio::try_join!(peer, request(&node, &egress))
        })
        .await??;
    }
    Ok(())
}

fn trusted(roots: Arc<rustls::RootCertStore>) -> Result<Egress> {
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])?
    .with_root_certificates(roots)
    .with_no_client_auth();
    let mut egress = configure(None)?;
    egress.dialer = Arc::new(TransportDialer::with_tls_connector(
        TlsConnector::with_pinned_client_config(Arc::new(tls)),
    ));
    Ok(egress)
}

#[tokio::test]
#[ignore = "Tests/Integration/verify_udp_interop.py --tls supplies temporary loopback peers"]
async fn udp_interop_with_local_certificates() -> Result<()> {
    use std::{env, fs, path::PathBuf};
    let root = PathBuf::from(env::var("FASTWAY_TEST_UDP_DIR")?);
    let mut store = rustls::RootCertStore::empty();
    store.add(rustls::pki_types::CertificateDer::from(fs::read(
        root.join("identity.der"),
    )?))?;
    let roots = Arc::new(store);
    let egress = trusted(roots.clone())?;
    let nodes: Vec<Node> = serde_json::from_slice(&fs::read(root.join("nodes.json"))?)?;
    ensure!(!nodes.is_empty(), "expected local UDP nodes");
    for node in nodes {
        assert_eq!(node.server, "127.0.0.1");
        assert_eq!(node.servername.as_deref(), Some("certificate.test"));
        assert!(supported(&node) && !node.skip_cert_verify);
        eprintln!("UDP loopback peer {}", node.name);
        timeout(LIMIT, async {
            let echo = UdpSocket::bind("127.0.0.1:0").await?;
            let target = Destination::new("127.0.0.1", echo.local_addr()?.port())?;
            let flow = if node.kind == "tuic" {
                let mut packet = target.xray_target();
                packet.network = Network::Udp;
                tuic::open(roots.clone(), &node, &target, packet, &egress).await?
            } else {
                open(Some(&node), &target, &egress).await?
            };
            let mut buf = [0; 8192];
            for size in [32, 900, 127, 1000, 512, 1200, 1400, 1600, 4096] {
                if size > 1000 && node.token.is_some() {
                    continue;
                }
                let data = vec![size as u8; size];
                flow.send(&data).await?;
                let (n, from) = timeout(Duration::from_secs(2), echo.recv_from(&mut buf))
                    .await
                    .with_context(|| format!("{size}-byte request lost"))??;
                assert_eq!(&buf[..n], data.as_slice());
                let reply = vec![(!size) as u8; size];
                echo.send_to(&reply, from).await?;
                let answer = timeout(Duration::from_secs(2), flow.recv())
                    .await
                    .with_context(|| format!("{size}-byte response lost"))??;
                assert_eq!(&answer[..], reply.as_slice());
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
    }
    Ok(())
}

#[tokio::test]
async fn hysteria2_requires_udp_permission_and_valid_source_on_verified_quic() -> Result<()> {
    for enabled in [false, true] {
        let (endpoint, roots) = test_server(&[b"h3"])?;
        let base = UdpSocket::bind("127.0.0.1:0").await?;
        let mut node = node("hysteria2", base.local_addr()?.port());
        node.ports = Some(endpoint.local_addr()?.port().to_string());
        node.password = Some("local".into());
        node.servername = Some("certificate.test".into());
        let peer = async {
            let conn = endpoint.accept().await.unwrap().await?;
            let mut server =
                h3::server::Connection::<_, Bytes>::new(h3_quinn::Connection::new(conn.clone()))
                    .await?;
            let (req, mut response) = server.accept().await?.unwrap().resolve_request().await?;
            assert_eq!(req.headers()["hysteria-auth"], "local");
            response
                .send_response(
                    http::Response::builder()
                        .status(233)
                        .header("hysteria-udp", enabled.to_string())
                        .header("hysteria-cc-rx", "0")
                        .body(())?,
                )
                .await?;
            response.finish().await?;
            if enabled {
                let wire = conn.read_datagram().await?;
                let mut packet = decode_udp_message(&wire)?;
                assert_eq!(packet.address, "service.test:53");
                assert_eq!(packet.payload, b"ping");
                packet.address = "192.0.2.1:54";
                packet.payload = b"invalid";
                conn.send_datagram(encode_udp_message(&packet)?.into())?;
                packet.address = "192.0.2.1:53";
                packet.packet_id = packet.packet_id.wrapping_add(1);
                packet.payload = b"pong";
                conn.send_datagram(encode_udp_message(&packet)?.into())?;
            } else {
                assert!(conn.read_datagram().await.is_err());
            }
            conn.closed().await;
            Ok::<_, anyhow::Error>(())
        };
        let client = async {
            let egress = trusted(roots)?;
            if enabled {
                request(&node, &egress).await?;
            } else {
                assert!(
                    open(Some(&node), &Destination::new("service.test", 53)?, &egress)
                        .await
                        .is_err()
                );
            }
            Ok(())
        };
        timeout(LIMIT, async { tokio::try_join!(peer, client) }).await??;
    }
    Ok(())
}

#[tokio::test]
async fn trojan_authenticates_over_tls_and_filters_coalesced_replies() -> Result<()> {
    use sha2::{Digest, Sha224};
    let identity = rcgen::generate_simple_self_signed(vec!["certificate.test".into()])?;
    let cert = identity.cert.der().clone();
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(identity.signing_key.serialize_der());
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.clone())?;
    let tls = ::rustls::ServerConfig::builder_with_provider(Arc::new(
        ::rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&::rustls::version::TLS13])?
    .with_no_client_auth()
    .with_single_cert(vec![cert], key.into())?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mut node = node("trojan", listener.local_addr()?.port());
    node.servername = Some("certificate.test".into());
    node.password = Some("local".into());
    let peer = async {
        let (socket, _) = listener.accept().await?;
        let mut stream = tokio_rustls::TlsAcceptor::from(Arc::new(tls))
            .accept(socket)
            .await?;
        let hash = format!("{:x}", Sha224::digest(b"local"));
        let expected = format!(
            "{hash}\r\n\x03\x03\x0cservice.test\0\x35\r\n\x03\x0cservice.test\0\x35\0\x04\r\nping"
        );
        let mut request = vec![0; expected.len()];
        stream.read_exact(&mut request).await?;
        assert_eq!(request, expected.as_bytes());
        stream
            .write_all(
                b"\x01\xc0\0\x02\x01\0\x34\0\x03\r\nbad\x01\xc0\0\x02\x01\0\x35\0\x04\r\npong",
            )
            .await?;
        stream.shutdown().await?;
        Ok::<_, anyhow::Error>(())
    };
    let egress = trusted(Arc::new(roots))?;
    timeout(LIMIT, async {
        tokio::try_join!(peer, request(&node, &egress))
    })
    .await??;
    Ok(())
}
