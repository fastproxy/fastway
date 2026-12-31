use super::*;
use crate::state::{
    DownloadWatch,
    adaptive::{Observation, next_id},
    private::TrafficClass,
};

const CONFIG: &str = r#"
proxies:
  - {name: A, type: http, server: 127.0.0.1, port: 1}
  - {name: B, type: socks5, server: 127.0.0.1, port: 2, udp: true}
  - {name: C, type: socks5, server: 127.0.0.1, port: 3, udp: true}
proxy-groups:
  - {name: Smart, type: adaptive, proxies: [A, B, C], tolerance: 5, empty-fallback: REJECT}
  - {name: Other, type: adaptive, proxies: [A, B]}
"#;

async fn fixture() -> (State, Vec<ProbeKey>) {
    let config = CompiledProfile::parse(CONFIG.as_bytes()).unwrap();
    let state = State::new(config, ".".into(), ".".into(), 0, false)
        .await
        .unwrap();
    let keys = state.catalog.read().unwrap().group_keys("Smart").unwrap();
    (state, keys)
}

fn choose(state: &State, host: &str, expected: &str) -> Observation {
    let catalog = state.routing_catalog();
    let target = catalog.resolve("Smart").unwrap();
    assert!(!catalog.can_race(target));
    let (route, observation) = catalog
        .adaptive_route(target, &Destination::new(host, 443).unwrap())
        .unwrap();
    assert!(matches!(route, Route::Node(entry) if entry.key.name.as_ref() == expected));
    observation
}

fn setup(state: &State, node: &str, delay: Option<u64>) {
    let observation = choose(state, "sample.org", node);
    state
        .catalog
        .write()
        .unwrap()
        .record_setup(&observation, delay.map(Duration::from_millis));
}

fn udp(state: &State) -> Option<Route> {
    let catalog = state.catalog.read().unwrap();
    catalog.udp_route(catalog.resolve("Smart").unwrap(), false)
}

#[tokio::test]
async fn all_failed_paths_recover_only_on_a_new_success_even_with_unchanged_score() {
    let (state, keys) = fixture().await;
    let [a, b, c] = keys.as_slice() else {
        unreachable!()
    };
    state.publish_probes(&[
        sample(a, next_id(), Some(10)),
        sample(b, next_id(), None),
        sample(c, next_id(), None),
    ]);
    let stale = sample(a, next_id(), Some(10));
    setup(&state, "A", None);
    setup(&state, "A", Some(10));
    setup(&state, "A", None);
    let old = choose(&state, "sample.org", "A");
    setup(&state, "A", None);
    state.publish_probes(&[stale]);
    let failed = status(&state);
    let group = &failed["groups"][0];
    assert_eq!(group["current"], "REJECT");
    assert!(group["bulkCurrent"].is_null());
    assert_eq!(group["nodes"][0]["available"], true);
    assert_eq!(group["nodes"][0]["excluded"], true);
    assert_eq!(failed["groups"][1]["current"], "A");
    assert!(matches!(udp(&state), Some(Route::Reject)));
    assert!(matches!(
        state
            .connect(&Destination::new("sample.org", 443).unwrap())
            .await,
        Err(crate::state::DialError::Denied)
    ));
    let recovery = sample(a, next_id(), Some(10));
    state.select("Smart", Some("A".into())).unwrap();
    setup(&state, "A", Some(10));
    state.select("Smart", None).unwrap();
    assert_eq!(status(&state)["groups"][0]["current"], "REJECT");
    state.publish_probes(&[recovery]);
    state.catalog.write().unwrap().record_setup(&old, None);
    let recovered = status(&state);
    assert_ne!(failed["catalogRevision"], recovered["catalogRevision"]);
    assert_eq!(recovered["groups"][0]["current"], "A");
    assert_eq!(recovered["groups"][0]["nodes"][0]["excluded"], false);
    setup(&state, "A", None);
    choose(&state, "sample.org", "A");
}

#[tokio::test]
async fn temporary_exclusion_preserves_the_rule_target_across_reload() {
    let (state, keys) = fixture().await;
    for key in keys {
        state.publish_probes(&[sample(&key, next_id(), None)]);
    }
    let rules = format!("{CONFIG}\nrules: ['MATCH,Other']");
    state.reload(rules.as_bytes()).unwrap();
    assert!(status(&state)["groups"][1]["current"].is_null());
    assert!(
        state
            .connect(&Destination::new("sample.org", 443).unwrap())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn udp_and_pins_honor_exclusion_and_the_group_policy() {
    let (state, keys) = fixture().await;
    assert!(matches!(udp(&state), Some(Route::Node(n)) if &*n.key.name == "B"));
    state.publish_probes(&[sample(&keys[1], next_id(), None)]);
    assert!(matches!(udp(&state), Some(Route::Node(n)) if &*n.key.name == "C"));
    state.select("Smart", Some("B".into())).unwrap();
    choose(&state, "sample.org", "B");
    assert!(matches!(udp(&state), Some(Route::Node(n)) if &*n.key.name == "B"));
    state.select("Smart", Some("A".into())).unwrap();
    assert!(matches!(udp(&state), Some(Route::Reject)));
    state.select("Smart", None).unwrap();
    state
        .reload(
            CONFIG
                .replace("tolerance: 5", "disable-udp: true")
                .as_bytes(),
        )
        .unwrap();
    assert!(matches!(udp(&state), Some(Route::Reject)));
}

#[tokio::test]
async fn adaptive_uses_a_default_margin_but_allows_an_explicit_zero() {
    let (state, keys) = fixture().await;
    state
        .reload(CONFIG.replace("tolerance: 5, ", "").as_bytes())
        .unwrap();
    state.publish_probes(&[sample(&keys[1], next_id(), Some(55))]);
    state.publish_probes(&[sample(&keys[0], next_id(), Some(15))]);
    choose(&state, "sample.org", "B");
    state
        .reload(CONFIG.replace("tolerance: 5", "tolerance: 0").as_bytes())
        .unwrap();
    choose(&state, "sample.org", "A");
}

#[tokio::test]
async fn latency_combines_real_setups_and_probes_with_tolerance_and_discards_stale_results() {
    let (state, keys) = fixture().await;
    state.publish_probes(&[sample(&keys[1], next_id(), Some(20))]);
    choose(&state, "sample.org", "B");
    state.publish_probes(&[sample(&keys[0], next_id(), Some(17))]);
    setup(&state, "B", Some(20));
    setup(&state, "B", Some(100));
    choose(&state, "sample.org", "A");
    setup(&state, "A", None);
    let late = choose(&state, "sample.org", "A");
    state
        .reload(CONFIG.replace("tolerance: 5", "tolerance: 1").as_bytes())
        .unwrap();
    state.catalog.write().unwrap().record_setup(&late, None);
    setup(&state, "A", None);
    choose(&state, "sample.org", "B");
    state
        .reload(
            CONFIG
                .replace("tolerance: 5", "expected-status: 201")
                .as_bytes(),
        )
        .unwrap();
    choose(&state, "sample.org", "A");
    setup(&state, "A", None);
    setup(&state, "A", None);
    choose(&state, "sample.org", "B");
    state.set_egress(None).unwrap();
    state.publish_probes(&[sample(&keys[0], next_id(), None)]);
    choose(&state, "sample.org", "A");
}

#[tokio::test(start_paused = true)]
async fn sustained_downloads_choose_a_separate_winner_without_changing_ai_or_unknown_hosts() {
    let (state, keys) = fixture().await;
    let host = "sample.org";
    let target = Destination::new(host, 443).unwrap();
    state.publish_probes(&[
        sample(&keys[0], next_id(), Some(10)),
        sample(&keys[1], next_id(), Some(100)),
    ]);
    for (label, seconds) in [("A", 4), ("B", 1)] {
        state.select("Smart", Some(label.into())).unwrap();
        let plan = choose(&state, host, label);
        let mut watch = DownloadWatch::adaptive(&state.catalog, plan, &target);
        watch.received(8 * 1024 * 1024 - 1);
        tokio::time::advance(Duration::from_secs(seconds)).await;
        watch.received(1);
    }
    state.select("Smart", None).unwrap();
    let group = &status(&state)["groups"][0];
    assert_eq!(group["current"], "A");
    assert_eq!(group["bulkCurrent"], "B");
    assert_eq!(choose(&state, host, "B").traffic, TrafficClass::Learned);
    choose(&state, "cdn.googlevideo.com", "B");
    choose(&state, "files.pythonhosted.org", "B");
    choose(&state, "chatgpt.com", "A");
    choose(&state, "news.sample.org", "A");
    tokio::time::advance(Duration::from_secs(601)).await;
    choose(&state, host, "A");
    choose(&state, "cdn.googlevideo.com", "B");
    state.publish_probes(&[sample(&keys[1], next_id(), None)]);
    choose(&state, "cdn.googlevideo.com", "A");
    state.publish_probes(&[sample(&keys[1], next_id(), Some(100))]);
    choose(&state, "cdn.googlevideo.com", "B");
    tokio::time::advance(Duration::from_secs(1200)).await;
    choose(&state, "cdn.googlevideo.com", "A");
    assert_eq!(status(&state)["groups"][0]["bulkCurrent"], "A");
    assert!(state.routing_catalog().expirations.is_empty());
}

#[tokio::test(start_paused = true)]
async fn passive_setup_history_expires_independently_of_probe_interval() {
    let (state, keys) = fixture().await;
    state.publish_probes(&[
        sample(&keys[0], next_id(), Some(10)),
        sample(&keys[1], next_id(), Some(25)),
    ]);
    setup(&state, "A", Some(20));
    tokio::time::advance(Duration::from_secs(60)).await;
    setup(&state, "A", Some(400));
    choose(&state, "sample.org", "B");
    tokio::time::advance(Duration::from_secs(1741)).await;
    choose(&state, "sample.org", "B");
    assert_eq!(state.routing_catalog().expirations.len(), 1);
    tokio::time::advance(Duration::from_secs(60)).await;
    assert_eq!(status(&state)["groups"][0]["current"], "A");
}
