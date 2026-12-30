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

fn configured_node(port: u16, options: Value) -> Node {
    let mut config = fixture(port);
    config
        .as_object_mut()
        .unwrap()
        .extend(options.as_object().unwrap().clone());
    serde_json::from_value(config).unwrap()
}

#[test]
fn transports_accept_verified_tls_and_exclude_raw_mux() -> Result<()> {
    for protocol in ["vmess", "vless", "ss", "trojan"] {
        for network in ["http", "ws", "grpc", "httpupgrade", "xhttp"] {
            let mut options = json!({
                "type":protocol, "network":network, "tls":true, "sni":"edge.example",
                "alpn":[if matches!(network, "grpc" | "xhttp") { "h2" } else { "http/1.1" }],
                "client-fingerprint":"firefox",
            });
            if protocol == "ss" {
                options["cipher"] = json!("aes-128-gcm");
            }
            if matches!(protocol, "ss" | "trojan") {
                options["password"] = json!("sample");
            }
            let node = configured_node(443, options);
            Connector::from_node(&node).with_context(|| format!("{protocol} over {network}"))?;
            assert!(!MuxConnector::eligible(&node));
        }
    }
    let plugin = configured_node(
        443,
        json!({
            "type":"ss","cipher":"aes-128-gcm","password":"sample",
            "plugin":"v2ray-plugin",
            "plugin-opts":{"mode":"websocket","host":"edge.example","path":"/data","tls":true}
        }),
    );
    Connector::from_node(&plugin)?;
    Ok(())
}

#[test]
fn unsupported_options_never_fall_back_to_raw_or_anonymous() {
    for options in [
        json!({"type":"http","username":"test"}),
        json!({"type":"https","password":"sample"}),
        json!({"type":"socks5","username":"test","password":""}),
        json!({"type":"socks5","username":"test","password":"a".repeat(256)}),
        json!({"type":"vmess","tls":true,"skip-cert-verify":true}),
        json!({"type":"https","skip-cert-verify":true}),
        json!({"type":"ss","cipher":"aes-128-gcm","password":"test","plugin":"other"}),
        json!({"type":"ss","cipher":"aes-128-gcm","password":"test","plugin":"v2ray-plugin","plugin-opts":{"mux":true}}),
        json!({"type":"ssr","cipher":"aes-128-cfb","password":"test","network":"grpc"}),
        json!({"ws-opts":{"path":"/data"}}),
        json!({"encryption":"unsupported"}),
        json!({"dialer-proxy":"other"}),
        json!({"sni":"edge.test"}),
        json!({"tls":true,"name-cert-verify":"other.test"}),
        json!({"tls":true,"shadow-tls-opts":{"password":"example"}}),
        json!({"tls":true,"restls-opts":{"password":"example"}}),
        json!({"tls":true,"custom-auth":"unsupported"}),
        json!({"token":"v4"}),
        json!({"server-fingerprint":"unsupported"}),
        json!({"ca-str":"unknown"}),
        json!({"auth-str":"legacy"}),
        json!({"client-key":"unsupported"}),
        json!({"obfs-opts":{"mode":"http"}}),
        json!({"security":"tls"}),
        json!({"ports":"443,8080"}),
        json!({"network":"http","http-opts":{"headers":{"Host":["bad\r\nheader"]}}}),
        json!({"network":"http","http-opts":{"path":["/wrong path"]}}),
        json!({"network":"http","http-opts":{"headers":{"Content-Length":["5"]}}}),
        json!({"network":"http","flow":"xtls-rprx-vision","tls":true}),
        json!({"network":"ws","http-opts":{"path":["/"]}}),
        json!({"network":"ws","grpc-opts":{"grpc-service-name":"test"}}),
        json!({"network":"ws","ws-opts":{"headers":{"Host":"bad\r\nX-Bad: true"}}}),
        json!({"network":"ws","ws-opts":{"path":"/bad\r\n"}}),
        json!({"network":"grpc","flow":"xtls-rprx-vision","tls":true}),
        json!({"network":"grpc","tls":true,"alpn":["http/1.1"]}),
        json!({"network":"xhttp","xhttp-opts":{"mode":"invalid"}}),
        json!({"network":"xhttp","xhttp-opts":{"extra":{"downloadSettings":{}}}}),
        json!({"network":"unknown"}),
    ] {
        let node = configured_node(443, options.clone());
        assert!(Connector::from_node(&node).is_err(), "{options}");
        assert!(!MuxConnector::eligible(&node), "{options}");
    }
}

async fn round_trip(options: Value, peer: impl AsyncFnOnce(TcpStream) -> Result<()>) -> Result<()> {
    timeout(Duration::from_secs(5), async {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let node = configured_node(listener.local_addr()?.port(), options);
        let outbound = Connector::from_node(&node)?;
        let client = async move {
            let mut stream = outbound
                .connect(
                    &Destination::new("test.example", 443)?,
                    &Arc::new(TransportDialer::system()?),
                    &SystemDnsResolver,
                )
                .await?;
            stream.write_all(b"ping").await?;
            stream.flush().await?;
            let mut reply = [0; 4];
            stream.read_exact(&mut reply).await?;
            assert_eq!(&reply, b"pong");
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(client, async { peer(listener.accept().await?.0).await })?;
        Ok(())
    })
    .await?
}

async fn http_head(peer: &mut TcpStream) -> Result<String> {
    let mut bytes = Vec::new();
    while !bytes.ends_with(b"\r\n\r\n") {
        ensure!(bytes.len() < 16384, "oversized request");
        bytes.push(peer.read_u8().await?);
    }
    Ok(String::from_utf8(bytes)?)
}

#[tokio::test]
async fn upstream_http_basic_and_socks5_password_carry_application_bytes() -> Result<()> {
    round_trip(
        json!({"type":"http","username":"test","password":"pass"}),
        async |mut peer| {
            let head = http_head(&mut peer).await?;
            assert!(head.starts_with("CONNECT test.example:443 HTTP/1.1\r\n"));
            assert!(
                head.lines()
                    .any(|line| line == "Proxy-Authorization: Basic dGVzdDpwYXNz")
            );
            peer.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await?;
            let mut data = [0; 4];
            peer.read_exact(&mut data).await?;
            assert_eq!(&data, b"ping");
            peer.write_all(b"pong").await?;
            Ok(())
        },
    )
    .await?;
    round_trip(
        json!({"type":"socks5","username":"test","password":"pass"}),
        async |mut peer| {
            let mut greeting = [0; 3];
            peer.read_exact(&mut greeting).await?;
            assert_eq!(greeting, [5, 1, 2]);
            peer.write_all(&[5, 2]).await?;
            let mut credentials = [0; 11];
            peer.read_exact(&mut credentials).await?;
            assert_eq!(&credentials, b"\x01\x04test\x04pass");
            peer.write_all(&[1, 0]).await?;
            let mut target = [0; 19];
            peer.read_exact(&mut target).await?;
            assert_eq!(&target, b"\x05\x01\x00\x03\x0ctest.example\x01\xbb");
            peer.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 1]).await?;
            let mut data = [0; 4];
            peer.read_exact(&mut data).await?;
            assert_eq!(&data, b"ping");
            peer.write_all(b"pong").await?;
            Ok(())
        },
    )
    .await
}

fn vless_ping() -> Vec<u8> {
    let mut data = vec![0];
    data.extend(uuid::Uuid::parse_str(ID).unwrap().as_bytes());
    data.extend_from_slice(b"\x00\x01\x01\xbb\x02\x0ctest.exampleping");
    data
}

#[tokio::test]
async fn vless_http_transport_preserves_headers_and_payload() -> Result<()> {
    let options = json!({"network":"http", "http-opts":{
        "path":["/resource"], "headers":{"Host":["origin.example"],"X-Route":["blue"]}
    }});
    round_trip(options, async |mut peer| {
        let head = http_head(&mut peer).await?;
        assert!(head.starts_with("GET /resource HTTP/1.1\r\n"));
        assert!(head.contains("\r\nHost: origin.example\r\n"));
        assert!(head.contains("\r\nX-Route: blue\r\n"));
        let expected = vless_ping();
        let mut data = vec![0; expected.len()];
        peer.read_exact(&mut data).await?;
        assert_eq!(data, expected);
        peer.write_all(b"HTTP/1.1 200 OK\r\n\r\n\0\0pong").await?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn vless_websocket_and_upgrade_use_configured_path_host_and_headers() -> Result<()> {
    for upgrade in [false, true] {
        let options = json!({"network":"ws", "ws-opts":{
            "path":"/edge", "headers":{"Host":"origin.example","X-Route":"blue"},
            "v2ray-http-upgrade":upgrade
        }});
        round_trip(options, async |mut peer| {
            let head = http_head(&mut peer).await?;
            let lower = head.to_ascii_lowercase();
            assert!(head.starts_with("GET /edge HTTP/1.1\r\n"));
            assert!(lower.contains("\r\nhost: origin.example\r\n"));
            assert!(lower.contains("\r\nx-route: blue\r\n"));
            let key = head.lines().filter_map(|line| line.split_once(": "))
                .find(|(key, _)| key.eq_ignore_ascii_case("sec-websocket-key")).map(|(_, v)| v);
            let accept = if upgrade {
                assert!(key.is_none_or(str::is_empty));
                String::new()
            } else {
                format!("Sec-WebSocket-Accept: {}\r\n", xray_transport::stream::accept_key_for(key.unwrap()))
            };
            peer.write_all(format!("HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n{accept}\r\n").as_bytes()).await?;
            let expected = vless_ping();
            let mut received = Vec::new();
            if upgrade {
                received.resize(expected.len(), 0);
                peer.read_exact(&mut received).await?;
            } else {
                while received.len() < expected.len() {
                    assert_eq!(peer.read_u8().await?, 0x82);
                    let len = peer.read_u8().await?;
                    assert!((128..254).contains(&len));
                    let mut mask = [0;4];
                    peer.read_exact(&mut mask).await?;
                    for i in 0..(len & 127) {
                        received.push(peer.read_u8().await? ^ mask[usize::from(i%4)]);
                    }
                }
                peer.write_all(&[0x82,6]).await?;
            }
            assert_eq!(received, expected);
            peer.write_all(b"\0\0pong").await?;
            Ok(())
        }).await?;
    }
    Ok(())
}

#[tokio::test]
async fn vless_grpc_carries_data_on_the_requested_service() -> Result<()> {
    let options = json!({"network":"grpc","grpc-opts":{
        "grpc-service-name":"edge","authority":"origin.example"
    }});
    round_trip(options, async |peer| {
        let mut conn = h2::server::handshake(peer).await?;
        let (request, mut reply) = conn.accept().await.context("missing request")??;
        assert_eq!(request.uri().path(), "/edge/Tun");
        assert_eq!(request.uri().authority().unwrap(), "origin.example");
        let mut body = request.into_body();
        let mut response = reply.send_response(
            http::Response::builder()
                .header("content-type", "application/grpc")
                .body(())?,
            false,
        )?;
        let driver = tokio::spawn(async move { while conn.accept().await.is_some() {} });
        let expected = vless_ping();
        let mut bytes = Vec::new();
        let mut received = Vec::new();
        while received.len() < expected.len() {
            bytes.extend_from_slice(&body.data().await.context("missing gRPC message")??);
            while bytes.len() >= 7 {
                let len = usize::from(bytes[6]);
                assert_eq!(&bytes[..6], &[0, 0, 0, 0, (len + 2) as u8, 10]);
                if bytes.len() < len + 7 {
                    break;
                }
                received.extend_from_slice(&bytes[7..len + 7]);
                bytes.drain(..len + 7);
            }
        }
        assert_eq!(received, expected);
        response.send_data(
            bytes::Bytes::from_static(b"\0\0\0\0\x08\x0a\x06\0\0pong"),
            true,
        )?;
        driver.await?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn vless_xhttp_stream_one_is_duplex() -> Result<()> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let options = json!({"network":"xhttp","xhttp-opts":{
        "mode":"stream-one","path":"/edge","host":"origin.example"
    }});
    round_trip(options, async |mut peer| {
        let head = http_head(&mut peer).await?.to_ascii_lowercase();
        assert!(head.starts_with("post /edge/ http/1.1\r\n"));
        assert!(head.contains("\r\nhost: origin.example"));
        let mut reader = BufReader::new(peer);
        let expected = vless_ping();
        let mut data = Vec::new();
        while data.len() < expected.len() {
            let mut line = String::new();
            reader.read_line(&mut line).await?;
            let len = usize::from_str_radix(line.trim(), 16)?;
            assert!(len <= expected.len());
            let start = data.len();
            data.resize(start + len, 0);
            reader.read_exact(&mut data[start..]).await?;
            assert_eq!(reader.read_u16().await?, 0x0d0a);
        }
        assert_eq!(data, expected);
        reader
            .get_mut()
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\n\0\0pong")
            .await?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn https_starts_tls_before_sending_credentials_or_destination() -> Result<()> {
    timeout(Duration::from_secs(5), async {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let node = configured_node(
            listener.local_addr()?.port(),
            json!({
                "type":"https", "username":"test", "password":"pass",
                "sni":"upstream.example", "alpn":["http/1.1"]
            }),
        );
        let outbound = Connector::from_node(&node)?;
        let client = async {
            let result = outbound
                .connect(
                    &Destination::new("test.example", 443)?,
                    &Arc::new(TransportDialer::system()?),
                    &SystemDnsResolver,
                )
                .await;
            ensure!(result.is_err(), "expected TLS failure");
            Ok::<_, anyhow::Error>(())
        };
        let server = async {
            let (peer, _) = listener.accept().await?;
            let accepted = tokio_rustls::LazyConfigAcceptor::new(Default::default(), peer).await?;
            let hello = accepted.client_hello();
            assert_eq!(hello.server_name(), Some("upstream.example"));
            assert_eq!(hello.alpn().unwrap().collect::<Vec<_>>(), [b"http/1.1"]);
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(client, server)?;
        Ok(())
    })
    .await?
}

#[test]
fn ssr_rejects_unsupported_options_before_dialing() {
    let mut node = node(8443);
    node.kind = "ssr".into();
    node.cipher = Some("aes-256-ctr".into());
    node.password = Some("test".into());
    node.protocol = Some("verify_simple".into());
    node.obfs = Some("plain".into());
    assert!(Connector::from_node(&node).is_ok());

    node.obfs = Some("http_simple".into());
    assert!(Connector::from_node(&node).is_ok());
    node.obfs = Some("unknown".into());
    assert!(Connector::from_node(&node).is_err());
    node.obfs = None;
    node.protocol = Some("auth_sha1_v4".into());
    assert!(Connector::from_node(&node).is_ok());
    node.protocol = Some("auth_unknown".into());
    assert!(Connector::from_node(&node).is_err());
    node.protocol = None;
    node.cipher = Some("unsupported".into());
    assert!(Connector::from_node(&node).is_err());
}
