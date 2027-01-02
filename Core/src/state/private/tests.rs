use std::time::Duration;

use super::*;
use Transport::{H1, H2, Hy2};
use tokio::time::advance;

fn measured(download: f64, upload: f64, ttfb: f64, jitter: f64) -> Sample {
    Sample {
        at: 10,
        attempts: 5,
        successes: 5,
        ttfb_ms: Some(ttfb),
        jitter_ms: Some(jitter),
        download_mbps: Some(download),
        upload_mbps: Some(upload),
        ..Sample::default()
    }
}

fn set(controller: &Controller, mode: &str, kind: Option<Transport>) {
    let policy = Policy::parse(mode, kind.map(Transport::id)).unwrap();
    controller.0.lock().unwrap().select(policy);
}

fn compare(controller: &Controller, samples: &[(Transport, Sample)]) {
    let (token, _) = controller.begin(samples.len()).unwrap();
    for &(kind, sample) in samples {
        controller.publish(&token, kind, sample);
    }
    controller.finish(&token, samples.to_vec());
}

fn snapshot(controller: &Controller) -> Snapshot {
    controller.0.lock().unwrap().snapshot()
}

fn row(snapshot: &Snapshot, kind: Transport) -> &Row {
    snapshot.rows.iter().find(|r| r.id == kind.id()).unwrap()
}

#[test]
fn default_and_manual_are_distinct_even_for_h2() {
    let controller = Controller::new(8443, 443, None);
    let pick = controller.choice();
    assert!(pick.follows_profile());
    let initial = snapshot(&controller);
    assert_eq!(initial.configured, "h2");
    assert_eq!(initial.mode, "default");
    assert_eq!(initial.selected, "h2");
    assert_eq!(initial.negotiated, None);
    assert_eq!(initial.rows.len(), 21);
    assert!(!initial.rows.iter().any(|row| row.id == "wireguard"));
    controller.observe(pick, Ok((H1, false)));
    let fallback = snapshot(&controller);
    assert_eq!(fallback.negotiated, Some("http1"));
    assert_eq!(row(&fallback, H1).successes, 1);
    assert_eq!(row(&fallback, H2).successes, 0);
    set(&controller, "manual", Some(H2));
    let strict = controller.choice();
    assert!(!strict.follows_profile());
    controller.observe(pick, Ok((H1, false)));
    assert_eq!(snapshot(&controller).negotiated, None);
    controller.observe(strict, Ok((H2, true)));
    controller.observe(strict, Err(MtlsFailure::Connect));
    let after = snapshot(&controller);
    let h2 = row(&after, H2);
    assert_eq!(after.negotiated, Some("h2"));
    assert_eq!((h2.attempts, h2.successes, h2.reused), (2, 1, 1));
    assert_eq!(h2.last_failure, Some("connect"));
    set(&controller, "manual", Some(Hy2));
    compare(&controller, &[(H2, measured(100.0, 100.0, 1.0, 1.0))]);
    assert_eq!(controller.choice().transport, Hy2);
    assert!(!controller.choice().follows_profile());
    assert_eq!(snapshot(&controller).negotiated, None);
    controller.network_changed();
    assert_eq!(controller.choice().transport, Hy2);
    assert_eq!(row(&snapshot(&controller), H2).attempts, 0);
    set(&controller, "default", None);
    assert!(controller.choice().follows_profile());
}

#[test]
fn selection_does_not_guess_a_missing_or_unsupported_protocol() {
    for (mode, id) in [
        ("manual", None),
        ("manual", Some("invalid")),
        ("traffic", Some("h2")),
        ("manual", Some("H2")),
        ("default", Some("h2")),
        ("smart", Some("http1")),
        ("fast", None),
    ] {
        assert!(Policy::parse(mode, id).is_none());
    }
}

#[test]
fn ranking_matches_the_chosen_objective_and_ignores_partial_or_ipv4_only_data() {
    let controller = Controller::new(8443, 443, None);
    let baseline = measured(10.0, 2.0, 260.0, 2.0);
    let contender = measured(25.0, 7.0, 300.0, 60.0);
    let responsive = measured(3.0, 2.0, 80.0, 80.0);
    compare(
        &controller,
        &[
            (H2, baseline),
            (Hy2, contender),
            (H1, responsive),
            (Transport::Socks4, measured(1000.0, 1000.0, 0.1, 0.0)),
        ],
    );
    assert_eq!(controller.choice().transport, H2);
    for (mode, kind) in [
        ("fastest", Hy2),
        ("latency", H1),
        ("smart", Hy2),
        ("stable", H2),
    ] {
        set(&controller, mode, None);
        assert_eq!(controller.choice().transport, kind, "{mode}");
        assert!(!controller.choice().follows_profile());
    }
    let incomplete = Sample {
        upload_mbps: None,
        failure: Some("connect"),
        ..contender
    };
    compare(&controller, &[(H2, baseline), (Hy2, incomplete)]);
    set(&controller, "fastest", None);
    assert_eq!(controller.choice().transport, H2);
}

#[tokio::test(start_paused = true)]
async fn evidence_expires_and_a_new_winner_needs_a_margin_and_cooldown() {
    let controller = Controller::new(8443, 443, None);
    let regular = measured(10.0, 10.0, 100.0, 10.0);
    let noise = measured(10.3, 10.3, 100.0, 10.0);
    let fast = measured(30.0, 30.0, 100.0, 10.0);
    set(&controller, "fastest", None);
    compare(&controller, &[(H2, regular), (Hy2, noise)]);
    assert_eq!(controller.choice().transport, H2);
    compare(&controller, &[(H2, regular), (Hy2, fast)]);
    assert_eq!(controller.choice().transport, Hy2);
    compare(&controller, &[(H2, fast), (Hy2, regular)]);
    assert_eq!(controller.choice().transport, Hy2);
    let denied = Sample {
        attempts: 1,
        failure: Some("connect"),
        ..Sample::default()
    };
    compare(&controller, &[(H2, fast), (Hy2, denied)]);
    advance(Duration::from_secs(61)).await;
    assert_eq!(controller.choice().transport, Hy2);
    compare(&controller, &[(H2, fast), (Hy2, regular)]);
    assert_eq!(controller.choice().transport, H2);
    set(&controller, "default", None);
    compare(&controller, &[(H2, regular), (Hy2, fast)]);
    advance(Duration::from_secs(1801)).await;
    set(&controller, "fastest", None);
    assert_eq!(controller.choice().transport, H2);
    compare(&controller, &[(Hy2, fast), (H2, denied)]);
    assert_eq!(controller.choice().transport, H2);
}

#[tokio::test(start_paused = true)]
async fn automatic_choice_updates_after_hold_and_expires_without_a_new_comparison() {
    let controller = Controller::new(8443, 443, None);
    let regular = measured(10.0, 10.0, 100.0, 10.0);
    let fast = measured(30.0, 30.0, 100.0, 10.0);
    set(&controller, "manual", Some(Hy2));
    set(&controller, "fastest", None);
    compare(&controller, &[(H2, regular), (Hy2, fast)]);
    assert_eq!(controller.choice().transport, Hy2);
    compare(&controller, &[(H2, fast), (Hy2, regular)]);
    assert_eq!(controller.choice().transport, Hy2);
    advance(Duration::from_secs(61)).await;
    assert_eq!(controller.choice().transport, H2);
    compare(&controller, &[(H2, regular), (Hy2, fast)]);
    advance(Duration::from_secs(61)).await;
    assert_eq!(snapshot(&controller).selected, "hysteria2");
    advance(Duration::from_secs(1801)).await;
    assert_eq!(snapshot(&controller).selected, "h2");
    assert_eq!(controller.choice().transport, H2);
}

#[test]
fn single_flight_cancel_and_network_reset_reject_late_samples_and_active_observations() {
    let controller = Controller::new(8443, 443, None);
    set(&controller, "latency", None);
    let slow = measured(10.0, 10.0, 500.0, 20.0);
    let fast = measured(10.0, 10.0, 100.0, 10.0);
    let (old, running) = controller.begin(2).unwrap();
    assert!(running.running);
    assert!(controller.begin(2).is_none());
    controller.publish(&old, H2, slow);
    controller.0.lock().unwrap().cancel();
    assert!(old.is_cancelled());
    let cancelled = snapshot(&controller);
    assert!(!cancelled.running);
    assert_eq!((cancelled.completed, cancelled.total), (1, 2));
    let (current, _) = controller.begin(2).unwrap();
    controller.publish(&old, Hy2, fast);
    controller.finish(&old, vec![(H2, slow), (Hy2, fast)]);
    assert_eq!(snapshot(&controller).completed, 0);
    assert!(snapshot(&controller).running);
    assert_eq!(controller.choice().transport, H2);
    controller.publish(&current, H2, slow);
    controller.publish(&current, Hy2, fast);
    assert_eq!(controller.choice().transport, H2);
    controller.finish(&current, vec![(H2, slow), (Hy2, fast)]);
    assert_eq!(controller.choice().transport, Hy2);
    let previous = controller.choice();
    let (stale, _) = controller.begin(1).unwrap();
    controller.network_changed();
    assert!(stale.is_cancelled());
    controller.observe(previous, Ok((Hy2, true)));
    controller.publish(&stale, Hy2, fast);
    controller.finish(&stale, vec![(Hy2, fast)]);
    let reset = snapshot(&controller);
    assert!(!reset.running);
    assert_eq!(reset.mode, "latency");
    assert_eq!(reset.selected, "h2");
    assert_eq!(reset.negotiated, None);
    assert_eq!((reset.completed, reset.total), (0, 0));
    assert!(
        reset
            .rows
            .iter()
            .all(|r| r.attempts == 0 && r.history.is_empty())
    );
}

#[test]
fn history_is_bounded_oldest_first_and_never_counts_as_passive_traffic() {
    let controller = Controller::new(8443, 443, None);
    for at in 1..=12 {
        compare(
            &controller,
            &[(
                H2,
                Sample {
                    at,
                    ..measured(5.0, 4.0, 3.0, 2.0)
                },
            )],
        );
    }
    let snapshot = snapshot(&controller);
    let h2 = row(&snapshot, H2);
    assert_eq!((h2.attempts, h2.successes), (0, 0));
    assert_eq!(h2.history.len(), 8);
    assert_eq!(h2.history.front().unwrap().at, 5);
    assert_eq!(h2.history.back().unwrap().at, 12);
    let json = serde_json::to_value(snapshot).unwrap();
    let latest = &json["rows"][0]["history"][7];
    assert_eq!(latest["downloadMbps"], 5.0);
    assert_eq!(latest["uploadMbps"], 4.0);
    assert_eq!(latest["ttfbMs"], 3.0);
    assert_eq!(latest["jitterMs"], 2.0);
}

#[test]
fn automatic_choice_skips_ipv4_only_paths_for_ipv6_literals_without_changing_pins() {
    let v6 = Destination::new("2606:4700:4700::1111", 443).unwrap();
    let v4 = Destination::new("1.1.1.1", 443).unwrap();
    let routes = CancellationToken::new();
    for kind in [Transport::WireGuard, Transport::Socks4a] {
        let controller = Controller::new(8443, 443, Some(51821));
        compare(
            &controller,
            &[
                (H2, measured(10.0, 2.0, 150.0, 8.0)),
                (kind, measured(30.0, 8.0, 90.0, 2.0)),
            ],
        );
        set(&controller, "smart", None);
        assert_eq!(controller.choice_for(&v6).transport, H2);
        assert_eq!(controller.datagram_policy(&routes, &v6).0.transport, H2);
        assert_eq!(controller.choice_for(&v4).transport, kind);
        set(&controller, "manual", Some(kind));
        assert_eq!(controller.choice_for(&v6).transport, kind);
    }
}

#[test]
fn private_udp_ports_survive_network_change() {
    let controller = Controller::new(9443, 9444, None);
    controller.network_changed();
    let session = controller.0.lock().unwrap();
    assert_eq!(session.rows[&Transport::H3].udp_port, Some(9443));
    assert_eq!(session.rows[&Transport::Tuic].udp_port, Some(9443));
    assert_eq!(session.rows[&Hy2].udp_port, Some(9444));
    assert_eq!(session.rows[&H2].udp_port, None);
}

#[tokio::test(start_paused = true)]
async fn wireguard_is_opt_in_and_udp_flows_follow_the_active_choice_and_route() {
    use Transport::WireGuard;
    let controller = Controller::new(8443, 443, Some(51821));
    let routes = CancellationToken::new();
    let status = snapshot(&controller);
    assert_eq!(status.selected, "h2");
    assert_eq!(status.rows.len(), Transport::ALL.len());
    assert_eq!(status.rows[1].id, "wireguard");
    assert_eq!(row(&status, WireGuard).udp_port, Some(51821));
    let target = Destination::new("example.com", 443).unwrap();
    let (initial, tls) = controller.datagram_policy(&routes, &target);
    assert_eq!(initial.transport, H2);
    let samples = [
        (H2, measured(10.0, 2.0, 150.0, 8.0)),
        (WireGuard, measured(30.0, 8.0, 90.0, 2.0)),
    ];
    compare(&controller, &samples);
    assert!(controller.choice().follows_profile());
    set(&controller, "smart", None);
    assert_eq!(controller.choice().transport, WireGuard);
    assert!(tls.is_cancelled());
    let (choice, automatic) = controller.datagram_policy(&routes, &target);
    assert_eq!(choice.transport, WireGuard);
    advance(Duration::from_secs(1801)).await;
    let (expired, fallback) = controller.datagram_policy(&routes, &target);
    assert_eq!(expired.transport, H2);
    assert!(automatic.is_cancelled());
    assert!(!routes.is_cancelled());

    set(&controller, "manual", Some(WireGuard));
    controller.observe(controller.choice(), Ok((WireGuard, true)));
    let status = snapshot(&controller);
    assert_eq!(status.negotiated, Some("wireguard"));
    assert_eq!(row(&status, WireGuard).reused, 1);
    assert!(fallback.is_cancelled());
    let (selected, manual) = controller.datagram_policy(&routes, &target);
    assert_eq!(selected.transport, WireGuard);
    routes.cancel();
    assert!(manual.is_cancelled());
    let next = CancellationToken::new();
    let (_, rebound) = controller.datagram_policy(&next, &target);
    assert!(!rebound.is_cancelled());
    controller.network_changed();
    assert!(rebound.is_cancelled());
    assert_eq!(controller.choice().transport, WireGuard);
    let (_, active) = controller.datagram_policy(&next, &target);
    assert!(!active.is_cancelled());
    set(&controller, "default", None);
    assert!(active.is_cancelled());
    assert!(!next.is_cancelled());
    let (restored, current) = controller.datagram_policy(&next, &target);
    assert_eq!(restored.transport, H2);
    assert!(!current.is_cancelled());
}

#[tokio::test]
async fn domestic_and_lan_rules_resolve_before_the_private_gateway() {
    use crate::config::{CompiledProfile, Network};
    let profile = CompiledProfile::parse(
        br#"
x-fastway-domestic-direct: true
proxies:
  - {name: Private, type: fastway-mtls, server: 127.0.0.1, port: 443, network: h2}
proxy-groups:
  - {name: Personal, type: select, proxies: [Private]}
rules:
  - DOMAIN,local.googlevideo.com,DIRECT
  - DOMAIN,deny.googlevideo.com,REJECT
  - DOMAIN-SUFFIX,lan,DIRECT
  - IP-CIDR,192.168.0.0/16,DIRECT,no-resolve
  - IP-CIDR6,fc00::/7,DIRECT,no-resolve
  - MATCH,Personal
"#,
    )
    .unwrap();
    let egress = crate::egress::initial().unwrap();
    for (host, expected) in [
        ("www.example.cn", "DIRECT"),
        ("media.bilivideo.com", "DIRECT"),
        ("chat.deepseek.com", "DIRECT"),
        ("printer.lan", "DIRECT"),
        ("192.168.1.23", "DIRECT"),
        ("fd01::42", "DIRECT"),
        ("local.googlevideo.com", "DIRECT"),
        ("deny.googlevideo.com", "REJECT"),
        ("r1.googlevideo.com", "Personal"),
        ("api.openai.com", "Personal"),
    ] {
        let target = Destination::new(host, 443).unwrap();
        for network in [Network::Tcp, Network::Udp] {
            let (route, _, _) = profile
                .rule_target(&target, egress.resolver.as_ref(), None, network)
                .await
                .unwrap();
            assert_eq!(route, expected, "{host}");
        }
    }
}

#[test]
fn traffic_uses_web_hosts_for_both_networks_without_mutating_the_shared_choice() {
    use TrafficClass::{Ai, Download, General, Video};
    use Transport::WireGuard;
    let controller = Controller::new(8443, 443, Some(51821));
    let routes = CancellationToken::new();
    set(&controller, "traffic", None);
    let baseline = controller.choice();
    assert!(!baseline.follows_profile());
    assert_eq!(baseline.transport, H2);
    for (host, port, class, kind) in [
        ("r1.GoogleVideo.COM.", 443, Video, WireGuard),
        ("nflxvideo.net", 443, Video, WireGuard),
        ("video.twimg.com", 443, Video, WireGuard),
        (
            "release-assets.githubusercontent.com",
            443,
            Download,
            WireGuard,
        ),
        ("dl.google.com", 80, Download, WireGuard),
        ("mirror.downloads.sourceforge.net", 443, Download, WireGuard),
        ("chatgpt.com", 443, Ai, H2),
        ("googlevideo.com.api.openai.com", 443, Ai, H2),
        ("generativelanguage.googleapis.com", 443, Ai, H2),
        ("cdn.claude.ai", 443, Ai, H2),
        ("youtube.com", 443, General, H2),
        ("github.com", 443, General, H2),
        ("foo.cloudfront.net", 443, General, H2),
        ("notgooglevideo.com", 443, General, H2),
        ("googlevideo.com.example.com", 443, General, H2),
        ("googlevideo.com", 8443, General, H2),
        ("192.0.2.1", 443, General, H2),
        ("[2606:4700:4700::1111]", 443, General, H2),
        ("printer.lan", 443, General, H2),
    ] {
        let target = Destination::new(host, port).unwrap();
        let tcp = controller.choice_for(&target);
        let (udp, _) = controller.datagram_policy(&routes, &target);
        for choice in [tcp, udp] {
            assert_eq!(choice.epoch, baseline.epoch);
            assert_eq!(choice.traffic, Some(class), "{host}");
            assert_eq!(choice.transport, kind, "{host}");
        }
    }
    let video = Destination::new("googlevideo.com", 443).unwrap();
    let (_, token) = controller.datagram_policy(&routes, &video);
    let choice = controller.choice_for(&video);
    controller.observe(choice, Ok((WireGuard, true)));
    controller.observe(
        controller.choice_for(&Destination::new("chatgpt.com", 443).unwrap()),
        Err(MtlsFailure::Connect),
    );
    let json = serde_json::to_value(snapshot(&controller)).unwrap();
    assert_eq!(json["mode"], "traffic");
    assert_eq!(json["selected"], "h2");
    assert_eq!(json["negotiated"], "wireguard");
    assert_eq!(json["trafficClass"], "video");
    compare(
        &controller,
        &[
            (H2, measured(10., 5., 30., 2.)),
            (Hy2, measured(50., 5., 5., 1.)),
        ],
    );
    assert_eq!(controller.choice_for(&video).transport, WireGuard);
    assert!(!token.is_cancelled());
    set(&controller, "manual", Some(H2));
    assert!(token.is_cancelled());
    assert_eq!(controller.choice_for(&video).transport, H2);
    assert!(
        serde_json::to_value(snapshot(&controller))
            .unwrap()
            .get("trafficClass")
            .is_none()
    );
}

#[tokio::test(start_paused = true)]
async fn large_receives_only_affect_new_connections_to_the_exact_web_host_and_port() {
    use TrafficClass::{General, Learned};
    let controller = Controller::new(8443, 443, Some(51821));
    set(&controller, "traffic", None);
    let host = Destination::new("MEDIA.example.com.", 443).unwrap();
    let first = controller.choice_for(&host);
    let mut watch = controller.watch(first, &host);
    watch.received(8 * 1024 * 1024 - 1);
    assert_eq!(controller.choice_for(&host).traffic, Some(General));
    watch.received(1);
    assert_eq!(first.transport, H2);
    let later = Destination::new("media.example.com", 443).unwrap();
    let (udp, _) = controller.datagram_policy(&CancellationToken::new(), &later);
    assert_eq!(udp.transport, Transport::WireGuard);
    assert_eq!(controller.choice_for(&later).traffic, Some(Learned));
    for (other, port) in [
        ("media.example.com", 80),
        ("other.example.com", 443),
        ("sub.media.example.com", 443),
    ] {
        assert_eq!(
            controller
                .choice_for(&Destination::new(other, port).unwrap())
                .transport,
            H2
        );
    }
    advance(Duration::from_secs(599)).await;
    assert_eq!(controller.choice_for(&host).transport, Transport::WireGuard);
    watch.received(8 * 1024 * 1024);
    advance(Duration::from_secs(1)).await;
    assert_eq!(controller.choice_for(&host).transport, H2);
}

#[test]
fn learning_is_limited_to_the_current_policy_network_and_eligible_hosts() {
    let controller = Controller::new(8443, 443, Some(51821));
    set(&controller, "traffic", None);
    let watch = |target: &Destination| controller.watch(controller.choice_for(target), target);
    for (host, port) in [
        ("api.openai.com", 443),
        ("claude.ai", 443),
        ("cdn.example.com", 22),
        ("1.1.1.1", 443),
    ] {
        let target = Destination::new(host, port).unwrap();
        watch(&target).received(9 * 1024 * 1024);
        assert_eq!(controller.choice_for(&target).transport, H2);
    }
    let host = |i| Destination::new(&format!("cdn{i}.example.com"), 443).unwrap();
    for i in 0..129 {
        watch(&host(i)).received(9 * 1024 * 1024);
    }
    assert_eq!(controller.choice_for(&host(0)).transport, H2);
    assert_eq!(
        controller.choice_for(&host(1)).transport,
        Transport::WireGuard
    );
    let mut stale = watch(&host(0));
    controller.network_changed();
    stale.received(9 * 1024 * 1024);
    assert_eq!(controller.choice_for(&host(0)).transport, H2);
    assert_eq!(controller.choice_for(&host(1)).transport, H2);
    let mut stale = watch(&host(0));
    watch(&host(1)).received(9 * 1024 * 1024);
    set(&controller, "default", None);
    set(&controller, "traffic", None);
    stale.received(9 * 1024 * 1024);
    assert_eq!(controller.choice_for(&host(0)).transport, H2);
    assert_eq!(controller.choice_for(&host(1)).transport, H2);
}
