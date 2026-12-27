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
pub(super) struct Window(Mutex<VecDeque<Outcome>>);

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Status {
    successes: usize,
    failures: usize,
    standby_recoveries: usize,
    preconnect_hits: usize,
    median_dial_ms: Option<u64>,
}

impl Window {
    pub fn record(&self, outcome: Outcome) {
        let mut recent = self.0.lock().unwrap();
        if recent.len() == LIMIT {
            recent.pop_front();
        }
        recent.push_back(outcome);
    }

    pub fn status(&self) -> Status {
        let mut status = Status::default();
        let mut times = ArrayVec::<Duration, LIMIT>::new();
        for outcome in self.0.lock().unwrap().iter() {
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
    fn median_only_uses_fresh_primary_connections_in_the_window() {
        let window = Window::default();
        window.record(Outcome::Failed);
        window.record(Outcome::Standby);
        window.record(Outcome::Preconnected);
        let status = window.status();
        assert_eq!(status.failures, 1);
        assert_eq!(status.standby_recoveries, 1);
        assert_eq!(status.preconnect_hits, 1);
        assert_eq!(status.successes, 0);
        assert_eq!(status.median_dial_ms, None);
        window.record(Outcome::Connected(Duration::ZERO));
        assert_eq!(window.status().median_dial_ms, Some(0));
        window.record(Outcome::Connected(Duration::from_millis(24)));
        assert_eq!(window.status().median_dial_ms, Some(12));
        window.record(Outcome::Connected(Duration::from_millis(8)));
        assert_eq!(window.status().median_dial_ms, Some(8));
        for _ in 0..LIMIT - 1 {
            window.record(Outcome::Failed);
        }
        let status = window.status();
        assert_eq!(status.failures, LIMIT - 1);
        assert_eq!(status.standby_recoveries + status.preconnect_hits, 0);
        assert_eq!(status.successes, 1);
        assert_eq!(status.median_dial_ms, Some(8));
        window.record(Outcome::Failed);
        assert_eq!(window.status().median_dial_ms, None);
    }
}
