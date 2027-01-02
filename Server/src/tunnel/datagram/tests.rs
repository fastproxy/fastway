use super::*;

fn service() -> Service {
    Service::new(Ports::parse("443,3478-3481").unwrap())
}

#[test]
fn allow_list_is_explicit_and_bounded() {
    for invalid in [
        "",
        "*",
        "53",
        "80-443",
        "443,22",
        "1023-1025",
        "00080",
        "+443",
        "0",
        "65536",
        "443,",
        "443-80",
        "1024-5120",
        "1-65535",
        "443  ",
        "443--",
    ] {
        assert!(Ports::parse(invalid).is_none(), "{invalid}");
    }
    assert!(Ports::parse("80,443,1024-1123,65535").is_some());
    assert!(Ports::parse(&["443"; 65].join(",")).is_none());
    assert!(Target::parse("example.test:3478").is_none());
    assert!(Target::parse(wire::SERVICE).is_none());
}

#[test]
fn limit_applies_across_all_transports_and_releases_on_drop() {
    let server = service();
    let mut slots: Vec<_> = (0..128).map(|_| server.acquire().unwrap()).collect();
    assert!(server.acquire().is_err());
    slots.pop();
    assert!(server.acquire().is_ok());
    let now = Instant::now();
    let mut budget = Budget {
        last: now,
        available: 1024,
    };
    assert_eq!(budget.reserve(now, 0), now);
    let wait = budget.reserve(now, 0);
    assert!(wait > now);
    assert!(budget.reserve(now, 65507) > wait);
    let later = now + Duration::from_secs(3);
    assert_eq!(budget.reserve(later, 65507), later);
}

#[tokio::test]
async fn rejects_unapproved_targets_before_a_packet_can_be_sent() {
    let server = service();
    for target in [
        "media.test:4430",
        "media.test:03478",
        "media.test:+443",
        "127.0.0.1:3478",
        "10.0.0.3:443",
        "192.0.2.1:3481",
        "[::1]:443",
        "[::ffff:127.0.0.1]:443",
        "[fd00:ec2::254]:3478",
        "[fe80::1]:3478",
        "[2606:4700:4700::1111]:53",
        "media.test:80",
    ] {
        assert_eq!(
            server.connect(target).await.unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
    }
}

#[tokio::test]
async fn ipv6_packets_reach_the_selected_peer() -> io::Result<()> {
    let peer = UdpSocket::bind("[::1]:0").await?;
    let socket = connect_peer(peer.local_addr()?).await?;
    socket.send(b"one").await?;
    let mut buffer = [0; 8];
    let (len, addr) = timeout(HEADER, peer.recv_from(&mut buffer)).await??;
    assert_eq!(&buffer[..len], b"one");
    assert_eq!(addr, socket.local_addr()?);
    peer.send_to(b"two", addr).await?;
    let len = timeout(HEADER, socket.recv(&mut buffer)).await??;
    assert_eq!(&buffer[..len], b"two");
    Ok(())
}

#[tokio::test]
async fn fragmented_packets_and_one_connected_peer() -> io::Result<()> {
    let server = service();
    let flow = server.acquire()?;
    let (wire, mut remote) = duplex(3);
    let a = UdpSocket::bind("127.0.0.1:0").await?;
    let b = UdpSocket::bind("127.0.0.1:0").await?;
    a.connect(b.local_addr()?).await?;
    let addr = a.local_addr()?;
    let check = async {
        let mut buf = vec![0; wire::MAX_PACKET];
        remote.write_all(b"\0\x03on").await?;
        UdpSocket::bind("127.0.0.1:0")
            .await?
            .send_to(b"foreign", addr)
            .await?;
        b.send_to(b"two", addr).await?;
        wire::read_packet(&mut remote, &mut buf).await?;
        assert_eq!(&buf, b"two");
        remote.write_all(b"e\0\0").await?;
        buf.resize(wire::MAX_PACKET, 0);
        assert_eq!(b.recv_from(&mut buf).await?, (3, addr));
        assert_eq!(&buf[..3], b"one");
        assert_eq!(b.recv_from(&mut buf).await?, (0, addr));
        b.send_to(&[], addr).await?;
        wire::read_packet(&mut remote, &mut buf).await?;
        assert!(buf.is_empty());
        remote.write_u16(65535).await?;
        Ok::<_, io::Error>(())
    };
    let (outcome, result) =
        timeout(HEADER, async { tokio::join!(flow.relay(wire, a), check) }).await?;
    result?;
    assert_eq!(outcome.unwrap_err().kind(), ErrorKind::InvalidData);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn idle_or_incomplete_setup_releases_the_slot() -> io::Result<()> {
    let server = service();
    let (wire, _peer) = duplex(128);
    let result = server.acquire()?.serve(wire).await;
    assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut);
    let (wire, _peer) = duplex(128);
    let socket = UdpSocket::bind("127.0.0.1:0").await?;
    let result = server.acquire()?.relay(wire, socket).await;
    assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut);
    assert_eq!(server.slots.available_permits(), 128);
    Ok(())
}
