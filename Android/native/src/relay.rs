use fastway_core::mobile::Engine;
use fastway_tunnel::{TcpRelay, UdpFlow, UdpRelay, wire::Header};
use std::{io, sync::Arc};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::UnixStream,
};

#[derive(Clone)]
pub(crate) struct Relay(pub Arc<Engine>);

impl TcpRelay for Relay {
    fn udp(self) -> Option<impl UdpRelay> {
        Some(self)
    }

    async fn relay(
        self,
        header: Header,
        stream: impl AsyncRead + AsyncWrite + Unpin + Send,
    ) -> io::Result<()> {
        self.0
            .tcp(header.local, header.remote, header.domain, stream)
            .await
            .map_err(io::Error::other)
    }
}

impl UdpRelay for Relay {
    async fn relay_udp(self, header: Header, flow: UdpFlow) -> io::Result<()> {
        let (device, core) = UnixStream::pair()?;
        tokio::select! {
            result = flow.forward(device) => result,
            result = self.0.udp(header.local, header.remote, header.domain, core) => result.map_err(io::Error::other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use etherparse::{PacketBuilder, PacketHeaders, TransportHeader};
    use fastway_core::mobile::command;
    use fastway_tunnel::{CancellationToken, MTU, run_packets_with};
    use std::time::Duration;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt, DuplexStream},
        net::{TcpListener, UdpSocket},
        time::timeout,
    };

    const LOCAL: [u8; 4] = [198, 19, 255, 254];

    async fn udp(peer: &mut DuplexStream, dst: [u8; 4], port: u16, data: &[u8]) {
        let mut bytes = Vec::new();
        PacketBuilder::ipv4(LOCAL, dst, 64)
            .udp(45000, port)
            .write(&mut bytes, data)
            .unwrap();
        peer.write_all(&bytes).await.unwrap();
    }

    async fn packet(peer: &mut DuplexStream) -> Vec<u8> {
        let mut bytes = vec![0; MTU as usize];
        peer.read_exact(&mut bytes[..4]).await.unwrap();
        let len = u16::from_be_bytes([bytes[2], bytes[3]]) as usize;
        peer.read_exact(&mut bytes[4..len]).await.unwrap();
        bytes.truncate(len);
        bytes
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn packets_follow_profile_rules_and_cancel_active_relays() {
        timeout(Duration::from_secs(5), async {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir(root.path().join("assets")).unwrap();
            let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let allowed = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let blocked = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let port = allowed.local_addr().unwrap().port();
            let denied_port = blocked.local_addr().unwrap().port();
            let profile = format!(
                "proxies: [{{name: local, type: http, server: 127.0.0.1, port: {}}}]\n\
                 proxy-groups: [{{name: Pick, type: select, proxies: [local]}}]\n\
                 rules: ['DOMAIN,tun.example,Pick', 'DST-PORT,{denied_port},REJECT', \
                 'IP-CIDR,127.0.0.0/8,DIRECT,no-resolve', 'MATCH,REJECT']",
                proxy.local_addr().unwrap().port()
            );
            let reply = command(root.path(), None, r#"{"op":"import"}"#, profile.as_bytes()).await;
            assert!(!reply.contains("\"error\""), "{reply}");
            let engine = Arc::new(Engine::start(root.path()).await.unwrap());
            let session = Arc::downgrade(&engine);
            let (device, mut peer) = tokio::io::duplex(4096);
            let stop = CancellationToken::new();
            let worker = tokio::spawn(run_packets_with(device, Relay(engine), stop.clone()));

            udp(&mut peer, [127, 0, 0, 1], denied_port, b"blocked").await;
            let mut buf = [0; 64];
            assert!(
                timeout(Duration::from_millis(100), blocked.recv(&mut buf))
                    .await
                    .is_err()
            );
            for payload in [b"hello".as_slice(), b"", b"again"] {
                udp(&mut peer, [127, 0, 0, 1], port, payload).await;
                let (n, source) = allowed.recv_from(&mut buf).await.unwrap();
                assert_eq!(&buf[..n], payload);
                allowed.send_to(payload, source).await.unwrap();
                let reply = packet(&mut peer).await;
                let packet = PacketHeaders::from_ip_slice(&reply).unwrap();
                assert_eq!(packet.payload.slice(), payload);
                let Some(TransportHeader::Udp(header)) = packet.transport else {
                    panic!("expected UDP")
                };
                assert_eq!((header.source_port, header.destination_port), (port, 45000));
            }

            let mut connection = tcp_via_proxy(&mut peer, proxy).await;
            stop.cancel();
            worker.await.unwrap().unwrap();
            assert_eq!(connection.read(&mut buf).await.unwrap(), 0);
            while session.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
            assert_eq!(
                blocked.try_recv(&mut buf).unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
        })
        .await
        .expect("packet relay did not stop");
    }

    async fn tcp_via_proxy(peer: &mut DuplexStream, proxy: TcpListener) -> tokio::net::TcpStream {
        let query = b"\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x03tun\x07example\x00\x00\x01\x00\x01";
        udp(peer, [198, 18, 0, 1], 53, query).await;
        let dns = packet(peer).await;
        let address = dns[dns.len() - 4..].try_into().unwrap();
        let frame = |seq| PacketBuilder::ipv4(LOCAL, address, 64).tcp(45555, 443, seq, 32768);
        let mut request = Vec::new();
        frame(42).syn().write(&mut request, &[]).unwrap();
        peer.write_all(&request).await.unwrap();
        let ack = packet(peer).await;
        let Some(TransportHeader::Tcp(ack)) = PacketHeaders::from_ip_slice(&ack).unwrap().transport
        else {
            panic!("expected TCP")
        };
        request.clear();
        frame(43)
            .ack(ack.sequence_number.wrapping_add(1))
            .psh()
            .write(&mut request, b"data")
            .unwrap();
        peer.write_all(&request).await.unwrap();
        let (mut connection, _) = proxy.accept().await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(connection.read_u8().await.unwrap());
        }
        assert!(head.starts_with(b"CONNECT tun.example:443 HTTP/1.1\r\n"));
        connection
            .write_all(b"HTTP/1.1 200 OK\r\n\r\n")
            .await
            .unwrap();
        let mut buf = [0; 4];
        connection.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"data");
        connection.write_all(b"reply").await.unwrap();
        loop {
            let reply = packet(peer).await;
            let data = PacketHeaders::from_ip_slice(&reply)
                .unwrap()
                .payload
                .slice();
            if !data.is_empty() {
                assert_eq!(data, b"reply");
                break;
            }
        }
        connection
    }
}
