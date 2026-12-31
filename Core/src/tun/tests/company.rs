use super::*;
use crate::{
    company::{
        Company,
        fixtures::{answer_dns_with_zero_ttl, expect_syn, link, reply_udp},
        routes::{Routes, Tunnel},
    },
    state::DialError,
};

async fn with_proxy(tunnel: Option<Arc<Tunnel>>) -> (Arc<State>, TcpListener) {
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let profile = json!({
        "proxies": [{"name": "mock", "type": "http", "server": "127.0.0.1", "port": proxy.local_addr().unwrap().port()}],
        "rules": ["MATCH,mock"]
    });
    let profile = CompiledProfile::parse(&serde_json::to_vec(&profile).unwrap()).unwrap();
    let mut state = State::new(profile, ".".into(), ".".into(), 0, true)
        .await
        .unwrap();
    let routes = Routes::parse(r#"["corp.internal","10.20.0.0/16"]"#).unwrap();
    state.company = Some(Company::test(routes, tunnel));
    (Arc::new(state), proxy)
}

fn hostname(domain: &str, remote: &str) -> Header {
    Header {
        local: "192.0.2.1:50001".parse().unwrap(),
        remote: remote.parse().unwrap(),
        udp: false,
        domain: Some(domain.to_owned()),
    }
}

fn literal_udp() -> Header {
    Header {
        local: "192.0.2.1:50002".parse().unwrap(),
        remote: "10.20.5.7:5000".parse().unwrap(),
        udp: true,
        domain: None,
    }
}

#[tokio::test]
async fn restored_hostname_uses_company_dns_while_other_flows_keep_their_proxy() {
    timeout(HANDSHAKE, async {
        let (tunnel, vpn) = link(true);
        let (state, proxy) = with_proxy(Some(tunnel.clone())).await;
        let ordinary = hostname("public.example", "198.18.0.11:443");
        let (mut client, ordinary_task) = start_flow(ordinary, &state).await;
        let (mut upstream, _) = proxy.accept().await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            assert!(head.len() < 16384);
            head.push(upstream.read_u8().await.unwrap());
        }
        assert!(head.starts_with(b"CONNECT public.example:443 HTTP/1.1\r\n"));
        upstream
            .write_all(b"HTTP/1.1 200 OK\r\n\r\n")
            .await
            .unwrap();

        let protected = hostname("a.corp.internal", "198.18.0.12:8443");
        let (_protected, company_task) = start_flow(protected, &state).await;
        let company = async {
            let address = [10, 20, 8, 1];
            answer_dns_with_zero_ttl(&vpn, address).await;
            expect_syn(&vpn, address, 8443).await;
            client.write_all(b"ping").await.unwrap();
            let mut data = [0; 4];
            upstream.read_exact(&mut data).await.unwrap();
            assert_eq!(&data, b"ping");
            tunnel.close();
            let error = company_task.await.unwrap().unwrap_err();
            assert!(matches!(error.downcast_ref(), Some(DialError::Unavailable)));
            upstream.write_all(b"pong").await.unwrap();
            client.read_exact(&mut data).await.unwrap();
            assert_eq!(&data, b"pong");
            client.shutdown().await.unwrap();
            upstream.shutdown().await.unwrap();
            ordinary_task.await.unwrap().unwrap();
        };
        tokio::select! {
            biased;
            _ = proxy.accept() => panic!("company flow reached the ordinary proxy"),
            () = company => {}
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn company_udp_round_trips_both_restored_names_and_literal_addresses() {
    timeout(HANDSHAKE, async {
        for named in [false, true] {
            let (tunnel, vpn) = link(named);
            let (state, _proxy) = with_proxy(Some(tunnel)).await;
            let mut header = literal_udp();
            if named {
                header.domain = Some("a.corp.internal".into());
                header.remote = "198.18.0.12:5000".parse().unwrap();
            }
            let (mut worker, task) = start_flow(header, &state).await;
            worker.write_all(b"\0\x04ping").await.unwrap();
            if named {
                answer_dns_with_zero_ttl(&vpn, [10, 20, 5, 7]).await;
            }
            let mut packet = [0; 1400];
            let n = vpn.recv(&mut packet).await.unwrap();
            assert_eq!(packet[9], 17);
            assert_eq!(&packet[12..20], &[10, 0, 0, 2, 10, 20, 5, 7]);
            assert_eq!(&packet[22..24], &5000_u16.to_be_bytes());
            assert_eq!(&packet[28..n], b"ping");
            reply_udp(&vpn, &packet[..n], b"pong").await;
            let mut reply = [0; 6];
            worker.read_exact(&mut reply).await.unwrap();
            assert_eq!(&reply, b"\0\x04pong");
            state.set_mode(Mode::Global);
            task.await.unwrap().unwrap();
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn offline_company_blocks_restored_names_and_literal_udp() {
    timeout(HANDSHAKE, async {
        let (state, proxy) = with_proxy(None).await;
        for header in [
            hostname("a.corp.internal", "198.18.0.12:8443"),
            literal_udp(),
        ] {
            let (mut worker, task) = start_flow(header, &state).await;
            let error = tokio::select! {
                biased;
                _ = proxy.accept() => panic!("offline company flow reached the ordinary proxy"),
                result = task => result.unwrap().unwrap_err(),
            };
            assert!(matches!(error.downcast_ref(), Some(DialError::Denied)));
            assert_eq!(worker.read(&mut [0]).await.unwrap(), 0);
        }
    })
    .await
    .unwrap();
}
