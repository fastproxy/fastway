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
    let controller = Controller::new();
    let pick = controller.choice();
    assert!(pick.default);
    let initial = snapshot(&controller);
    assert_eq!(initial.configured, "h2");
    assert_eq!(initial.mode, "default");
    assert_eq!(initial.selected, "h2");
    assert_eq!(initial.negotiated, None);
    assert_eq!(initial.rows.len(), Transport::ALL.len());
    controller.observe(pick, Ok((H1, false)));
    let fallback = snapshot(&controller);
    assert_eq!(fallback.negotiated, Some("http1"));
    assert_eq!(row(&fallback, H1).successes, 1);
    assert_eq!(row(&fallback, H2).successes, 0);
    set(&controller, "manual", Some(H2));
    let strict = controller.choice();
    assert!(!strict.default);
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
    assert!(!controller.choice().default);
    assert_eq!(snapshot(&controller).negotiated, None);
    controller.network_changed();
    assert_eq!(controller.choice().transport, Hy2);
    assert_eq!(row(&snapshot(&controller), H2).attempts, 0);
    set(&controller, "default", None);
    assert!(controller.choice().default);
}

#[test]
fn selection_does_not_guess_a_missing_or_unsupported_protocol() {
    for (mode, id) in [
        ("manual", None),
        ("manual", Some("invalid")),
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
    let controller = Controller::new();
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
        assert!(!controller.choice().default);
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
    let controller = Controller::new();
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
    let controller = Controller::new();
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
    let controller = Controller::new();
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
    let controller = Controller::new();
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
