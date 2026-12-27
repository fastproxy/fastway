use super::*;
use tokio::{io::AsyncReadExt, net::TcpListener};
use xray_proxy::mux::{self, Frame, Status};
use xray_transport::SystemDnsResolver;

const ID: &str = "00aabbcc-ddee-4477-8800-112233445566";

fn fixture(port: u16) -> Value {
    json!({
        "name": "test", "type": "vless", "server": "127.0.0.1",
        "port": port, "uuid": ID
    })
}

fn node(port: u16) -> Node {
    serde_json::from_value(fixture(port)).unwrap()
}

#[test]
fn mux_eligibility_is_conservative() {
    let mut plain = node(1234);
    for change in [
        json!({"type": "vmess", "alterId": 1}),
        json!({"type": "ssr"}),
        json!({"network": "ws"}),
        json!({"tls": true}),
        json!({"flow": "xtls-rprx-vision"}),
        json!({"reality-opts": {"public-key": "key"}}),
        json!({"uuid": "invalid"}),
        json!({"port": 0}),
    ] {
        let mut candidate = fixture(1234);
        candidate
            .as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        assert!(
            MuxConnector::new(
                &serde_json::from_value(candidate).unwrap(),
                Duration::from_millis(500)
            )
            .is_none(),
            "{change}"
        );
    }

    // Preserve the original raw VLESS path when Xray rejects plaintext.
    plain.server = "public.example.com".into();
    assert!(MuxConnector::new(&plain, Duration::from_millis(500)).is_none());
    assert!(matches!(
        Connector::from_node(&plain),
        Ok(Connector::VlessTcp { .. })
    ));
}

// A server may send a larger data-only Keep frame than our encoder emits.
fn downlink(id: u16, payload: &[u8]) -> Vec<u8> {
    let [a, b] = id.to_be_bytes();
    let [hi, lo] = u16::try_from(payload.len()).unwrap().to_be_bytes();
    let mut frame = vec![0, 4, a, b, 2, 1, hi, lo];
    frame.extend_from_slice(payload);
    frame
}

#[test]
fn mux_large_downlinks_are_incremental_and_receive_only() -> Result<()> {
    let next = downlink(2, b"next");
    for len in [8193, 9709, 16000, 16384] {
        let payload = vec![42; len];
        let mut bytes = downlink(0xabcd, &payload);
        assert!(bytes.len() <= mux::MAX_FRAME);
        for cutoff in 0..bytes.len() {
            assert!(mux::decode(&bytes[..cutoff])?.is_none());
        }
        bytes.extend_from_slice(&next);
        let (frame, used) = mux::decode(&bytes)?.unwrap();
        assert_eq!(frame.session_id, 0xabcd);
        assert_eq!(frame.status, Status::Keep);
        assert!(!frame.error);
        assert!(frame.target.is_none() && frame.global_id.is_none());
        assert_eq!(frame.payload, Some(payload.as_slice()));
        assert_eq!(&bytes[used..], next);
        assert!(mux::encode(&frame).is_err());
        assert!(mux::decode_reverse(&bytes).is_err());
    }
    Ok(())
}

#[test]
fn mux_large_downlinks_reject_other_headers_and_overflow() -> Result<()> {
    let bytes = downlink(1, &vec![1; 8193]);
    for (offset, value) in [(1, 3), (4, 1), (4, 3), (4, 4), (5, 3), (5, 5)] {
        let mut bad = bytes.clone();
        bad[offset] = value;
        assert!(mux::decode(&bad).is_err());
    }
    // Preserve the upstream limit even on valid padded or UDP Keep frames.
    for extra in [&[0][..], &[2, 0, 53, 1, 127, 0, 0, 1]] {
        let mut other = bytes.clone();
        other[1] += extra.len() as u8;
        other.splice(6..6, extra.iter().copied());
        assert!(mux::decode(&other).is_err());
        other[6 + extra.len()..8 + extra.len()].copy_from_slice(&8192u16.to_be_bytes());
        assert!(mux::decode(&other)?.is_some());
    }
    assert!(mux::decode(&[0, 4, 0, 1, 2, 1, 0x40, 1]).is_err());
    Ok(())
}

#[tokio::test]
async fn mux_children_share_one_parent_and_outlive_route_refresh() -> Result<()> {
    timeout(Duration::from_secs(5), async {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let pool = MuxConnector::new(
            &node(listener.local_addr()?.port()),
            Duration::from_millis(500),
        )
        .unwrap();
        let weak = Arc::downgrade(&pool);
        let dialer = TransportDialer::system()?;
        let a = Destination::new("one.example", 443)?;
        let b = Destination::new("two.example", 8443)?;
        let (mut first, mut second) = tokio::try_join!(
            pool.connect(&a, &dialer, &SystemDnsResolver),
            pool.connect(&b, &dialer, &SystemDnsResolver)
        )?;
        drop(pool);
        let (mut peer, _) = listener.accept().await?;
        drop(listener);
        tokio::try_join!(first.write_all(b"one"), second.write_all(b"two"))?;

        let header = encode_request_header(&VlessRequest {
            user_id: ID.parse()?,
            command: VlessCommand::Mux,
            target: Destination::new("v1.mux.cool", 9527)?.xray_target(),
            flow: None,
        })?;
        let mut received = vec![0; header.len()];
        peer.read_exact(&mut received).await?;
        assert_eq!(received, header);

        // New may include the payload, or Keep may carry it separately.
        let targets = [a.xray_target(), b.xray_target()];
        let mut ids = [None; 2];
        let mut payloads = [Vec::new(), Vec::new()];
        let mut bytes = Vec::new();
        while payloads.iter().any(|p| p.len() < 3) {
            assert_ne!(peer.read_buf(&mut bytes).await?, 0);
            while let Some((frame, size)) = mux::decode(&bytes)? {
                let id = Some(frame.session_id);
                if frame.status == Status::New {
                    let target = frame.target.unwrap();
                    let slot = targets.iter().position(|t| *t == target).unwrap();
                    assert!(ids[slot].is_none());
                    ids[slot] = id;
                }
                let slot = ids.iter().position(|i| *i == id).unwrap();
                payloads[slot].extend_from_slice(frame.payload.unwrap_or_default());
                bytes.drain(..size);
            }
        }
        assert_eq!(payloads, [b"one", b"two"]);
        assert_ne!(ids[0], ids[1]);

        peer.write_all(&[0, 0]).await?;
        let reply = |slot: usize, payload: Option<&[u8]>| {
            mux::encode(&Frame {
                session_id: ids[slot].unwrap(),
                status: if payload.is_some() {
                    Status::Keep
                } else {
                    Status::End
                },
                error: false,
                target: None,
                global_id: None,
                payload,
            })
        };
        peer.write_all(&reply(1, Some(b"TWO"))?).await?;
        let mut buf = [0; 3];
        second.read_exact(&mut buf).await?;
        assert_eq!(&buf, b"TWO");
        drop(second);

        // Exceed the eight-frame queue using large downlinks and a short final frame.
        let expected: Vec<_> = (0..250_001).map(|n| (n % 251) as u8).collect();
        let mut actual = Vec::new();
        let send = async {
            for chunk in expected.chunks(16 * 1024) {
                peer.write_all(&downlink(ids[0].unwrap(), chunk)).await?;
            }
            peer.write_all(&reply(0, None)?).await
        };
        tokio::try_join!(send, first.read_to_end(&mut actual))?;
        assert_eq!(actual.len(), expected.len());
        assert!(actual == expected);
        assert!(weak.upgrade().unwrap().healthy());
        drop(first);
        assert!(weak.upgrade().is_none());
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn vmess_reuses_a_parent_for_four_children_only_in_the_same_pool() -> Result<()> {
    timeout(Duration::from_secs(5), async {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let vmess = Node {
            kind: "vmess".into(),
            ..node(listener.local_addr()?.port())
        };
        let dialer = TransportDialer::system()?;
        let target = Destination::new("test.example", 443)?;
        let pool = MuxConnector::new(&vmess, Duration::from_millis(500)).unwrap();
        let mut children = vec![pool.connect(&target, &dialer, &SystemDnsResolver).await?];
        let (_parent, _) = listener.accept().await?;
        drop(listener);

        let fresh = MuxConnector::new(&vmess, Duration::from_millis(500)).unwrap();
        assert!(
            fresh
                .connect(&target, &dialer, &SystemDnsResolver)
                .await
                .is_err()
        );
        for _ in 1..4 {
            children.push(pool.connect(&target, &dialer, &SystemDnsResolver).await?);
        }
        let full = pool
            .connect(&target, &dialer, &SystemDnsResolver)
            .await
            .err()
            .unwrap();
        assert_eq!(
            full.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(pool.healthy());
        drop(children.pop());
        let _reused = pool.connect(&target, &dialer, &SystemDnsResolver).await?;
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn mux_early_end_retires_pool_but_keeps_other_streams_alive() -> Result<()> {
    timeout(Duration::from_secs(5), async {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let pool = MuxConnector::new(
            &node(listener.local_addr()?.port()),
            Duration::from_millis(500),
        )
        .unwrap();
        let dialer = TransportDialer::system()?;
        let target = Destination::new("test.example", 443)?;
        let open = || pool.connect(&target, &dialer, &SystemDnsResolver);
        let mut idle = open().await?;
        let mut cancelled = open().await?;
        let mut active = open().await?;
        let mut failed = open().await?;
        let (mut peer, _) = listener.accept().await?;

        idle.flush().await?;
        peer.write_all(&[0, 0]).await?;
        let end = |id| [0, 4, 0, id, 3, 0];
        peer.write_all(&end(1)).await?;
        assert_eq!(idle.read(&mut [0; 1]).await?, 0);
        cancelled.write_all(b"cancel").await?;
        drop(cancelled);
        active.write_all(b"live").await?;
        peer.write_all(&downlink(3, b"a")).await?;
        assert_eq!(active.read_u8().await?, b'a');
        assert!(pool.healthy());

        failed.write_all(b"request").await?;
        failed.flush().await?;
        peer.write_all(&end(4)).await?;
        assert_eq!(failed.read(&mut [0; 1]).await?, 0);
        assert!(!pool.healthy());
        assert!(open().await.is_err());
        peer.write_all(&downlink(3, b"b")).await?;
        assert_eq!(active.read_u8().await?, b'b');
        Ok(())
    })
    .await?
}

#[test]
fn mux_stops_accepting_children_after_two_slow_replies_in_four() {
    let pool = MuxConnector::new(&node(12345), Duration::from_millis(750)).unwrap();
    for ms in [810, 300, 220, 745, 751, 240, 155] {
        pool.record_first_reply(Duration::from_millis(ms));
        assert!(pool.healthy());
    }
    pool.record_first_reply(Duration::from_millis(765));
    assert!(!pool.healthy());
    for _ in 0..4 {
        pool.record_first_reply(Duration::from_millis(200));
    }
    assert!(!pool.healthy());
}

#[tokio::test]
async fn mux_late_first_reply_retires_pool_without_interrupting_child() -> Result<()> {
    timeout(Duration::from_secs(5), async {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let pool = MuxConnector::new(
            &node(listener.local_addr()?.port()),
            Duration::from_millis(500),
        )
        .unwrap();
        let dialer = TransportDialer::system()?;
        let target = Destination::new("test.example", 443)?;
        let mut child = pool.connect(&target, &dialer, &SystemDnsResolver).await?;
        let (mut peer, _) = listener.accept().await?;
        child.write_all(b"waiting").await?;
        assert!(pool.healthy());
        let mut read = std::pin::pin!(child.read_u8());
        std::future::poll_fn(|cx| {
            assert!(read.as_mut().poll(cx).is_pending());
            if pool.healthy() {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        peer.write_all(&[0, 0]).await?;
        peer.write_all(&downlink(1, b"x")).await?;
        assert_eq!(read.await?, b'x');
        assert!(!pool.healthy());
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn mux_parent_error_only_retires_after_client_data() -> Result<()> {
    timeout(Duration::from_secs(5), async {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let pool = MuxConnector::new(
            &node(listener.local_addr()?.port()),
            Duration::from_millis(500),
        )
        .unwrap();
        let dialer = TransportDialer::system()?;
        let target = Destination::new("test.example", 443)?;
        let mut idle = pool.connect(&target, &dialer, &SystemDnsResolver).await?;
        let mut active = pool.connect(&target, &dialer, &SystemDnsResolver).await?;
        let (mut peer, _) = listener.accept().await?;
        active.write_all(b"request").await?;
        peer.write_all(&[0, 0]).await?;
        peer.write_all(&downlink(2, b"y")).await?;
        assert_eq!(active.read_u8().await?, b'y');
        drop(peer);
        assert!(idle.read_u8().await.is_err());
        assert!(pool.healthy());
        assert!(active.read_u8().await.is_err());
        assert!(!pool.healthy());
        Ok(())
    })
    .await?
}
