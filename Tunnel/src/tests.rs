use super::*;
use etherparse::{PacketBuilder, PacketHeaders, TransportHeader};
use std::{fs, net::Ipv4Addr, os::unix::fs::DirBuilderExt};
use tokio::{io::DuplexStream, net::UnixListener};

const LOCAL: [u8; 4] = [198, 19, 255, 254];

struct Stub {
    listener: UnixListener,
    engine: Engine,
}

impl Stub {
    fn new(port: u16, pid: i32) -> Self {
        let engine = Engine {
            pid,
            uid: unsafe { libc::geteuid() },
            port: NonZeroU16::new(port).unwrap(),
        };
        let path = wire::socket_path(engine.pid, port);
        fs::DirBuilder::new()
            .mode(0o700)
            .create(path.parent().unwrap())
            .unwrap();
        let listener = UnixListener::bind(&path).unwrap();
        Self { listener, engine }
    }

    async fn accept(&self) -> (UnixStream, Header) {
        let (mut stream, _) = self.listener.accept().await.unwrap();
        let header = Header::read(&mut stream).await.unwrap();
        (stream, header)
    }
}

impl Drop for Stub {
    fn drop(&mut self) {
        let path = wire::socket_path(self.engine.pid, self.engine.port.get());
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(path.parent().unwrap());
    }
}

async fn packet(peer: &mut DuplexStream) -> Vec<u8> {
    let mut buf = vec![0; MTU as usize];
    peer.read_exact(&mut buf[..4]).await.unwrap();
    let len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    peer.read_exact(&mut buf[4..len]).await.unwrap();
    buf.truncate(len);
    buf
}

async fn send_udp(peer: &mut DuplexStream, dst: [u8; 4], port: u16, bytes: &[u8]) {
    let mut data = Vec::new();
    PacketBuilder::ipv4(LOCAL, dst, 64)
        .udp(45000, port)
        .write(&mut data, bytes)
        .unwrap();
    peer.write_all(&data).await.unwrap();
}

const QUERY: &[u8] =
    b"\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x03tun\x07example\x00\x00\x01\x00\x01";

#[tokio::test]
async fn pipelined_tcp_dns_stays_local_and_uses_the_same_virtual_addresses() {
    let dns = Mutex::new(dns::Dns::default());
    let expected = dns.lock().unwrap().answer(QUERY).unwrap();
    let (mut client, handler) = tokio::io::duplex(1024);
    let queries = async {
        for _ in 0..2 {
            client.write_u16(QUERY.len() as u16).await.unwrap();
            client.write_all(QUERY).await.unwrap();
        }
        for _ in 0..2 {
            let size = usize::from(client.read_u16().await.unwrap());
            let mut bytes = vec![0; size];
            client.read_exact(&mut bytes).await.unwrap();
            assert_eq!(bytes, expected);
        }
        client.write_u16(0).await.unwrap();
    };
    let ((), outcome) = tokio::join!(queries, serve_tcp_dns(handler, &dns));
    assert_eq!(outcome.unwrap_err().kind(), io::ErrorKind::InvalidData);
}

async fn resolve(peer: &mut DuplexStream) -> [u8; 4] {
    send_udp(peer, [198, 18, 0, 1], 53, QUERY).await;
    let bytes = packet(peer).await;
    let answer = PacketHeaders::from_ip_slice(&bytes)
        .unwrap()
        .payload
        .slice();
    assert_eq!(&answer[..2], &[0x12, 0x34]);
    assert_ne!(answer[2] & 0x80, 0);
    assert_eq!(&answer[6..8], &[0, 1]);
    let addr: [u8; 4] = answer[answer.len() - 4..].try_into().unwrap();
    assert_eq!(addr[..2], [198, 18]);
    addr
}

#[tokio::test]
async fn packet_worker_rejects_a_runtime_that_cannot_drain_tcp() {
    let stub = Stub::new(23450, std::process::id() as i32);
    let (device, _peer) = tokio::io::duplex(4096);
    let result = run_packets(device, stub.engine, CancellationToken::new()).await;
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn virtual_dns_routes_both_transports_and_shutdown_closes_flows() {
    timeout(Duration::from_secs(4), async {
        let stub = Stub::new(12345, std::process::id() as i32);
        let (device, mut peer) = tokio::io::duplex(65536);
        let stop = CancellationToken::new();
        let task = tokio::spawn(run_packets(device, stub.engine, stop.clone()));
        let addr = resolve(&mut peer).await;
        assert_eq!(addr, resolve(&mut peer).await);
        send_udp(&mut peer, addr, 443, b"first").await;
        let (mut udp, header) = stub.accept().await;
        assert!(header.udp);
        assert_eq!(header.domain.as_deref(), Some("tun.example"));
        assert_eq!(header.local, (LOCAL, 45000).into());
        assert_eq!(header.remote, (addr, 443).into());
        let mut first = [0; 7];
        udp.read_exact(&mut first).await.unwrap();
        assert_eq!(&first, b"\x00\x05first");
        udp.write_u16(1500).await.unwrap();
        udp.write_all(&[0; 1500]).await.unwrap();
        udp.write_all(b"\x00\x05reply").await.unwrap();
        let reply = packet(&mut peer).await;
        assert_eq!(
            PacketHeaders::from_ip_slice(&reply)
                .unwrap()
                .payload
                .slice(),
            b"reply"
        );
        assert_eq!(reply[12..16], addr);
        assert_eq!(reply[16..20], LOCAL);
        send_udp(&mut peer, addr, 443, b"again").await;
        udp.read_exact(&mut first).await.unwrap();
        assert_eq!(&first, b"\x00\x05again");

        let mut syn = Vec::new();
        PacketBuilder::ipv4(LOCAL, addr, 64)
            .tcp(45555, 443, 42, 32768)
            .syn()
            .write(&mut syn, &[])
            .unwrap();
        peer.write_all(&syn).await.unwrap();
        let reply = packet(&mut peer).await;
        let Some(TransportHeader::Tcp(syn_ack)) =
            PacketHeaders::from_ip_slice(&reply).unwrap().transport
        else {
            panic!("expected TCP")
        };
        assert!(syn_ack.syn && syn_ack.ack);
        assert_eq!(syn_ack.acknowledgment_number, 43);
        let mut ack = Vec::new();
        PacketBuilder::ipv4(LOCAL, addr, 64)
            .tcp(45555, 443, 43, 32768)
            .ack(syn_ack.sequence_number.wrapping_add(1))
            .psh()
            .write(&mut ack, b"client")
            .unwrap();
        peer.write_all(&ack).await.unwrap();
        let (mut tcp, header) = stub.accept().await;
        assert!(!header.udp);
        assert_eq!(header.domain.as_deref(), Some("tun.example"));
        assert_eq!(header.local, (LOCAL, 45555).into());
        assert_eq!(header.remote, (addr, 443).into());
        let mut client = [0; 6];
        tcp.read_exact(&mut client).await.unwrap();
        assert_eq!(&client, b"client");
        tcp.write_all(b"server").await.unwrap();
        loop {
            let reply = packet(&mut peer).await;
            let bytes = PacketHeaders::from_ip_slice(&reply)
                .unwrap()
                .payload
                .slice();
            if !bytes.is_empty() {
                assert_eq!(bytes, b"server");
                break;
            }
        }
        stop.cancel();
        task.await.unwrap().unwrap();
        assert_eq!(tcp.read(&mut client).await.unwrap(), 0);
        assert_eq!(udp.read(&mut client).await.unwrap(), 0);
    })
    .await
    .expect("bounded packet worker lifetime");
}

fn segment(bytes: &[u8]) -> (etherparse::TcpHeader, &[u8]) {
    let packet = PacketHeaders::from_ip_slice(bytes).unwrap();
    let Some(TransportHeader::Tcp(tcp)) = packet.transport else {
        panic!("expected TCP");
    };
    (tcp, packet.payload.slice())
}

#[derive(Clone)]
struct SlowRelay(tokio::sync::mpsc::UnboundedSender<DuplexStream>);

impl TcpRelay for SlowRelay {
    async fn relay(
        self,
        _: Header,
        mut stream: impl AsyncRead + AsyncWrite + Unpin + Send,
    ) -> io::Result<()> {
        let (mut upstream, peer) = tokio::io::duplex(1);
        self.0.send(peer).unwrap();
        copy_bidirectional(&mut stream, &mut upstream).await?;
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn half_closed_tcp_expires_only_after_a_minute_without_data() {
    for client_fin in [true, false] {
        let (device, mut peer) = tokio::io::duplex(65536);
        let mut tcp = TcpConfig::default();
        tcp.timeout = Duration::from_secs(600);
        let mut config = IpStackConfig::default();
        config.with_tcp_config(tcp);
        let mut stack = IpStack::new(config, device);
        let frame = |seq| PacketBuilder::ipv4(LOCAL, [192, 0, 2, 1], 64).tcp(45555, 443, seq, 2048);
        let mut syn = Vec::new();
        frame(42).syn().write(&mut syn, &[]).unwrap();
        peer.write_all(&syn).await.unwrap();
        let stream = stack.accept().await.unwrap();
        let (syn_ack, _) = segment(&packet(&mut peer).await);
        let mut ack = syn_ack.sequence_number.wrapping_add(1);
        let mut request = Vec::new();
        frame(43).ack(ack).write(&mut request, b"a").unwrap();
        peer.write_all(&request).await.unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut task = tokio::spawn(forward(stream, SlowRelay(tx), Default::default()));
        let mut upstream = rx.recv().await.unwrap();
        assert_eq!(upstream.read_u8().await.unwrap(), b'a');
        tokio::time::sleep(Duration::from_secs(75)).await;
        if client_fin {
            let mut fin = Vec::new();
            frame(44).ack(ack).fin().write(&mut fin, &[]).unwrap();
            peer.write_all(&fin).await.unwrap();
            assert_eq!(upstream.read(&mut [0]).await.unwrap(), 0);
            while segment(&packet(&mut peer).await).0.acknowledgment_number != 45 {}
            for i in 0..3 {
                tokio::time::sleep(Duration::from_secs(50)).await;
                upstream.write_u8(i).await.unwrap();
                assert_eq!(segment(&packet(&mut peer).await).1, &[i]);
                ack = ack.wrapping_add(1);
                let mut response = Vec::new();
                frame(45).ack(ack).write(&mut response, &[]).unwrap();
                peer.write_all(&response).await.unwrap();
            }
        } else {
            upstream.shutdown().await.unwrap();
            while !segment(&packet(&mut peer).await).0.fin {}
            ack = ack.wrapping_add(1);
            let mut response = Vec::new();
            frame(44).ack(ack).write(&mut response, &[]).unwrap();
            peer.write_all(&response).await.unwrap();
            for i in 0..3 {
                tokio::time::sleep(Duration::from_secs(50)).await;
                let mut data = Vec::new();
                frame(44 + u32::from(i))
                    .ack(ack)
                    .write(&mut data, &[i])
                    .unwrap();
                peer.write_all(&data).await.unwrap();
                assert_eq!(upstream.read_u8().await.unwrap(), i);
            }
        }
        assert!(timeout(Duration::from_secs(59), &mut task).await.is_err());
        timeout(Duration::from_secs(2), task)
            .await
            .expect("idle relay must release its slot")
            .unwrap()
            .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn graceful_tcp_close_drains_a_backpressured_upload() {
    timeout(Duration::from_secs(4), async {
        let (device, mut peer) = tokio::io::duplex(65536);
        let mut stack = IpStack::new(IpStackConfig::default(), device);
        let frame = |seq| PacketBuilder::ipv4(LOCAL, [192, 0, 2, 1], 64).tcp(45555, 443, seq, 2048);
        let mut syn = Vec::new();
        frame(42).syn().write(&mut syn, &[]).unwrap();
        peer.write_all(&syn).await.unwrap();
        let stream = stack.accept().await.unwrap();
        let IpStackStream::Tcp(tcp) = &stream else {
            panic!("expected TCP");
        };
        let packets = tcp.stream_sender();
        let (syn_ack, _) = segment(&packet(&mut peer).await);
        let mut ack = syn_ack.sequence_number.wrapping_add(1);
        let mut request = Vec::new();
        frame(43).ack(ack).fin().write(&mut request, b"ab").unwrap();
        peer.write_all(&request).await.unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let relay = forward(stream, SlowRelay(tx), Default::default());
        let client = async {
            let mut upstream = rx.recv().await.unwrap();
            while segment(&packet(&mut peer).await).0.acknowledgment_number != 46 {}
            upstream.write_all(b"z").await.unwrap();
            upstream.shutdown().await.unwrap();
            let mut response = Vec::new();
            loop {
                let reply = packet(&mut peer).await;
                let (tcp, payload) = segment(&reply);
                response.extend_from_slice(payload);
                ack = ack.wrapping_add(payload.len() as u32 + u32::from(tcp.fin));
                let mut response_ack = Vec::new();
                frame(46).ack(ack).write(&mut response_ack, &[]).unwrap();
                peer.write_all(&response_ack).await.unwrap();
                if tcp.fin {
                    break;
                }
            }
            assert_eq!(response, b"z");
            packets.closed().await;
            tokio::task::yield_now().await;
            let mut upload = Vec::new();
            upstream.read_to_end(&mut upload).await.unwrap();
            assert_eq!(upload, b"ab");
        };
        let (result, ()) = tokio::join!(biased; relay, client);
        result.unwrap();
    })
    .await
    .expect("a normal close should finish both directions");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn tcp_resumes_at_the_receive_window_edge_and_releases_a_reset_flow() {
    #[derive(Clone)]
    struct TrackedRelay(Engine, CancellationToken);

    impl TcpRelay for TrackedRelay {
        async fn relay(
            self,
            header: Header,
            stream: impl AsyncRead + AsyncWrite + Unpin + Send,
        ) -> io::Result<()> {
            let _guard = self.1.drop_guard();
            self.0.relay(header, stream).await
        }
    }

    async fn check_window(window: u16) {
        let stub = Stub::new(12356, std::process::id() as i32);
        let (device, mut peer) = tokio::io::duplex(65536);
        let stop = CancellationToken::new();
        let released = CancellationToken::new();
        let relay = TrackedRelay(stub.engine, released.clone());
        let worker = tokio::spawn(run_packets_with(device, relay, stop.clone()));
        let frame = |seq, window| {
            PacketBuilder::ipv4(LOCAL, [192, 0, 2, 1], 64).tcp(45555, 443, seq, window)
        };
        let mut syn = Vec::new();
        frame(42, window).syn().write(&mut syn, &[]).unwrap();
        peer.write_all(&syn).await.unwrap();
        let (syn_ack, _) = segment(&packet(&mut peer).await);
        assert!(syn_ack.syn && syn_ack.ack);
        assert!(syn_ack.window_size >= window);
        let mut ack = syn_ack.sequence_number.wrapping_add(1);
        let mut request = Vec::new();
        frame(43, window)
            .ack(ack)
            .psh()
            .write(&mut request, b"a")
            .unwrap();
        peer.write_all(&request).await.unwrap();
        let (mut core, _) = stub.accept().await;
        assert_eq!(core.read_u8().await.unwrap(), b'a');

        let first = usize::from(window);
        let response = [vec![1; first], vec![2; 2048]].concat();
        core.write_all(&response).await.unwrap();
        let mut received = 0;
        for edge in [first, response.len()] {
            while received < edge {
                let reply = packet(&mut peer).await;
                let (tcp, payload) = segment(&reply);
                if payload.is_empty() {
                    continue;
                }
                assert_eq!(tcp.sequence_number, ack);
                if received >= first {
                    assert_eq!(
                        tcp.acknowledgment_number, 46,
                        "data preceded window reopening"
                    );
                }
                let end = received + payload.len();
                assert!(end <= edge, "received {end} bytes, window ends at {edge}");
                assert_eq!(payload, &response[received..end]);
                received = end;
                ack = ack.wrapping_add(payload.len() as u32);
            }
            if edge == first {
                let pause_marker = b'p';
                let mut pause = Vec::new();
                frame(44, 0)
                    .ack(ack)
                    .psh()
                    .write(&mut pause, &[pause_marker])
                    .unwrap();
                peer.write_all(&pause).await.unwrap();
                assert_eq!(core.read_u8().await.unwrap(), pause_marker);
                let reply = packet(&mut peer).await;
                let (tcp, payload) = segment(&reply);
                assert!(payload.is_empty(), "data exceeded the peer window");
                assert_eq!(tcp.acknowledgment_number, 45);
                let mut resume = Vec::new();
                let resume_marker = b'r';
                frame(45, 2048)
                    .ack(ack)
                    .psh()
                    .write(&mut resume, &[resume_marker])
                    .unwrap();
                peer.write_all(&resume).await.unwrap();
                assert_eq!(core.read_u8().await.unwrap(), resume_marker);
            }
        }
        let mut reset = Vec::new();
        frame(46, 2048)
            .ack(ack)
            .rst()
            .write(&mut reset, &[])
            .unwrap();
        peer.write_all(&reset).await.unwrap();
        assert_eq!(core.read(&mut [0]).await.unwrap(), 0);
        timeout(Duration::from_secs(1), released.cancelled())
            .await
            .expect("reset must release the relay while the upstream writer stays open");
        stop.cancel();
        worker.await.unwrap().unwrap();
    }

    for window in [2048, 48 * 1024] {
        timeout(Duration::from_secs(4), check_window(window))
            .await
            .unwrap_or_else(|_| panic!("TCP stalled with a {window}-byte window"));
    }
}

#[tokio::test]
async fn rejects_wrong_engine_uid_or_pid_before_sending_header() {
    let pid = std::process::id() as i32;
    for stub in [Stub::new(12346, pid), Stub::new(12346, pid + 1)] {
        let mut bad = stub.engine;
        if bad.pid == pid {
            bad.uid = bad.uid.wrapping_add(1);
        }
        assert_eq!(
            bad.register().await.unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        let (mut stream, _) = stub.listener.accept().await.unwrap();
        assert_eq!(stream.read(&mut [0; 1]).await.unwrap(), 0);
    }
}

#[test]
fn registration_survives_runtime_handoff_and_signals_engine_exit() {
    let (registration, owner) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let stub = Stub::new(23452, std::process::id() as i32);
            let handshake = async {
                let (mut stream, _) = stub.listener.accept().await.unwrap();
                wire::check_version(&mut stream).await.unwrap();
                stream.write_all(MAGIC).await.unwrap();
                stream.into_std().unwrap()
            };
            let (result, owner) = tokio::join!(stub.engine.register(), handshake);
            (result.unwrap().into_std().unwrap(), owner)
        });
    packet_runtime().unwrap().block_on(async {
        let mut lease = UnixStream::from_std(registration).unwrap();
        let mut owner = UnixStream::from_std(owner).unwrap();
        timeout(HANDSHAKE, async {
            owner.write_all(b"ok").await.unwrap();
            let mut data = [0; 2];
            lease.read_exact(&mut data).await.unwrap();
            assert_eq!(&data, b"ok");
            drop(owner);
            assert_eq!(lease.read(&mut data).await.unwrap(), 0);
        })
        .await
        .unwrap();
    });
}

#[test]
fn shutdown_drains_a_burst_of_established_tcp_flows() {
    packet_runtime().unwrap().block_on(async {
        timeout(Duration::from_secs(6), async {
            let stub = Stub::new(23451, std::process::id() as i32);
            let (device, mut peer) = tokio::io::duplex(65536);
            let stop = CancellationToken::new();
            let worker = tokio::spawn(run_packets(device, stub.engine, stop.clone()));
            let addr = resolve(&mut peer).await;
            let mut open = Vec::new();
            for port in 41000..41064 {
                let frame = |seq| PacketBuilder::ipv4(LOCAL, addr, 64).tcp(port, 443, seq, 32768);
                let mut syn = Vec::new();
                frame(42).syn().write(&mut syn, &[]).unwrap();
                peer.write_all(&syn).await.unwrap();
                let ack = loop {
                    let reply = packet(&mut peer).await;
                    let Some(TransportHeader::Tcp(tcp)) =
                        PacketHeaders::from_ip_slice(&reply).unwrap().transport
                    else {
                        panic!("expected TCP");
                    };
                    if tcp.syn && tcp.ack && tcp.destination_port == port {
                        break tcp.sequence_number.wrapping_add(1);
                    }
                };
                let mut request = Vec::new();
                frame(43)
                    .ack(ack)
                    .psh()
                    .write(&mut request, &port.to_be_bytes())
                    .unwrap();
                peer.write_all(&request).await.unwrap();
                let (mut stream, header) = stub.accept().await;
                assert_eq!(header.local.port(), port);
                assert_eq!(stream.read_u16().await.unwrap(), port);
                open.push(stream);
            }
            stop.cancel();
            worker.await.unwrap().unwrap();
            for mut stream in open {
                assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
            }
        })
        .await
        .expect("all established flows must exit");
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn native_ipv6_flow_preserves_both_addresses_without_inventing_a_name() {
    timeout(Duration::from_secs(3), async {
        let stub = Stub::new(12347, std::process::id() as i32);
        let (device, mut peer) = tokio::io::duplex(65536);
        let stop = CancellationToken::new();
        let task = tokio::spawn(run_packets(device, stub.engine, stop.clone()));
        let mut bytes = Vec::new();
        let src = "fd7a:fa57::1".parse::<std::net::Ipv6Addr>().unwrap();
        let dst = "2001:db8::a".parse::<std::net::Ipv6Addr>().unwrap();
        PacketBuilder::ipv6(src.octets(), dst.octets(), 64)
            .udp(45678, 443)
            .write(&mut bytes, b"test")
            .unwrap();
        peer.write_all(&bytes).await.unwrap();
        let (mut udp, header) = stub.accept().await;
        assert!(header.udp);
        assert_eq!(header.local, (src, 45678).into());
        assert_eq!(header.remote, (dst, 443).into());
        assert_eq!(header.domain, None);
        let mut frame = [0; 6];
        udp.read_exact(&mut frame).await.unwrap();
        assert_eq!(&frame, b"\x00\x04test");
        udp.write_all(&[0]).await.unwrap();
        tokio::task::yield_now().await;
        udp.write_all(b"\x04pong").await.unwrap();
        let mut reply = [0; 52];
        peer.read_exact(&mut reply).await.unwrap();
        let headers = PacketHeaders::from_ip_slice(&reply).unwrap();
        let Some(etherparse::NetHeaders::Ipv6(ip, _)) = headers.net else {
            panic!("expected IPv6");
        };
        let Some(TransportHeader::Udp(answer)) = headers.transport else {
            panic!("expected UDP");
        };
        assert_eq!((ip.source, ip.destination), (dst.octets(), src.octets()));
        assert_eq!((answer.source_port, answer.destination_port), (443, 45678));
        assert_eq!(headers.payload.slice(), b"pong");
        assert_eq!(
            answer.calc_checksum_ipv6(&ip, b"pong").unwrap(),
            answer.checksum
        );
        stop.cancel();
        task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn mac_device_preserves_family_prefix_and_full_mtu_datagrams() {
    use std::os::fd::IntoRawFd;
    use tokio::net::UnixDatagram;

    timeout(Duration::from_secs(5), async {
        let stub = Stub::new(23458, std::process::id() as i32);
        // Exercise the same adapter as utun on an unprivileged socket pair.
        let (device, peer) = UnixDatagram::pair().unwrap();
        let mut config = tun::Configuration::default();
        config
            .raw_fd(device.into_std().unwrap().into_raw_fd())
            .mtu(MTU)
            .platform_config(|cfg| {
                cfg.enable_routing(false).packet_information(true);
            });
        let adapter = tun::AsyncDevice::new(tun::create(&config).unwrap()).unwrap();
        let stop = CancellationToken::new();
        let task = tokio::spawn(run_packets(adapter, stub.engine, stop.clone()));
        for family in [libc::AF_INET, libc::AF_INET6] {
            let packet = if family == libc::AF_INET {
                PacketBuilder::ipv4(LOCAL, [192, 0, 2, 9], 64)
            } else {
                PacketBuilder::ipv6([0xfd; 16], [0x20; 16], 64)
            }
            .udp(45678, 443);
            let payload = vec![family as u8; MTU as usize - packet.size(0)];
            let mut data = family.to_be_bytes().to_vec();
            packet.write(&mut data, &payload).unwrap();
            assert_eq!(peer.send(&data).await.unwrap(), MTU as usize + 4);
            let (mut stream, header) = stub.accept().await;
            assert!(header.udp && header.domain.is_none());
            assert_eq!(header.remote.is_ipv4(), family == libc::AF_INET);
            assert_eq!(stream.read_u16().await.unwrap() as usize, payload.len());
            let mut request = vec![0; payload.len()];
            stream.read_exact(&mut request).await.unwrap();
            assert_eq!(request, payload);
            stream.write_u16(request.len() as u16).await.unwrap();
            stream.write_all(&request).await.unwrap();
            let mut reply = [0; MTU as usize + 5];
            assert_eq!(peer.recv(&mut reply).await.unwrap(), data.len());
            assert_eq!(&reply[..4], &family.to_be_bytes());
            let response = PacketHeaders::from_ip_slice(&reply[4..data.len()]).unwrap();
            assert_eq!(response.payload.slice(), payload);
        }
        stop.cancel();
        task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn udp_preserves_empty_replies_and_split_frames_across_simultaneous_uploads() {
    timeout(Duration::from_secs(3), async {
        let stub = Stub::new(12350, std::process::id() as i32);
        let (device, mut peer) = tokio::io::duplex(4096);
        let stop = CancellationToken::new();
        let worker = tokio::spawn(run_packets(device, stub.engine, stop.clone()));
        let dst = resolve(&mut peer).await;
        send_udp(&mut peer, dst, 3478, b"a").await;
        let (mut core, _) = stub.accept().await;
        let mut upload = [0; 3];
        core.read_exact(&mut upload).await.unwrap();
        assert_eq!(&upload, b"\x00\x01a");
        core.write_all(b"\0\0\0").await.unwrap();
        assert_eq!(packet(&mut peer).await.len(), 28);
        send_udp(&mut peer, dst, 3478, b"b").await;
        core.write_all(b"\x05ab").await.unwrap();
        tokio::task::yield_now().await;
        core.write_all(b"cde").await.unwrap();
        core.read_exact(&mut upload).await.unwrap();
        assert_eq!(&upload, b"\x00\x01b");
        let reply = packet(&mut peer).await;
        assert_eq!(
            PacketHeaders::from_ip_slice(&reply)
                .unwrap()
                .payload
                .slice(),
            b"abcde"
        );
        stop.cancel();
        worker.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[test]
fn unknown_virtual_addresses_never_become_public_destinations() {
    let dns = dns::Dns::default();
    for address in [DNS_ADDRESS, "198.18.0.12", "198.19.255.254"] {
        assert!(dns.lookup(address.parse().unwrap()).is_err());
    }
    assert_eq!(
        dns.lookup(Ipv4Addr::new(192, 0, 2, 1).into()).unwrap(),
        None
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn closed_device_ends_the_worker_without_waiting_for_the_service() {
    let stub = Stub::new(12348, std::process::id() as i32);
    let (device, peer) = tokio::io::duplex(4096);
    let stop = CancellationToken::new();
    drop(peer);
    let result = timeout(
        Duration::from_secs(1),
        run_packets(device, stub.engine, stop.clone()),
    )
    .await;
    assert!(stop.is_cancelled());
    assert_eq!(
        result.unwrap().unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn failed_device_reply_reports_write_failure() {
    let stub = Stub::new(12351, std::process::id() as i32);
    let mut syn = Vec::new();
    PacketBuilder::ipv4(LOCAL, [198, 18, 0, 1], 64)
        .tcp(45555, 53, 42, 32768)
        .syn()
        .write(&mut syn, &[])
        .unwrap();
    for tcp in [false, true] {
        let (input, mut peer) = tokio::io::duplex(4096);
        let (output, reader) = tokio::io::duplex(4096);
        drop(reader);
        if tcp {
            peer.write_all(&syn).await.unwrap();
        } else {
            send_udp(&mut peer, [198, 18, 0, 1], 53, QUERY).await;
        }
        let result = timeout(
            Duration::from_secs(1),
            run_packets(
                tokio::io::join(input, output),
                stub.engine,
                CancellationToken::new(),
            ),
        )
        .await
        .unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::WriteZero);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn udp_congestion_cannot_starve_dns_or_accumulate_an_entire_burst() {
    timeout(Duration::from_secs(4), async {
        let stub = Stub::new(12349, std::process::id() as i32);
        let (device, mut peer) = tokio::io::duplex(MTU as usize);
        let stop = CancellationToken::new();
        let worker = tokio::spawn(run_packets(device, stub.engine, stop.clone()));
        let dst = resolve(&mut peer).await;
        send_udp(&mut peer, dst, 443, b"").await;
        let (mut paused, _) = stub.accept().await;
        assert_eq!(paused.read_u16().await.unwrap(), 0);
        for _ in 0..1024 {
            send_udp(&mut peer, dst, 443, &[0x5a; MTU as usize - 28]).await;
        }
        assert_eq!(resolve(&mut peer).await, dst);
        let mut received = 0;
        let mut frame = [0; MTU as usize - 28];
        while let Ok(length) = timeout(Duration::from_millis(100), paused.read_u16()).await {
            assert_eq!(length.unwrap() as usize, frame.len());
            paused.read_exact(&mut frame).await.unwrap();
            assert!(frame.iter().all(|&byte| byte == 0x5a));
            received += 1;
        }
        assert!((1..1024).contains(&received), "retained {received} packets");
        send_udp(&mut peer, dst, 443, b"ok").await;
        assert_eq!(paused.read_u16().await.unwrap(), 2);
        paused.read_exact(&mut frame[..2]).await.unwrap();
        assert_eq!(&frame[..2], b"ok");
        stop.cancel();
        worker.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn tcp_only_relay_keeps_dns_local_and_drops_other_datagrams() {
    #[derive(Clone)]
    struct TcpOnly(Engine);
    impl TcpRelay for TcpOnly {
        async fn relay(
            self,
            header: Header,
            stream: impl AsyncRead + AsyncWrite + Unpin + Send,
        ) -> io::Result<()> {
            self.0.relay(header, stream).await
        }
    }

    timeout(Duration::from_secs(3), async {
        let stub = Stub::new(12352, std::process::id() as i32);
        let (device, mut peer) = tokio::io::duplex(4096);
        let stop = CancellationToken::new();
        let worker = tokio::spawn(run_packets_with(device, TcpOnly(stub.engine), stop.clone()));
        let addr = resolve(&mut peer).await;
        send_udp(&mut peer, addr, 443, b"blocked").await;
        assert!(
            timeout(Duration::from_millis(100), stub.listener.accept())
                .await
                .is_err()
        );
        assert_eq!(resolve(&mut peer).await, addr);
        stop.cancel();
        worker.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn restarting_the_packet_worker_preserves_cached_virtual_addresses() {
    timeout(Duration::from_secs(4), async {
        let stub = Stub::new(12355, std::process::id() as i32);
        let mut session = PacketSession::default();
        let (device, mut peer) = tokio::io::duplex(4096);
        let stop = CancellationToken::new();
        let (result, address) =
            tokio::join!(session.run(device, stub.engine, stop.clone()), async {
                let address = resolve(&mut peer).await;
                drop(peer);
                address
            });
        assert!(result.is_err());
        let (device, mut peer) = tokio::io::duplex(4096);
        let stop = CancellationToken::new();
        let (result, ()) = tokio::join!(session.run(device, stub.engine, stop.clone()), async {
            let mut other = QUERY.to_vec();
            other[13..16].copy_from_slice(b"new");
            send_udp(&mut peer, [198, 18, 0, 1], 53, &other).await;
            let response = packet(&mut peer).await;
            assert_ne!(response[response.len() - 4..], address);
            send_udp(&mut peer, address, 443, b"cached").await;
            let (_stream, header) = stub.accept().await;
            assert_eq!(header.domain.as_deref(), Some("tun.example"));
            stop.cancel();
        });
        result.unwrap();
    })
    .await
    .unwrap();
}
