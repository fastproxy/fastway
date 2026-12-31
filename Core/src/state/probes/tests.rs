use super::*;
use crate::{
    config::CompiledProfile,
    state::{Route, service::Lane},
};
use serde_json::Value;

mod adaptive;
mod prepare;

const PROFILE: &str = r#"
proxies:
  - {name: A, type: http, server: 127.0.0.1, port: 1}
  - {name: B, type: http, server: 127.0.0.1, port: 2}
  - {name: C, type: http, server: 127.0.0.1, port: 3}
proxy-groups:
  - {name: Auto, type: url-test, proxies: [A, B, C], tolerance: 5}
  - {name: Ordered, type: fallback, proxies: [A, B, C]}
  - {name: Manual, type: select, proxies: [A, B, C]}
"#;

async fn fixture() -> (State, ProbeKey, ProbeKey) {
    let profile = CompiledProfile::parse(PROFILE.as_bytes()).unwrap();
    let state = State::new(profile, ".".into(), ".".into(), 0, false)
        .await
        .unwrap();
    let keys = state.catalog.read().unwrap().group_keys("Auto").unwrap();
    (state, keys[0].clone(), keys[1].clone())
}

fn sample(key: &ProbeKey, id: u64, delay: Option<u64>) -> (ProbeKey, Measurement) {
    (
        key.clone(),
        Measurement {
            id,
            delay,
            private_epoch: 0,
        },
    )
}

fn status(state: &State) -> Value {
    serde_json::to_value(state.snapshot(Default::default())).unwrap()
}

#[tokio::test]
async fn a_shared_spike_counts_once_but_a_second_slow_probe_switches_routes() {
    let (state, a, b) = fixture().await;
    state.publish_probes(&[sample(&a, 1, Some(10)), sample(&b, 2, Some(50))]);
    let spike = sample(&a, 3, Some(200));
    state.publish_probes(std::slice::from_ref(&spike));
    let first = status(&state);
    assert_eq!(first["groups"][0]["current"], "A");
    assert_eq!(first["groups"][0]["nodes"][0]["delay"], 200);
    state.publish_probes(&[spike]);
    assert_eq!(status(&state), first);

    state.publish_probes(&[sample(&a, 4, Some(200))]);
    let second = status(&state);
    assert_eq!(second["groups"][0]["current"], "B");
    assert_eq!(second["groups"][1]["current"], "A");
    assert_ne!(second["catalogRevision"], first["catalogRevision"]);
    state.publish_probes(&[sample(&a, 1, Some(10))]);
    assert_eq!(status(&state), second);
    state.publish_probes(&[sample(&a, 5, Some(200))]);
    assert_eq!(status(&state), second);
}

#[tokio::test]
async fn repeated_jitter_loses_to_a_stable_node_until_it_ages_out() {
    let (state, a, b) = fixture().await;
    state.publish_probes(&[sample(&b, 1, Some(50))]);
    for (id, delay) in [(2, 10), (3, 110), (4, 10)] {
        state.publish_probes(&[sample(&a, id, Some(delay))]);
        assert_eq!(state.group_info("Auto").unwrap()["now"], "A");
    }
    for (id, delay) in [(5, 110), (6, 10)] {
        state.publish_probes(&[sample(&a, id, Some(delay))]);
        assert_eq!(state.group_info("Auto").unwrap()["now"], "B");
    }
    for id in 7..=10 {
        state.publish_probes(&[sample(&a, id, Some(10))]);
    }
    assert_eq!(state.group_info("Auto").unwrap()["now"], "A");
}

#[tokio::test]
async fn failures_fall_below_untested_nodes_and_penalize_unreliable_recoveries() {
    let (state, a, b) = fixture().await;
    state.publish_probes(&[sample(&a, 1, Some(10)), sample(&b, 2, Some(50))]);
    state.publish_probes(&[sample(&a, 3, None)]);
    let failed = status(&state);
    let groups = &failed["groups"];
    assert_eq!(groups[0]["current"], "B");
    assert_eq!(groups[0]["nodes"][0]["tested"], true);
    assert!(groups[0]["nodes"][0]["delay"].is_null());
    assert_eq!(groups[1]["current"], "B");
    assert_eq!(groups[2]["current"], "A");

    state.publish_probes(&[sample(&a, 4, Some(10)), sample(&b, 5, Some(50))]);
    assert_eq!(state.group_info("Auto").unwrap()["now"], "B");
    assert_eq!(state.group_info("Ordered").unwrap()["now"], "A");
    state.publish_probes(&[sample(&a, 6, None), sample(&b, 7, None)]);
    assert_eq!(state.group_info("Auto").unwrap()["now"], "C");

    state.publish_probes(&[sample(&a, 8, Some(10)), sample(&b, 9, Some(50))]);
    assert_eq!(state.group_info("Auto").unwrap()["now"], "B");
    for id in 10..=14 {
        state.publish_probes(&[sample(&a, id, Some(10))]);
    }
    assert_eq!(state.group_info("Auto").unwrap()["now"], "A");
}

#[tokio::test]
async fn a_pin_survives_a_reload_and_unpinning_uses_the_preserved_history() {
    let (state, a, b) = fixture().await;
    state.select("Auto", Some("A".into())).unwrap();
    state.publish_probes(&[sample(&a, 1, None), sample(&b, 2, Some(50))]);
    assert_eq!(state.group_info("Auto").unwrap()["now"], "A");
    state.publish_probes(&[sample(&a, 3, Some(10))]);
    state
        .reload(PROFILE.replace("tolerance: 5", "tolerance: 10").as_bytes())
        .unwrap();
    assert_eq!(state.group_info("Auto").unwrap()["fixed"], "A");
    state.select("Auto", None).unwrap();
    assert_eq!(state.group_info("Auto").unwrap()["now"], "B");

    state.set_egress(None).unwrap();
    state.publish_probes(&[sample(&a, 4, Some(10))]);
    assert_eq!(status(&state)["groups"][0]["nodes"][0]["tested"], false);
}

const SERVICE: &str = "域名策略 · OpenAI / Codex";

fn service_profile(members: &str, port: u16) -> String {
    format!(
        r#"x-fastway-optimized: true
proxies:
  - {{name: A, type: http, server: 127.0.0.1, port: {port}}}
  - {{name: B, type: http, server: 127.0.0.1, port: {port}}}
  - {{name: C, type: http, server: 127.0.0.1, port: 3}}
  - {{name: D, type: http, server: 127.0.0.1, port: 4}}
  - {{name: E, type: http, server: 127.0.0.2, port: 5}}
  - {{name: F, type: http, server: 127.0.0.2, port: 6}}
  - {{name: G, type: http, server: 127.0.0.3, port: 7}}
  - {{name: H, type: http, server: 127.0.0.4, port: 8}}
proxy-groups: [{{name: {SERVICE}, type: url-test, proxies: [{members}]}}]"#
    )
}

async fn service_fixture(members: &str) -> (State, Vec<ProbeKey>) {
    let source = service_profile(members, 1);
    let profile = CompiledProfile::parse(source.as_bytes()).unwrap();
    let state = State::new(profile, ".".into(), ".".into(), 0, false)
        .await
        .unwrap();
    let keys = state.catalog.read().unwrap().group_keys(SERVICE).unwrap();
    (state, keys)
}

fn scan(state: &State, ready: &[ProbeKey]) -> Option<ServiceScan> {
    ServiceScan::new(&state.catalog.read().unwrap(), ready)
}

fn route(state: &State, name: &str, host: &str, port: u16) -> (Option<Lane>, Vec<u64>) {
    let catalog = state.catalog.read().unwrap();
    let mut routes = ArrayVec::new();
    let lane = catalog.routes_for(
        catalog.resolve(name).unwrap(),
        &Destination::new(host, port).unwrap(),
        &mut routes,
    );
    let ids = routes
        .iter()
        .filter_map(|route| match route {
            Route::Node(node) => Some(node.id),
            _ => None,
        })
        .collect();
    (lane, ids)
}

fn confirm(
    state: &State,
    keys: &[ProbeKey],
    start: u64,
    chat: &[[u64; 3]],
    website: &[[u64; 3]],
) -> ServiceScan {
    for i in 0..3 {
        let samples = keys
            .iter()
            .zip(chat)
            .map(|(k, values)| sample(k, start + i as u64, Some(values[i])))
            .collect::<Vec<_>>();
        state.publish_probes(&samples);
    }
    let mut round = scan(state, keys).unwrap();
    for c in &mut round.candidates {
        c.website = website[c.member].map(Some);
    }
    round
}

#[tokio::test]
async fn shortlist_limits_scan_to_fresh_healthy_members_and_samples_another_ingress() {
    let (state, keys) = service_fixture("A, B, C, D, E").await;
    state.publish_probes(&[
        sample(&keys[0], 1, Some(100)),
        sample(&keys[1], 2, Some(110)),
        sample(&keys[2], 3, Some(120)),
        sample(&keys[3], 4, Some(130)),
        sample(&keys[4], 5, Some(140)),
    ]);
    let candidates = |ready: &[ProbeKey]| {
        scan(&state, ready)
            .unwrap()
            .candidates
            .into_iter()
            .map(|c| c.member)
            .collect::<Vec<_>>()
    };
    assert_eq!(candidates(&keys), [0, 1, 2, 4]);
    assert_eq!(candidates(&keys[2..]), [2, 3, 4]);
    state.publish_probes(&[
        sample(&keys[4], 6, Some(1500)),
        sample(&keys[4], 7, Some(1500)),
    ]);
    assert_eq!(candidates(&keys), [0, 1, 2, 3]);
    state.publish_probes(&[sample(&keys[0], 8, None), sample(&keys[4], 9, None)]);
    assert_eq!(candidates(&keys), [1, 2, 3]);
    assert!(scan(&state, &keys[..2]).is_none());
}

#[tokio::test]
async fn shortlist_keeps_both_leaders_and_uses_other_ingresses_in_score_order() {
    let (state, keys) = service_fixture("A, B, C, D, E, F, G, H").await;
    for (i, key) in keys.iter().enumerate() {
        state.publish_probes(&[sample(key, 1, Some(100 + i as u64))]);
    }
    let members = || {
        scan(&state, &keys)
            .unwrap()
            .candidates
            .into_iter()
            .map(|c| c.member)
            .collect::<Vec<_>>()
    };
    assert_eq!(members(), [0, 1, 4, 6]);
    state.publish_probes(&[sample(&keys[5], 2, Some(90))]);
    assert_eq!(members(), [5, 0, 6, 7]);
}

#[tokio::test]
async fn website_weighs_the_slowest_response_more_than_chat() {
    let (state, keys) = service_fixture("A, B").await;
    let samples = [[1200, 700, 720], [900; 3]];
    confirm(&state, &keys, 1, &samples, &samples).publish(&mut state.catalog.write().unwrap());
    let snapshot = status(&state);
    assert_eq!(snapshot["groups"][0]["current"], "A");
    assert_eq!(snapshot["groups"][0]["website"], "B");
}

#[tokio::test]
async fn confirmed_routes_keep_sessions_together_and_rebalance_public_assets() {
    let (state, keys) = service_fixture("A, B, C, D, E").await;
    let chat = [
        [480, 1112, 1200],
        [732, 728, 720],
        [700, 700, 1300],
        [800; 3],
        [820; 3],
    ];
    let web = [[1667; 3], [798; 3], [220, 1200, 1300], [999; 3], [815; 3]];
    confirm(&state, &keys, 1, &chat, &web).publish(&mut state.catalog.write().unwrap());
    assert_eq!(status(&state)["groups"][0]["current"], "B");
    assert_eq!(state.group_info(SERVICE).unwrap()["now"], "B");
    for host in [
        "chatgpt.com",
        "api.openai.com",
        "auth.openai.com",
        "codex.openai.com",
        "account.chatgpt.com",
    ] {
        let (lane, ids) = route(&state, SERVICE, host, 443);
        assert_eq!(lane, Some(Lane::Chat));
        assert_eq!(ids[0], keys[1].entry);
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 3);
    }
    for host in [
        "openai.com",
        "www.openai.com",
        "developers.openai.com",
        "CDN.OAISTATIC.COM.",
        "files.oaiusercontent.com",
        "cdn.openaimerge.com",
    ] {
        let (lane, ids) = route(&state, SERVICE, host, 443);
        assert_eq!(lane, Some(Lane::Website));
        assert_eq!(ids[0], keys[4].entry);
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 3);
    }
    for (host, port) in [
        ("openai.com", 80),
        ("notopenai.com", 443),
        ("openai.com.example", 443),
    ] {
        assert_eq!(route(&state, SERVICE, host, port).0, None);
    }
    for target in ["DIRECT", "REJECT", "C"] {
        assert_eq!(route(&state, target, "openai.com", 443).0, None);
    }
    let web = [[1200; 3], [500; 3], [1000; 3], [999; 3], [1250; 3]];
    confirm(&state, &keys, 4, &chat, &web).publish(&mut state.catalog.write().unwrap());
    assert_eq!(
        route(&state, SERVICE, "openai.com", 443).1[0],
        keys[1].entry
    );
    state.publish_probes(&[sample(&keys[1], 7, None)]);
    assert!(state.catalog.read().unwrap().service.is_none());
}

#[tokio::test]
async fn service_preserves_close_chat_scores_and_never_prefers_failed_website_checks() {
    let (state, keys) = service_fixture("A, E").await;
    for (start, a, expected) in [(1, 110, 1), (4, 98, 1), (7, 50, 0)] {
        let mut round = confirm(
            &state,
            &keys,
            start,
            &[[a; 3], [100; 3]],
            &[[10; 3], [120; 3]],
        );
        round
            .candidates
            .iter_mut()
            .find(|c| c.member == 0)
            .unwrap()
            .website[1] = None;
        round.publish(&mut state.catalog.write().unwrap());
        assert_eq!(
            route(&state, SERVICE, "chatgpt.com", 443).1[0],
            keys[expected].entry
        );
        assert_eq!(
            route(&state, SERVICE, "openai.com", 443).1[0],
            keys[1].entry
        );
    }
}

#[tokio::test]
async fn changed_policy_or_network_cannot_publish_an_obsolete_service_scan() {
    let (state, keys) = service_fixture("A, B, C, D").await;
    let pending = || scan(&state, &keys).unwrap();
    let stale = |round: ServiceScan| {
        round.publish(&mut state.catalog.write().unwrap());
        assert!(state.catalog.read().unwrap().service.is_none());
    };
    confirm(&state, &keys, 1, &[[100; 3]; 4], &[[150; 3]; 4])
        .publish(&mut state.catalog.write().unwrap());
    for mode in [Mode::Direct, Mode::Global] {
        let round = pending();
        state.set_mode(mode);
        stale(round);
        assert!(scan(&state, &keys).is_none());
        state.set_mode(Mode::Rule);
    }
    let round = pending();
    state.select(SERVICE, Some("C".into())).unwrap();
    assert!(scan(&state, &keys).is_none());
    assert_eq!(
        route(&state, SERVICE, "openai.com", 443),
        (None, vec![keys[2].entry])
    );
    state.select(SERVICE, None).unwrap();
    stale(round);
    let round = pending();
    state.publish_probes(&[sample(&keys[0], 4, Some(100))]);
    stale(round);
    let source = service_profile("A, B, C, D", 1);
    for extra in [
        "DOMAIN,openai.com,DIRECT",
        "DOMAIN,chatgpt.com,REJECT",
        "IP-CIDR,1.0.0.0/8,DIRECT",
    ] {
        let round = pending();
        state
            .reload(format!("{source}\nrules: ['{extra}', 'MATCH,{SERVICE}']").as_bytes())
            .unwrap();
        assert!(scan(&state, &keys).is_none());
        state.reload(source.as_bytes()).unwrap();
        stale(round);
    }
    let round = pending();
    state.set_egress(None).unwrap();
    stale(round);
    assert!(scan(&state, &keys).is_none());
}

#[tokio::test]
async fn replacing_a_provider_with_identical_names_requires_fresh_measurements() {
    use crate::state::providers::ProviderData;
    let source = service_profile("A, B", 1);
    let inline = CompiledProfile::parse(source.as_bytes()).unwrap();
    let profile = Arc::new(CompiledProfile::parse(format!(
        "x-fastway-optimized: true\nproxy-providers: {{p: {{type: file, path: nodes}}}}\nproxy-groups: [{{name: {SERVICE}, type: url-test, use: [p]}}]"
    ).as_bytes()).unwrap());
    let egress = Arc::new(crate::egress::configure(None).unwrap());
    let build = |previous: Option<&Catalog>| {
        let provider = ProviderData {
            digest: [0; 32],
            skipped: 0,
            entries: inline
                .profile
                .proxies
                .iter()
                .take(2)
                .map(|n| Entry::new(n, Some("p".into())))
                .collect(),
            updated_at: std::time::SystemTime::now(),
            usage: None,
        };
        Catalog::build(
            profile.clone(),
            [("p".into(), Arc::new(provider))].into(),
            egress.clone(),
            previous,
        )
        .unwrap()
    };
    let mut old = build(None);
    let keys = old.group_keys(SERVICE).unwrap();
    for id in 1..=3 {
        old.record_probes(&[
            sample(&keys[0], id, Some(100)),
            sample(&keys[1], id, Some(105)),
        ]);
    }
    ServiceScan::new(&old, &keys).unwrap().publish(&mut old);
    assert!(old.service.is_some());
    let pending = ServiceScan::new(&old, &keys).unwrap();
    let mut new = build(Some(&old));
    pending.publish(&mut new);
    assert!(new.service.is_none());
    assert!(new.history.is_empty());
    assert!(ServiceScan::new(&new, &keys).is_none());
}

#[tokio::test]
async fn special_groups_and_custom_probes_do_not_add_service_traffic() {
    let (state, keys) = service_fixture("A, B, C").await;
    state.publish_probes(&[sample(&keys[0], 1, Some(10)), sample(&keys[1], 2, Some(20))]);
    assert!(scan(&state, &keys).is_some());
    let source = service_profile("A, B, C", 1);
    for changed in [
        service_profile("A", 1),
        service_profile("A, B, DIRECT", 1),
        service_profile("A, B, REJECT", 1),
        source.replace("url-test", "fallback"),
        source.replace("url-test", "url-test, url: 'https://custom.invalid/'"),
        source.replace("url-test", "url-test, expected-status: 302"),
        source.replace("url-test", "url-test, filter: '^A$'"),
        source.replace(
            "A, B, C]",
            "A, B, Inner]}, {name: Inner, type: select, proxies: [C]",
        ),
        source.replace("optimized: true", "optimized: false"),
    ] {
        state.reload(changed.as_bytes()).unwrap();
        let fresh = state.catalog.read().unwrap().group_keys(SERVICE).unwrap();
        for k in &fresh {
            state.publish_probes(&[sample(k, 3, Some(10))]);
        }
        assert!(scan(&state, &fresh).is_none(), "{changed}");
    }
}

#[tokio::test]
async fn scheduled_scans_recheck_both_lanes_and_manual_probes_stay_single() {
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let source = service_profile("A, B", port);
    let mut profile = CompiledProfile::parse(source.as_bytes()).unwrap();
    profile.groups[0].config.url = Some("http://probe.test/".into());
    let state = State::new(profile, ".".into(), ".".into(), 0, false)
        .await
        .unwrap();
    let hits = Arc::new([
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    ]);
    let counter = hits.clone();
    let server = tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(socket);
            let mut status = "200 OK";
            for connect in [true, false] {
                let mut line = String::new();
                loop {
                    line.clear();
                    assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                    if line.starts_with("HEAD /codex/ ") {
                        counter[2].fetch_add(1, Ordering::Relaxed);
                    } else if line.starts_with("GET ") || line.starts_with("HEAD ") {
                        let site =
                            line.starts_with("GET /robots.txt ") || line.starts_with("HEAD / ");
                        let n = counter[usize::from(site)].fetch_add(1, Ordering::Relaxed);
                        if site && n >= 12 {
                            status = "503 Down";
                        }
                    }
                    if line == "\r\n" {
                        break;
                    }
                }
                let response = if connect {
                    "200 Connection Established"
                } else {
                    status
                };
                stream
                    .write_all(format!("HTTP/1.1 {response}\r\n\r\n").as_bytes())
                    .await
                    .unwrap();
            }
        }
    });
    let keys = state.catalog.read().unwrap().group_keys(SERVICE).unwrap();
    let mut checks = ServiceChecks::new();
    for spec in [&mut checks.codex, &mut checks.robots, &mut checks.homepage] {
        spec.url.set_scheme("http").unwrap();
        spec.url.set_host(Some("site.test")).unwrap();
    }
    let counts = || hits.each_ref().map(|count| count.load(Ordering::Relaxed));
    for expected in [[6, 6, 2], [12, 12, 4], [18, 14, 6]] {
        state.run_probes(&keys, None).await;
        state.recheck_service(&keys, &checks).await;
        assert_eq!(counts(), expected);
        assert_eq!(
            route(&state, SERVICE, "chatgpt.com", 443).0,
            Some(Lane::Chat)
        );
        let site = route(&state, SERVICE, "openai.com", 443).0;
        assert_eq!(site, (expected[1] <= 12).then_some(Lane::Website));
    }
    state.set_egress(None).unwrap();
    state.probe_group(SERVICE).await.unwrap();
    assert_eq!(counts(), [20, 14, 6]);
    server.abort();
}

async fn mux_fixture(port: u16) -> Result<(State, Vec<ProbeKey>, Arc<MuxConnector>)> {
    let source = service_profile("A, B", port).replace(
        "type: http,",
        "type: vless, uuid: 00aabbcc-ddee-4477-8800-112233445566,",
    );
    let profile = CompiledProfile::parse(source.as_bytes())?;
    let pool = MuxConnector::new(&profile.profile.proxies[0], Duration::from_millis(500)).unwrap();
    let state = State::new(profile, ".".into(), ".".into(), 0, true).await?;
    let keys = state.catalog.read().unwrap().group_keys(SERVICE).unwrap();
    Ok((state, keys, pool))
}

#[tokio::test]
async fn qualified_mux_cannot_hide_a_slow_or_failed_plain_page_request() -> Result<()> {
    for (chat, head, mux, expected) in [
        (160, Some(160), 60, "B"),
        (130, Some(260), 60, "B"),
        (100, None, 60, "B"),
        (100, Some(100), 150, "A"),
    ] {
        let (state, keys, pool) = mux_fixture(1).await?;
        let mut round = confirm(&state, &keys, 1, &[[chat; 3], [110; 3]], &[[150; 3]; 2]);
        for c in &mut round.candidates {
            c.codex = if c.member == 0 { head } else { Some(110) };
            if c.member == 0 {
                c.mux = Some((mux, pool.clone()));
            }
        }
        round.publish(&mut state.catalog.write().unwrap());
        assert_eq!(
            status(&state)["groups"][0]["current"],
            expected,
            "{chat} {head:?} {mux}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn service_mux_shares_a_parent_falls_back_at_capacity_and_obeys_pins() -> Result<()> {
    use tokio::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (state, keys, pool) = mux_fixture(listener.local_addr()?.port()).await?;
    let mut round = confirm(
        &state,
        &keys,
        1,
        &[[130; 3], [110; 3]],
        &[[160; 3], [100; 3]],
    );
    round
        .candidates
        .iter_mut()
        .find(|c| c.member == 0)
        .unwrap()
        .mux = Some((80, pool.clone()));
    round.publish(&mut state.catalog.write().unwrap());
    let first = status(&state);
    let group = &first["groups"][0];
    assert_eq!(group["current"], "A");
    assert_eq!(group["website"], "B");
    assert_eq!(group["multiplexed"], true);
    let chat = Destination::new("chatgpt.com", 443)?;
    let api = state
        .connect(&Destination::new("api.openai.com", 443)?)
        .await?;
    assert!(api.trace.unwrap().multiplexed);
    api.refill.unwrap().start();
    let (parent, _) = timeout(Duration::from_secs(1), listener.accept()).await??;
    let sibling = state
        .connect(&Destination::new("api.openai.com", 443)?)
        .await?;
    assert!(sibling.trace.unwrap().multiplexed);
    sibling.refill.unwrap().start();
    drop(sibling.stream);
    assert!(
        timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
    let page = state.connect(&chat).await?;
    assert!(!page.trace.as_ref().unwrap().multiplexed);
    assert!(page.refill.is_some());
    let (_page, _) = timeout(Duration::from_secs(1), listener.accept()).await??;
    let mut streams = vec![api.stream];
    for i in 1..5 {
        let opened = state.connect(&chat).await?;
        assert!(opened.refill.is_none());
        let trace = opened.trace.unwrap();
        assert_eq!(trace.chain, ["A", SERVICE]);
        assert_eq!(trace.multiplexed, i < 4);
        streams.push(opened.stream);
    }
    let (_plain, _) = timeout(Duration::from_secs(1), listener.accept()).await??;
    assert!(pool.healthy());
    streams.truncate(1);
    drop(page);
    for host in [
        "chatgpt.com",
        "www.chatgpt.com",
        "chat.openai.com",
        "codex.openai.com",
    ] {
        let next = state.connect(&Destination::new(host, 443)?).await?;
        assert!(!next.trace.unwrap().multiplexed);
        assert!(state.connect(&chat).await?.trace.unwrap().multiplexed);
    }
    let website = state.connect(&Destination::new("openai.com", 443)?).await?;
    assert!(website.refill.is_some());
    let trace = website.trace.unwrap();
    assert_eq!(trace.chain, ["B", SERVICE]);
    assert!(!trace.multiplexed);
    streams[0].write_all(b"request").await?;
    drop(parent);
    let mut response = [0; 1];
    let _ = timeout(Duration::from_secs(2), streams[0].read(&mut response)).await?;
    assert!(!pool.healthy());
    let versions =
        serde_json::from_value(serde_json::json!({"catalog": first["catalogRevision"]}))?;
    let delta = serde_json::to_value(state.snapshot(versions))?;
    assert_eq!(delta["groups"][0]["multiplexed"], false);
    assert!(!state.connect(&chat).await?.trace.unwrap().multiplexed);
    state.select(SERVICE, Some("B".into()))?;
    let pinned = state.connect(&chat).await?.trace.unwrap();
    assert_eq!(pinned.chain, ["B", SERVICE]);
    assert!(!pinned.multiplexed);
    assert!(status(&state)["groups"][0].get("website").is_none());
    Ok(())
}

#[tokio::test]
async fn disabling_mux_invalidates_an_inflight_trial() {
    let (state, keys) = service_fixture("A, B").await;
    let pending = confirm(&state, &keys, 1, &[[100; 3]; 2], &[[150; 3]; 2]);
    let updated = format!("x-fastway-mux: false\n{}", service_profile("A, B", 1));
    state.reload(updated.as_bytes()).unwrap();
    pending.publish(&mut state.catalog.write().unwrap());
    assert!(state.catalog.read().unwrap().service.is_none());
    let next = scan(&state, &keys).unwrap();
    assert!(state.qualify_mux(&next).await.is_none());
    next.publish(&mut state.catalog.write().unwrap());
    assert_eq!(status(&state)["groups"][0]["multiplexed"], false);
}

#[tokio::test]
async fn codex_head_influences_only_the_account_route_and_can_fail_everywhere() {
    let (state, keys) = service_fixture("A, B").await;
    for (start, head_a, head_b, expected) in [
        (1, None, Some(190), "B"),
        (4, Some(95), Some(480), "A"),
        (7, None, None, "A"),
    ] {
        let mut round = confirm(
            &state,
            &keys,
            start,
            &[[100; 3], [110; 3]],
            &[[240; 3], [160; 3]],
        );
        for c in &mut round.candidates {
            c.codex = if c.member == 0 { head_a } else { head_b };
        }
        round.publish(&mut state.catalog.write().unwrap());
        let s = status(&state);
        assert_eq!(s["groups"][0]["current"], expected);
        assert_eq!(s["groups"][0]["website"], "B");
        assert_eq!(s["groups"][0]["nodes"][0]["delay"], 100);
    }
}
