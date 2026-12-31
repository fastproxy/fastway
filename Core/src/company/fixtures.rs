use super::routes::Tunnel;
use crate::openconnect::Link;
use std::sync::Arc;
use tokio::net::UnixDatagram;

pub(crate) fn link(dns: bool) -> (Arc<Tunnel>, UnixDatagram) {
    let (socket, peer) = UnixDatagram::pair().unwrap();
    let tunnel = Tunnel::start(Link {
        address: [10, 0, 0, 2].into(),
        dns: dns.then(|| [10, 0, 0, 53].into()),
        mtu: 1400,
        socket,
    })
    .unwrap();
    (tunnel, peer)
}

pub(crate) async fn answer_dns_with_zero_ttl(peer: &UnixDatagram, ip: [u8; 4]) {
    let mut packet = [0; 1400];
    let n = peer.recv(&mut packet).await.unwrap();
    assert_eq!(packet[9], 17);
    assert_eq!(&packet[16..20], &[10, 0, 0, 53]);
    assert_eq!(&packet[22..24], &53_u16.to_be_bytes());
    let question = b"\x01a\x04corp\x08internal\0\0\x01\0\x01";
    assert!(packet[40..n].starts_with(question));

    let mut reply = packet[28..30].to_vec();
    reply.extend([0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]);
    reply.extend(question);
    reply.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 0, 0, 4]);
    reply.extend(ip);
    reply_udp(peer, &packet[..n], &reply).await;
}

pub(crate) async fn reply_udp(peer: &UnixDatagram, packet: &[u8], payload: &[u8]) {
    let mut reply = packet[..28].to_vec();
    reply.extend(payload);
    let len = reply.len() as u16;
    reply[2..4].copy_from_slice(&len.to_be_bytes());
    reply[12..20].rotate_left(4);
    reply[20..24].rotate_left(2);
    reply[24..26].copy_from_slice(&(len - 20).to_be_bytes());
    reply[26..28].fill(0);
    reply[10..12].fill(0);
    let mut sum: u32 = reply[..20]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u32::from(u16::from_be_bytes(*pair)))
        .sum();
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    reply[10..12].copy_from_slice(&(!(sum as u16)).to_be_bytes());
    peer.send(&reply).await.unwrap();
}

pub(crate) async fn expect_syn(peer: &UnixDatagram, address: [u8; 4], port: u16) {
    let mut packet = [0; 1400];
    let n = peer.recv(&mut packet).await.unwrap();
    assert!(n >= 40);
    assert_eq!(packet[9], 6);
    assert_eq!(&packet[16..20], &address);
    assert_eq!(&packet[22..24], &port.to_be_bytes());
    assert_eq!(packet[33] & 2, 2);
}
