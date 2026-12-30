use std::{sync::Arc, time::Duration};

use xray_transport::{
    TlsClientConfig,
    hysteria::{GeckoPacketSize, HysteriaClient, HysteriaConfig, HysteriaUdpSession},
    stream::{H3Congestion, H3UdpHopConfig},
};

use super::*;
use crate::outbound::{hysteria2::definition, xray_config};

struct Hysteria {
    session: HysteriaUdpSession,
    target: Target,
}

pub(super) async fn open(
    node: &Node,
    server: &Destination,
    target: Target,
    egress: &Egress,
) -> Result<Box<dyn Datagram>> {
    let parsed = xray_config(definition(node)?)?;
    let stream = &parsed.outbounds[0].stream;
    let xray_config::StreamTransport::Hysteria(options) = &stream.transport else {
        bail!("invalid Hysteria transport");
    };
    let tls = TlsClientConfig {
        server_name: node
            .servername
            .clone()
            .unwrap_or_else(|| server.host.clone()),
        allow_insecure: false,
        alpn: vec!["h3".into()],
        pinned_peer_cert_sha256: vec![],
        verify_peer_cert_by_name: vec![],
        fingerprint: None,
    };
    let mut config = HysteriaConfig::new(resolve(server, egress).await?, tls, String::new());
    config.auth = options.auth.clone();
    config.carrier.salamander_password = options.salamander_password.clone().map(Arc::new);
    if let Some(size) = options.gecko_packet_size {
        config.carrier.gecko = Some(
            GeckoPacketSize::new(size.from.try_into()?, size.to.try_into()?)
                .context("invalid Gecko packet size")?,
        );
    }
    if let Some(quic) = &stream.quic_params {
        config.receive_bytes_per_second = quic.brutal_down_bytes_per_sec;
        if quic.brutal_up_bytes_per_sec > 0 {
            config.quic.congestion = H3Congestion::Brutal {
                up_bytes_per_second: quic.brutal_up_bytes_per_sec,
                bbr_profile: Default::default(),
            };
        }
        let hop = &quic.udp_hop;
        let interval = |value: i32| -> Result<Duration> {
            ensure!(value == 0 || value >= 5, "invalid port hop interval");
            Ok(Duration::from_secs(if value == 0 {
                30
            } else {
                value as u64
            }))
        };
        config.carrier.udp_hop = H3UdpHopConfig {
            ports: hop.ports.clone(),
            local: hop.local,
            remote: hop.remote,
            remote_once: hop.remote_once,
            interval_min: interval(hop.interval.from)?,
            interval_max: interval(hop.interval.to)?,
            ..Default::default()
        };
    }
    let client = HysteriaClient::connect(config, egress.dialer.tls_connector()).await?;
    Ok(Box::new(Hysteria {
        session: client.open_udp()?,
        target,
    }))
}

#[async_trait]
impl Datagram for Hysteria {
    async fn send(&self, payload: &[u8]) -> Result<()> {
        ensure!(!payload.is_empty(), "empty Hysteria datagram");
        Ok(self.session.send(&self.target, payload).await?)
    }

    async fn recv(&self) -> Result<Bytes> {
        loop {
            let packet = self.session.recv().await?;
            if accepts(&self.target, &packet.source) {
                return Ok(packet.payload.into());
            }
        }
    }
}
