use crate::outbound::MtlsFailure;
use arrayvec::ArrayVec;
use serde::Serialize;
use std::{collections::VecDeque, sync::Mutex, time::Duration};

const LIMIT: usize = 64;

#[derive(Clone, Copy)]
pub(super) enum Outcome {
    Connected(Duration),
    Failed,
    Standby,
    Preconnected,
}

#[derive(Default)]
pub(super) struct Attempt {
    pub failure: Option<MtlsFailure>,
    pub waited: bool,
}

#[derive(Default)]
pub(super) struct Window {
    recent: Mutex<VecDeque<(Outcome, Attempt)>>,
    quic: bool,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Status {
    successes: usize,
    failures: usize,
    standby_recoveries: usize,
    preconnect_hits: usize,
    median_dial_ms: Option<u64>,
    tcp_failures: usize,
    tls_failures: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    quic_failures: Option<usize>,
    connect_failures: usize,
    backoff_waits: usize,
}

impl Window {
    pub fn new(quic: bool) -> Self {
        Self {
            quic,
            ..Self::default()
        }
    }

    pub fn record(&self, outcome: Outcome, attempt: Attempt) {
        let mut recent = self.recent.lock().unwrap();
        if recent.len() == LIMIT {
            recent.pop_front();
        }
        recent.push_back((outcome, attempt));
    }

    pub fn status(&self) -> Status {
        let mut status = Status {
            quic_failures: self.quic.then_some(0),
            ..Status::default()
        };
        let mut times = ArrayVec::<Duration, LIMIT>::new();
        for (outcome, attempt) in self.recent.lock().unwrap().iter() {
            status.backoff_waits += usize::from(attempt.waited);
            match attempt.failure {
                Some(MtlsFailure::Tcp(_)) => status.tcp_failures += 1,
                Some(MtlsFailure::Tls(_)) => status.tls_failures += 1,
                Some(MtlsFailure::Quic) => *status.quic_failures.get_or_insert(0) += 1,
                Some(MtlsFailure::Connect) => status.connect_failures += 1,
                Some(MtlsFailure::Unavailable) | None => {}
            }
            match outcome {
                Outcome::Connected(time) => times.push(*time),
                Outcome::Failed => status.failures += 1,
                Outcome::Standby => status.standby_recoveries += 1,
                Outcome::Preconnected => status.preconnect_hits += 1,
            }
        }
        status.successes = times.len();
        if !times.is_empty() {
            times.sort_unstable();
            let median = (times[(times.len() - 1) / 2] + times[times.len() / 2]) / 2;
            status.median_dial_ms = Some(median.as_millis() as u64);
        }
        status
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quic_session_and_tcp_stream_failures_have_distinct_counters() {
        let window = Window::new(true);
        assert_eq!(
            serde_json::to_value(window.status()).unwrap()["quicFailures"],
            0
        );
        for reason in [MtlsFailure::Quic, MtlsFailure::Connect] {
            assert!(!reason.unreachable());
            window.record(
                Outcome::Failed,
                Attempt {
                    failure: Some(reason),
                    waited: false,
                },
            );
        }
        let status = serde_json::to_value(window.status()).unwrap();
        assert_eq!(status["failures"], 2);
        assert_eq!(status["quicFailures"], 1);
        assert_eq!(status["connectFailures"], 1);
        assert_eq!(status["tlsFailures"], 0);
        assert_eq!(status["tcpFailures"], 0);
    }

    #[test]
    fn failure_stage_and_wait_age_out_with_their_user_outcome() {
        let window = Window::default();
        window.record(
            Outcome::Failed,
            Attempt {
                failure: Some(MtlsFailure::Connect),
                waited: true,
            },
        );
        for _ in 1..LIMIT {
            window.record(Outcome::Preconnected, Attempt::default());
        }
        let status = serde_json::to_value(window.status()).unwrap();
        assert!(status.get("quicFailures").is_none());
        assert_eq!(status["connectFailures"], 1);
        assert_eq!(status["tcpFailures"], 0);
        assert_eq!(status["tlsFailures"], 0);
        assert_eq!(status["backoffWaits"], 1);
        window.record(Outcome::Preconnected, Attempt::default());
        assert_eq!(window.status().connect_failures, 0);
        assert_eq!(window.status().backoff_waits, 0);
    }

    #[test]
    fn median_only_uses_fresh_primary_connections_in_the_window() {
        let window = Window::default();
        let record = |outcome| window.record(outcome, Attempt::default());
        record(Outcome::Failed);
        record(Outcome::Standby);
        record(Outcome::Preconnected);
        let status = window.status();
        assert_eq!(status.failures, 1);
        assert_eq!(status.standby_recoveries, 1);
        assert_eq!(status.preconnect_hits, 1);
        assert_eq!(status.successes, 0);
        assert_eq!(status.median_dial_ms, None);
        record(Outcome::Connected(Duration::ZERO));
        assert_eq!(window.status().median_dial_ms, Some(0));
        record(Outcome::Connected(Duration::from_millis(24)));
        assert_eq!(window.status().median_dial_ms, Some(12));
        record(Outcome::Connected(Duration::from_millis(8)));
        assert_eq!(window.status().median_dial_ms, Some(8));
        for _ in 0..LIMIT - 1 {
            record(Outcome::Failed);
        }
        let status = window.status();
        assert_eq!(status.failures, LIMIT - 1);
        assert_eq!(status.standby_recoveries + status.preconnect_hits, 0);
        assert_eq!(status.successes, 1);
        assert_eq!(status.median_dial_ms, Some(8));
        record(Outcome::Failed);
        assert_eq!(window.status().median_dial_ms, None);
    }
}
