//! Packet forwarding shared by the privileged utun host and a future
//! NEPacketTunnelProvider. This layer never changes host routes or DNS settings.
use std::{io, num::NonZeroU16};
use tokio::io::{AsyncRead, AsyncWrite};
pub use tun2proxy::CancellationToken;

pub const MTU: u16 = 1500;
pub const DNS_ADDRESS: &str = "198.18.0.1";

/// Only forward to Fastway's loopback listener, never to an arbitrary remote
/// proxy or a URL containing credentials supplied to a privileged host.
fn arguments(port: NonZeroU16) -> tun2proxy::Args {
    tun2proxy::Args {
        proxy: format!("socks5://127.0.0.1:{}", port)
            .parse()
            .expect("validated loopback endpoint"),
        setup: false,
        ipv6_enabled: true,
        dns: tun2proxy::ArgDns::Virtual,
        dns_addr: DNS_ADDRESS.parse().unwrap(),
        mtu: MTU,
        tcp_mss: Some(MTU - 60),
        max_sessions: 512,
        tcp_timeout: 600,
        udp_timeout: 5,
        ..Default::default()
    }
}

/// `device` carries raw IP packets (no utun address-family prefix). The host
/// retains ownership of routes and must remove them before stopping this task.
/// DNS maps domains to virtual addresses so OpenAI policy routing keeps the
/// hostname instead of seeing a potentially poisoned system DNS address.
/// General UDP forwarding depends on the core's SOCKS5 UDP support; the current
/// Fastway core only supports TCP and DNS. Do not advertise general UDP support.
pub async fn run_packets<D>(
    device: D,
    port: NonZeroU16,
    stop: CancellationToken,
) -> io::Result<usize>
where
    D: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    tun2proxy::run(device, MTU, arguments(port), stop)
        .await
        .map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dns_packets_preserve_domains_without_using_system_dns() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (device, mut peer) = tokio::io::duplex(65536);
        let stop = CancellationToken::new();
        let task = tokio::spawn(run_packets(
            device,
            NonZeroU16::new(9).unwrap(),
            stop.clone(),
        ));
        // A real IPv4/UDP query for chatgpt.com. Port 9 deliberately has no
        // proxy: virtual DNS must answer locally without leaking this lookup.
        let mut dns = vec![0x12, 0x34, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        dns.extend_from_slice(b"\x07chatgpt\x03com\x00\x00\x01\x00\x01");
        let len = 28 + dns.len();
        let mut packet = vec![0u8; len];
        packet[0] = 0x45;
        packet[2..4].copy_from_slice(&(len as u16).to_be_bytes());
        packet[8] = 64;
        packet[9] = 17;
        packet[12..16].copy_from_slice(&[198, 18, 0, 2]);
        packet[16..20].copy_from_slice(&[198, 18, 0, 1]);
        let sum: u32 = packet[..20]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&b| u16::from_be_bytes(b) as u32)
            .sum();
        let sum = (sum & 0xffff) + (sum >> 16);
        packet[10..12].copy_from_slice(&(!(sum as u16)).to_be_bytes());
        packet[20..22].copy_from_slice(&45000u16.to_be_bytes());
        packet[22..24].copy_from_slice(&53u16.to_be_bytes());
        packet[24..26].copy_from_slice(&((8 + dns.len()) as u16).to_be_bytes());
        packet[28..].copy_from_slice(&dns);
        peer.write_all(&packet).await.unwrap();
        let mut response = vec![0; 1500];
        let received =
            tokio::time::timeout(std::time::Duration::from_secs(2), peer.read(&mut response)).await;
        stop.cancel();
        task.await.unwrap().unwrap();
        let n = received.expect("virtual DNS response deadline").unwrap();
        assert!(n >= 44, "complete IP/UDP/DNS response");
        assert_eq!(&response[28..30], &[0x12, 0x34]);
        assert_ne!(response[30] & 0x80, 0, "DNS response bit");
        assert_eq!(&response[34..36], &[0, 1], "one DNS answer");
        assert_eq!(&response[n - 4..n - 2], &[198, 18], "virtual address range");
    }

    #[tokio::test]
    async fn cancelled_packet_worker_exits_without_network_configuration() {
        let (device, _peer) = tokio::io::duplex(65536);
        let stop = CancellationToken::new();
        stop.cancel();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            run_packets(device, NonZeroU16::new(9).unwrap(), stop),
        )
        .await
        .expect("packet worker must honour shutdown");
        assert!(result.is_ok());
    }
}
