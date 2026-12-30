use std::{
    io::{self, Write},
    sync::{
        Arc,
        mpsc::{self, SyncSender},
    },
    thread,
    time::Duration,
};

use quinn::{Connection, ConnectionStats, TransportConfig, congestion::BbrConfig};
use tokio::time::{Instant, sleep};

use crate::private_transport::Transport;

#[derive(Clone)]
pub enum Quic {
    Default,
    Bbr(Option<SyncSender<String>>),
}

impl Quic {
    pub fn bbr(stats: bool) -> io::Result<Self> {
        if !stats {
            return Ok(Self::Bbr(None));
        }
        let (tx, rx) = mpsc::sync_channel::<String>(256);
        thread::Builder::new()
            .name("quic-stats".into())
            .spawn(move || {
                for line in rx {
                    if writeln!(io::stderr().lock(), "{line}").is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self::Bbr(Some(tx)))
    }

    pub fn transport(&self) -> TransportConfig {
        let mut transport = TransportConfig::default();
        if matches!(self, Self::Bbr(_)) {
            transport.congestion_controller_factory(Arc::new(BbrConfig::default()));
        }
        transport
    }

    pub async fn monitor(
        self,
        protocol: Transport,
        connection: Connection,
        serve: impl Future<Output = ()>,
    ) {
        let Self::Bbr(Some(tx)) = self else {
            drop(connection);
            return serve.await;
        };
        let start = Instant::now();
        let mut previous = (0, 0);
        tokio::pin!(serve);
        loop {
            let done = tokio::select! {
                biased;
                _ = &mut serve => true,
                _ = sleep(Duration::from_secs(2)) => false,
            };
            let stats = connection.stats();
            let bytes = (stats.udp_tx.bytes, stats.udp_rx.bytes);
            if done || bytes != previous {
                let _ = tx.try_send(report(protocol, done, start.elapsed(), stats));
                previous = bytes;
            }
            if done {
                break;
            }
        }
    }
}

fn report(protocol: Transport, done: bool, elapsed: Duration, stats: ConnectionStats) -> String {
    let p = stats.path;
    format!(
        concat!(
            "fastway_quic protocol={} cc=bbr final={} elapsed_ms={} rtt_us={} min_rtt_us={} ",
            "cwnd_bytes={} sent_packets={} lost_packets={} lost_bytes={} congestion_events={} ",
            "tx_bytes={} rx_bytes={} retransmitted_stream_bytes={} stream_blocked={}",
        ),
        protocol.id(),
        u8::from(done),
        elapsed.as_millis(),
        p.rtt.as_micros(),
        p.min_rtt.as_micros(),
        p.cwnd,
        p.sent_packets,
        p.lost_packets,
        p.lost_bytes,
        p.congestion_events,
        stats.udp_tx.bytes,
        stats.udp_rx.bytes,
        p.retransmitted_stream_bytes,
        stats.frame_tx.stream_data_blocked,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_stream_retransmissions_separately_from_loss() {
        let mut stats = ConnectionStats::default();
        stats.path.rtt = Duration::from_micros(1234);
        stats.path.sent_packets = 300;
        stats.path.lost_packets = 8;
        stats.path.lost_bytes = 9000;
        stats.path.retransmitted_stream_bytes = 8300;
        stats.path.congestion_events = 2;
        stats.path.cwnd = 45000;
        assert_eq!(
            report(Transport::H3, false, Duration::from_secs(2), stats),
            concat!(
                "fastway_quic protocol=h3 cc=bbr final=0 elapsed_ms=2000 rtt_us=1234 min_rtt_us=0 ",
                "cwnd_bytes=45000 sent_packets=300 lost_packets=8 lost_bytes=9000 congestion_events=2 ",
                "tx_bytes=0 rx_bytes=0 retransmitted_stream_bytes=8300 stream_blocked=0",
            ),
        );
    }
}
