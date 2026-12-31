use super::*;
use crate::company::{
    Company,
    fixtures::{answer_dns_with_zero_ttl, expect_syn, link},
    routes::Routes,
};
use tokio::net::TcpListener;

const ROUTES: &str = r#"["corp.internal","10.20.0.0/16","127.0.0.2/32"]"#;

#[test]
fn company_route_validation_and_label_boundaries() {
    for invalid in [
        "[]",
        "{}",
        "[123]",
        r#"["*.test"]"#,
        r#"["EXAMPLE.test"]"#,
        r#"["internal"]"#,
        r#"["foo.-bar"]"#,
        r#"["a.b."]"#,
        r#"["foo..bar"]"#,
        r#"["foo.12"]"#,
        r#"["127.0.0.1"]"#,
        r#"["10.1.2.3/8"]"#,
        r#"["0.0.0.0/0"]"#,
        r#"["::/1"]"#,
        r#"["10.0.0.0/08"]"#,
        &serde_json::to_string(&vec!["example.test"; 65]).unwrap(),
        &format!("{ROUTES}{}", " ".repeat(4096)),
    ] {
        assert!(Routes::parse(invalid).is_err(), "{invalid}");
    }
    let routes = Routes::parse(ROUTES).unwrap();
    for (host, expected) in [
        ("corp.internal", true),
        ("a.Corp.Internal.", true),
        ("notcorp.internal", false),
        ("a.corp.internal.test", false),
        ("10.20.255.255", true),
        ("::ffff:10.20.0.2", true),
        ("10.21.0.1", false),
        ("::1", false),
    ] {
        assert_eq!(
            routes.matches(&Destination::new(host, 80).unwrap()),
            expected,
            "{host}"
        );
    }
}

async fn state(rules: &str, tunnel: Option<Arc<Tunnel>>) -> State {
    let yaml = format!(
        r#"
proxies: [{{name: proxy, type: http, server: 127.0.0.1, port: 1}}]
proxy-groups:
  - {{name: Choice, type: select, proxies: [proxy, DIRECT, REJECT]}}
  - {{name: BlockUDP, type: select, proxies: [proxy], disable-udp: true}}
  - {{name: Nested, type: select, proxies: [BlockUDP]}}
rules: [{rules}]
"#
    );
    let profile = CompiledProfile::parse(yaml.as_bytes()).unwrap();
    let mut state = State::new(profile, ".".into(), ".".into(), 0, true)
        .await
        .unwrap();
    state.company = Some(Company::test(Routes::parse(ROUTES).unwrap(), tunnel));
    state
}

fn source() -> Source {
    Source {
        local: "127.0.0.1:10001".parse().unwrap(),
        remote: "127.0.0.1:10002".parse().unwrap(),
    }
}

async fn denied(state: &State, host: &str) {
    let dst = Destination::new(host, 443).unwrap();
    assert!(
        matches!(state.connect(&dst).await, Err(DialError::Denied)),
        "{host}"
    );
    assert!(
        matches!(
            state
                .open_datagram(dst, source(), |_| {})
                .await
                .err()
                .unwrap()
                .downcast_ref(),
            Some(DialError::Denied)
        ),
        "{host}"
    );
}

#[tokio::test]
async fn offline_routes_block_in_all_modes_without_affecting_other_hosts() {
    let state = state("'MATCH,DIRECT'", None).await;
    for mode in [Mode::Global, Mode::Rule, Mode::Direct] {
        state.set_mode(mode);
        denied(&state, "127.0.0.2").await;
        denied(&state, "a.corp.internal").await;
        denied(&state, "::ffff:10.20.1.1").await;
    }
    let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dst = Destination::new("127.0.0.1", peer.local_addr().unwrap().port()).unwrap();
    let _stream = state.connect(&dst).await.unwrap();
    timeout(Duration::from_secs(1), peer.accept())
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn explicit_rules_and_group_rejections_block_before_dns_or_dial() {
    let (tunnel, peer) = link(true);
    let state = state(
        "'DOMAIN,blocked.corp.internal,REJECT-DROP',
         'DOMAIN,conflict.corp.internal,DIRECT',
         'IP-CIDR,10.20.1.0/24,REJECT,no-resolve',
         'IP-CIDR6,::ffff:10.20.2.0/120,REJECT,no-resolve',
         'MATCH,Choice'",
        Some(tunnel),
    )
    .await;
    denied(&state, "blocked.corp.internal").await;
    denied(&state, "conflict.corp.internal").await;
    denied(&state, "::ffff:10.20.1.1").await;
    denied(&state, "::ffff:10.20.2.1").await;
    state.select("Choice", Some("REJECT".into())).unwrap();
    denied(&state, "a.corp.internal").await;
    state.set_mode(Mode::Global);
    state.select("GLOBAL", Some("REJECT".into())).unwrap();
    denied(&state, "a.corp.internal").await;
    assert_eq!(
        peer.try_recv(&mut [0; 64]).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test]
async fn company_udp_uses_its_own_transport_but_respects_group_policy() {
    let (tunnel, _vpn) = link(false);
    let state = state(
        "'IP-CIDR,10.20.9.0/24,Nested,no-resolve','MATCH,Choice'",
        Some(tunnel),
    )
    .await;
    state.select("Choice", Some("proxy".into())).unwrap();
    let protected = Destination::new("10.20.8.1", 8443).unwrap();
    assert!(
        state
            .open_datagram(protected, source(), |_| {})
            .await
            .is_ok()
    );
    let blocked = Destination::new("10.20.9.1", 8443).unwrap();
    let error = state
        .open_datagram(blocked, source(), |_| {})
        .await
        .err()
        .unwrap();
    assert!(matches!(error.downcast_ref(), Some(DialError::Denied)));
}

#[tokio::test]
async fn without_vpn_dns_only_literal_addresses_work_and_close_revokes_flows() {
    let (tunnel, peer) = link(false);
    let state = state("'MATCH,DIRECT'", Some(tunnel.clone())).await;
    let name = Destination::new("a.corp.internal", 443).unwrap();
    assert!(matches!(
        state.connect(&name).await,
        Err(DialError::Unavailable)
    ));
    let ip = Destination::new("::ffff:10.20.3.4", 443).unwrap();
    let flow = state
        .open_datagram(ip.clone(), source(), |_| {})
        .await
        .unwrap();
    flow.relay.send(b"data").await.unwrap();
    let mut buf = [0; 1400];
    let count = timeout(Duration::from_secs(1), peer.recv(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&buf[16..20], &[10, 20, 3, 4]);
    assert_eq!(&buf[28..count], b"data");
    assert_eq!(
        state.stats.connections()["connections"],
        serde_json::json!([])
    );
    tunnel.close();
    tunnel.close();
    timeout(Duration::from_secs(1), tunnel.closed())
        .await
        .unwrap();
    assert!(flow.relay.send(b"stale").await.is_err());
    assert!(state.open_datagram(ip, source(), |_| {}).await.is_err());
}

#[tokio::test]
async fn rules_and_tcp_share_one_uncached_vpn_dns_answer() {
    timeout(Duration::from_secs(4), async {
        for (ip, denied) in [([10, 20, 9, 1], true), ([10, 20, 8, 1], false)] {
            let (tunnel, peer) = link(true);
            let state = state(
                "'IP-CIDR,10.20.9.0/24,REJECT','MATCH,DIRECT'",
                Some(tunnel.clone()),
            )
            .await;
            let dst = Destination::new("a.corp.internal", 443).unwrap();
            let server = async {
                answer_dns_with_zero_ttl(&peer, ip).await;
                if !denied {
                    expect_syn(&peer, ip, 443).await;
                    tunnel.close();
                }
            };
            let (result, ()) = tokio::join!(state.connect(&dst), server);
            assert!(matches!(
                (denied, result),
                (true, Err(DialError::Denied)) | (false, Err(DialError::Unavailable))
            ));
        }
    })
    .await
    .unwrap();
}
