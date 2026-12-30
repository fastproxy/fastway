//! Unprivileged packet worker benchmark. No utun, routes or system DNS changes.
use etherparse::{PacketBuilder, PacketHeaders, TransportHeader};
use fastway_tunnel::{CancellationToken, MTU, run_packets};
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::UnixDatagram;

const LOCAL: [u8; 4] = [198, 19, 255, 254];
const SAMPLES: usize = 1024;
const WARMUP: usize = 64;
const BODY: usize = 1200;

// A byte-stream duplex would sometimes combine a TCP ACK and a data segment.
struct Device(UnixDatagram);

impl AsyncRead for Device {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        dst: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.0.poll_recv(cx, dst)
    }
}

impl AsyncWrite for Device {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        src: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.0.poll_send(cx, src)
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

fn report(label: &str, mut values: Vec<Duration>) {
    assert_eq!(values.len(), SAMPLES + WARMUP);
    let measured = &mut values[WARMUP..];
    measured.sort_unstable();
    let us = |percent: usize| measured[(SAMPLES - 1) * percent / 100].as_secs_f64() * 1e6;
    println!(
        "{label} {SAMPLES} p50_us={:.3} p95_us={:.3}",
        us(50),
        us(95)
    );
}

async fn dns(client: &UnixDatagram) -> [u8; 4] {
    let mut question =
        *b"\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x03tun\x07example\x00\x00\x01\x00\x01";
    let mut values = Vec::new();
    let mut target = None;
    for i in 0..SAMPLES + WARMUP {
        question[..2].copy_from_slice(&(i as u16).to_be_bytes());
        let mut packet = Vec::new();
        PacketBuilder::ipv4(LOCAL, [198, 18, 0, 1], 64)
            .udp(45000, 53)
            .write(&mut packet, &question)
            .unwrap();
        let mut response = [0; MTU as usize];
        let start = Instant::now();
        assert_eq!(client.send(&packet).await.unwrap(), packet.len());
        let n = client.recv(&mut response).await.unwrap();
        values.push(start.elapsed());
        let answer = PacketHeaders::from_ip_slice(&response[..n])
            .unwrap()
            .payload
            .slice();
        assert_eq!(&answer[..2], &question[..2]);
        assert_eq!(answer[3] & 15, 0);
        assert_eq!(&answer[6..8], &[0, 1]);
        let address: [u8; 4] = answer[answer.len() - 4..].try_into().unwrap();
        assert_eq!(address[..2], [198, 18]);
        assert_eq!(*target.get_or_insert(address), address);
    }
    report("dns", values);
    target.unwrap()
}

async fn tcp(client: &UnixDatagram, addr: [u8; 4]) {
    let frame = |seq| PacketBuilder::ipv4(LOCAL, addr, 64).tcp(45555, 443, seq, 32768);
    let mut syn = Vec::new();
    frame(42).syn().write(&mut syn, &[]).unwrap();
    client.send(&syn).await.unwrap();
    let mut buf = [0; MTU as usize];
    let n = client.recv(&mut buf).await.unwrap();
    let Some(TransportHeader::Tcp(syn_ack)) =
        PacketHeaders::from_ip_slice(&buf[..n]).unwrap().transport
    else {
        panic!("missing SYN/ACK")
    };
    assert!(syn_ack.syn && syn_ack.ack && syn_ack.acknowledgment_number == 43);
    let mut ack = syn_ack.sequence_number.wrapping_add(1);
    let mut seq = 43;
    let mut values = Vec::new();
    for i in 0..SAMPLES + WARMUP {
        let mut bytes = [0x5a; BODY];
        bytes[..4].copy_from_slice(&(i as u32).to_be_bytes());
        let mut packet = Vec::new();
        frame(seq)
            .ack(ack)
            .psh()
            .write(&mut packet, &bytes)
            .unwrap();
        let start = Instant::now();
        assert_eq!(client.send(&packet).await.unwrap(), packet.len());
        seq += BODY as u32;
        let mut received = 0;
        while received < BODY {
            let n = client.recv(&mut buf).await.unwrap();
            let packet = PacketHeaders::from_ip_slice(&buf[..n]).unwrap();
            let Some(TransportHeader::Tcp(reply)) = packet.transport else {
                panic!("expected TCP")
            };
            assert!(!reply.rst && !reply.fin && reply.ack);
            let data = packet.payload.slice();
            if data.is_empty() {
                continue;
            }
            assert_eq!(reply.sequence_number, ack);
            assert_eq!(reply.acknowledgment_number, seq);
            assert_eq!(data, &bytes[received..received + data.len()]);
            received += data.len();
            ack = ack.wrapping_add(data.len() as u32);
        }
        values.push(start.elapsed());
    }
    report("tcp", values);
}

async fn echo(mut stream: impl AsyncRead + AsyncWrite + Unpin) {
    let mut bytes = [0; BODY];
    for i in 0..SAMPLES + WARMUP {
        stream.read_exact(&mut bytes).await.unwrap();
        assert_eq!(bytes[..4], (i as u32).to_be_bytes());
        stream.write_all(&bytes).await.unwrap();
    }
}

fn main() {
    fastway_tunnel::packet_runtime()
        .unwrap()
        .block_on(measure());
}

async fn measure() {
    tokio::time::timeout(Duration::from_secs(15), exercise())
        .await
        .expect("packet worker stalled");
}

async fn exercise() {
    use fastway_tunnel::{Engine, wire};
    use std::{fs, num::NonZeroU16, os::unix::fs::DirBuilderExt};
    use tokio::net::UnixListener;
    let engine = Engine {
        pid: std::process::id() as i32,
        port: NonZeroU16::MAX,
        uid: unsafe { libc::geteuid() },
    };
    let path = wire::socket_path(engine.pid, engine.port.get());
    fs::DirBuilder::new()
        .mode(0o700)
        .create(path.parent().unwrap())
        .unwrap();
    let server = UnixListener::bind(&path).unwrap();
    let (device, client) = UnixDatagram::pair().unwrap();
    let stop = CancellationToken::new();
    let task = tokio::spawn(run_packets(Device(device), engine, stop.clone()));
    let addr = dns(&client).await;
    let serve = async {
        let (mut stream, _) = server.accept().await.unwrap();
        let header = wire::Header::read(&mut stream).await.unwrap();
        assert!(!header.udp);
        assert_eq!(header.local, (LOCAL, 45555).into());
        assert_eq!(header.remote, (addr, 443).into());
        assert_eq!(header.domain.as_deref(), Some("tun.example"));
        echo(&mut stream).await;
        stream
    };
    let (_tcp, ()) = tokio::join!(serve, tcp(&client, addr));
    let udp = async {
        let (mut stream, _) = server.accept().await.unwrap();
        let header = wire::Header::read(&mut stream).await.unwrap();
        assert!(header.udp);
        assert_eq!(header.local, (LOCAL, 45555).into());
        assert_eq!(header.remote, (addr, 443).into());
        assert_eq!(header.domain.as_deref(), Some("tun.example"));
        let mut bytes = [0; BODY + 2];
        for i in 0..SAMPLES + WARMUP {
            stream.read_exact(&mut bytes).await.unwrap();
            assert_eq!(bytes[..2], (BODY as u16).to_be_bytes());
            assert_eq!(bytes[2..6], (i as u32).to_be_bytes());
            stream.write_all(&bytes).await.unwrap();
        }
    };
    tokio::join!(udp, udp_requests(&client, addr));
    stop.cancel();
    task.await.unwrap().unwrap();
    fs::remove_file(&path).unwrap();
    fs::remove_dir(path.parent().unwrap()).unwrap();
}

async fn udp_requests(client: &UnixDatagram, addr: [u8; 4]) {
    let mut values = Vec::new();
    let mut buf = [0; MTU as usize];
    for i in 0..SAMPLES + WARMUP {
        let mut bytes = [0x5a; BODY];
        bytes[..4].copy_from_slice(&(i as u32).to_be_bytes());
        let mut packet = Vec::new();
        PacketBuilder::ipv4(LOCAL, addr, 64)
            .udp(45555, 443)
            .write(&mut packet, &bytes)
            .unwrap();
        let start = Instant::now();
        assert_eq!(client.send(&packet).await.unwrap(), packet.len());
        let n = client.recv(&mut buf).await.unwrap();
        values.push(start.elapsed());
        let packet = PacketHeaders::from_ip_slice(&buf[..n]).unwrap();
        let Some(TransportHeader::Udp(reply)) = packet.transport else {
            panic!("expected UDP")
        };
        assert_eq!(reply.source_port, 443);
        assert_eq!(reply.destination_port, 45555);
        assert_eq!(packet.payload.slice(), bytes);
    }
    report("udp", values);
}
