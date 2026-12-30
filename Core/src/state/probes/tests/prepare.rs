use super::*;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::{TcpListener, TcpStream},
};

const WAIT: Duration = Duration::from_secs(2);

async fn planned(listener: &TcpListener, vless: bool, enabled: bool) -> Result<Arc<State>> {
    let mut source = service_profile("A, B", listener.local_addr()?.port());
    if vless {
        source = source.replace(
            "type: http,",
            "type: vless, uuid: 00aabbcc-ddee-4477-8800-112233445566,",
        );
    }
    if !enabled {
        source.push_str("\nx-fastway-preconnect: false\n");
    }
    let profile = CompiledProfile::parse(source.as_bytes())?;
    let state = Arc::new(State::new(profile, ".".into(), ".".into(), 0, true).await?);
    let keys = state.catalog.read().unwrap().group_keys(SERVICE).unwrap();
    confirm(
        &state,
        &keys,
        1,
        &[[100; 3], [130; 3]],
        &[[130; 3], [100; 3]],
    )
    .publish(&mut state.catalog.write().unwrap());
    Ok(state)
}

async fn accept_vless(listener: &TcpListener, host: &str) -> Result<TcpStream> {
    let (mut socket, _) = timeout(WAIT, listener.accept()).await??;
    let mut header = vec![0; 23 + host.len()];
    timeout(WAIT, socket.read_exact(&mut header)).await??;
    assert_eq!(&header[23..], host.as_bytes());
    Ok(socket)
}

#[tokio::test]
async fn real_socks_reply_warms_only_one_matching_flow_and_reports_its_route() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let state = planned(&listener, true, true).await?;
    let proxy = TcpListener::bind("127.0.0.1:0").await?;
    let addr = proxy.local_addr()?;
    let server = tokio::spawn(crate::proxy::serve(
        proxy,
        state.clone(),
        Arc::new(tokio::sync::Semaphore::new(4)),
        4096,
    ));
    let mut client = TcpStream::connect(addr).await?;
    client
        .write_all(b"\x05\x01\x00\x05\x01\x00\x03\x0bchatgpt.com\x01\xbb")
        .await?;
    let mut original = accept_vless(&listener, "chatgpt.com").await?;
    let mut response = [0; 12];
    timeout(WAIT, client.read_exact(&mut response)).await??;
    assert_eq!(&response[..4], &[5, 0, 5, 0]);
    client.write_all(b"C").await?;
    assert_eq!(timeout(WAIT, original.read_u8()).await??, b'C');
    assert!(
        timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
    original.write_all(&[0, 0, b'S']).await?;
    assert_eq!(timeout(WAIT, client.read_u8()).await??, b'S');
    let mut spare = accept_vless(&listener, "chatgpt.com").await?;

    let api = state
        .connect(&Destination::new("api.openai.com", 443)?)
        .await?;
    assert!(!api.trace.unwrap().preconnected);
    let _api = accept_vless(&listener, "api.openai.com").await?;
    let chat = Destination::new("chatgpt.com", 443)?;
    let mut next = state.connect(&chat).await?;
    let _flow = state.stats.begin(chat.clone(), next.trace);
    let flows = state.stats.connections();
    let hit = flows["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|flow| flow["metadata"]["preconnected"] == true)
        .unwrap();
    assert_eq!(hit["chains"], serde_json::json!(["A", SERVICE]));
    assert_eq!(hit["metadata"]["multiplexed"], false);
    next.stream.write_all(b"N").await?;
    assert_eq!(timeout(WAIT, spare.read_u8()).await??, b'N');
    assert!(!state.connect(&chat).await?.trace.unwrap().preconnected);
    server.abort();
    Ok(())
}

async fn http_tunnel(listener: &TcpListener, success: Option<bool>) -> Result<TcpStream> {
    let mut socket = BufReader::new(listener.accept().await?.0);
    loop {
        let mut line = String::new();
        assert_ne!(socket.read_line(&mut line).await?, 0);
        if line == "\r\n" {
            break;
        }
    }
    if let Some(ok) = success {
        let status = if ok { "200 OK" } else { "502 Failed" };
        socket
            .write_all(format!("HTTP/1.1 {status}\r\n\r\n").as_bytes())
            .await?;
    }
    Ok(socket.into_inner())
}

#[tokio::test]
async fn concurrent_misses_do_not_wait_or_duplicate_pending_dials_and_pinning_cancels() -> Result<()>
{
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let state = planned(&listener, false, true).await?;
    let chat = Destination::new("chatgpt.com", 443)?;
    let open = || async {
        let (stream, _) = tokio::try_join!(
            async { Ok::<_, anyhow::Error>(state.connect(&chat).await?) },
            http_tunnel(&listener, Some(true))
        )?;
        assert!(!stream.trace.unwrap().preconnected);
        Ok::<_, anyhow::Error>(stream.refill.unwrap())
    };
    let first = timeout(WAIT, open()).await??;
    let burst = timeout(WAIT, open()).await??;
    first.start();
    burst.start();
    let mut pending = timeout(WAIT, http_tunnel(&listener, None)).await??;
    let late = timeout(WAIT, open()).await??;
    state.select(SERVICE, Some("A".into()))?;
    assert_eq!(timeout(WAIT, pending.read(&mut [0])).await??, 0);
    late.start();
    assert!(
        timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn fallback_to_second_node_cannot_warm_failed_primary() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let state = planned(&listener, false, true).await?;
    let chat = Destination::new("chatgpt.com", 443)?;
    let (opened, served) = timeout(WAIT, async {
        tokio::join!(state.connect(&chat), async {
            http_tunnel(&listener, Some(false)).await?;
            http_tunnel(&listener, Some(true)).await
        })
    })
    .await?;
    let _server = served?;
    let opened = opened?;
    assert_eq!(opened.trace.unwrap().chain, ["B", SERVICE]);
    assert!(opened.refill.is_none());
    Ok(())
}

#[tokio::test]
async fn exact_hosts_only_and_ready_slots_die_with_network() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let state = planned(&listener, true, true).await?;
    let mut slots = Vec::new();
    for (host, port, eligible) in [
        ("chatgpt.com", 443, true),
        ("api.openai.com", 443, true),
        ("openai.com", 443, true),
        ("openai.com", 80, false),
        ("www.openai.com", 443, false),
        ("sub.chatgpt.com", 443, false),
        ("chatgpt.com.invalid", 443, false),
    ] {
        let opened = state.connect(&Destination::new(host, port)?).await?;
        let _ordinary = accept_vless(&listener, host).await?;
        assert_eq!(opened.refill.is_some(), eligible);
        if let Some(refill) = opened.refill {
            refill.start();
            slots.push(accept_vless(&listener, host).await?);
        }
    }
    state.set_egress(None)?;
    for mut spare in slots {
        assert_eq!(timeout(WAIT, spare.read(&mut [0])).await??, 0);
    }
    let disabled = planned(&listener, true, false).await?;
    let chat = Destination::new("chatgpt.com", 443)?;
    assert!(disabled.connect(&chat).await?.refill.is_none());
    Ok(())
}

#[tokio::test]
async fn api_mux_honors_preconnect_opt_out() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let state = planned(&listener, true, false).await?;
    let pool = MuxConnector::new(
        &state.profile().profile.proxies[0],
        Duration::from_millis(500),
    )
    .unwrap();
    let keys = state.catalog.read().unwrap().group_keys(SERVICE).unwrap();
    let mut round = confirm(
        &state,
        &keys,
        4,
        &[[100; 3], [130; 3]],
        &[[130; 3], [100; 3]],
    );
    round
        .candidates
        .iter_mut()
        .find(|c| c.member == 0)
        .unwrap()
        .mux = Some((80, pool));
    round.publish(&mut state.catalog.write().unwrap());
    let api = state
        .connect(&Destination::new("api.openai.com", 443)?)
        .await?;
    assert!(api.trace.unwrap().multiplexed);
    assert!(api.refill.is_none());
    Ok(())
}
