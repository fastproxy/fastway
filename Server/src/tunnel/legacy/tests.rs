use super::*;
use std::time::Duration;
use tokio::io::duplex;

const PSK: &str = "loopback-only";
const SNELL_HOST: &[u8] = b"\x01\x01\x00\x09echo.test\x01\xbb";
const MIERU_HOST: &[u8] = b"\x05\x01\x00\x03\x09echo.test\x01\xbb";

#[test]
fn snell_and_mieru_decode_the_same_ipv6_authority() -> Result<()> {
    let mut mieru = vec![5, 1, 0, 4];
    mieru.extend(Ipv6Addr::LOCALHOST.octets());
    mieru.extend(443u16.to_be_bytes());
    assert_eq!(authority(&mieru, Transport::Mieru)?, "[::1]:443");
    assert!(authority(&mieru[..21], Transport::Mieru).is_err());
    assert_eq!(
        authority(b"\x01\x01\x00\x03::1\x01\xbb", Transport::Snell)?,
        "[::1]:443"
    );
    Ok(())
}

fn snell_open(request: &[u8]) -> Result<(BytesMut, snell::Direction)> {
    let mut salt = [0; 16];
    snell::random(&mut salt)?;
    let mut tx = snell::Direction::new(snell::Format::V4And5, PSK, &salt)?;
    let mut out = BytesMut::from(&salt[..]);
    tx.frame(request, &mut out)?;
    Ok((out, tx))
}

fn mieru_open(request: &[u8], epoch: u64, seq: u32) -> Result<(BytesMut, mieru::Sender)> {
    let mut nonce = [0; mieru::NONCE];
    SystemRandom::new().fill(&mut nonce).unwrap();
    let hint = mieru::hint(mieru::PAIRED_USER, &nonce);
    nonce[20..].copy_from_slice(&hint);
    let cipher = mieru::cipher(&mieru::secret(mieru::PAIRED_USER, PSK), epoch);
    let mut tx = mieru::Sender::new(
        mieru::Direction {
            cipher,
            nonce,
            id: 42,
            seq,
        },
        mieru::UP,
    );
    let mut out = BytesMut::from(&nonce[..]);
    tx.segment(mieru::OPEN, request, &mut out)?;
    Ok((out, tx))
}

async fn echo(mut socket: impl AsyncRead + AsyncWrite + Unpin) -> Result<()> {
    let mut data = Vec::new();
    socket.read_to_end(&mut data).await?;
    socket.write_all(&data).await?;
    socket.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn snell_ack_and_many_frames_survive_half_close() -> Result<()> {
    let (mut socket, peer) = duplex(2048);
    let client = async {
        let (wire, tx) = snell_open(SNELL_HOST)?;
        socket.write_all(&wire).await?;
        let mut salt = [0; 16];
        socket.read_exact(&mut salt).await?;
        assert_ne!(&salt, &wire[..16]);
        let rx = snell::Direction::new(snell::Format::V4And5, PSK, &salt)?;
        let (input, output) = split(socket);
        let mut frames = FramedRead::new(input, snell::Records { rx, body: None });
        assert_eq!(&frames.try_next().await?.unwrap()[..], &[0]);
        let mut writer = SinkWriter::new(FramedWrite::new(output, tx));
        let data: Vec<_> = (0..100_000).map(|n| n as u8).collect();
        writer.write_all(&data).await?;
        writer.shutdown().await?;
        let mut echo = Vec::new();
        StreamReader::new(frames).read_to_end(&mut echo).await?;
        assert_eq!(data.len(), echo.len());
        assert!(data == echo);
        Ok::<_, anyhow::Error>(())
    };
    let server = async {
        let (authority, pending) = Snell::request(peer, PSK).await?;
        assert_eq!(authority, "echo.test:443");
        echo(pending.accept(PSK).await?).await
    };
    timeout(Duration::from_secs(5), async {
        tokio::try_join!(client, server)
    })
    .await??;
    Ok(())
}

#[test]
fn mieru_accepts_adjacent_epochs_and_rejects_stale_sessions() -> Result<()> {
    let now = mieru::now()?;
    for epoch in [now - 120, now, now + 120] {
        let (wire, _) = mieru_open(MIERU_HOST, epoch, 0)?;
        let (nonce, rest) = wire.split_at(mieru::NONCE);
        let nonce = nonce.try_into()?;
        let header = rest[..mieru::HEADER + mieru::TAG].try_into()?;
        let (_, size, _) = open_mieru(PSK, nonce, header, now)?;
        assert_eq!(size, MIERU_HOST.len());
        assert!(open_mieru(PSK, nonce, header, now + 600).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn mieru_ack_and_many_frames_survive_half_close() -> Result<()> {
    let epoch = mieru::now()?;
    let (mut socket, peer) = duplex(2048);
    let client = async {
        let (wire, tx) = mieru_open(MIERU_HOST, epoch, 0)?;
        socket.write_all(&wire).await?;
        let mut nonce = [0; mieru::NONCE];
        socket.read_exact(&mut nonce).await?;
        assert_ne!(&nonce, &wire[..mieru::NONCE]);
        let rx = mieru::Direction {
            cipher: mieru::cipher(&mieru::secret(mieru::PAIRED_USER, PSK), epoch),
            nonce,
            id: 42,
            seq: 0,
        };
        let mut channel = mieru::tunnel(socket, rx, tx, true);
        let mut ack = [0; 10];
        channel.read_exact(&mut ack).await?;
        assert_eq!(ack, [5, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        let data: Vec<_> = (0..100_000).map(|n| n as u8).collect();
        channel.write_all(&data).await?;
        channel.shutdown().await?;
        let mut echo = Vec::new();
        channel.read_to_end(&mut echo).await?;
        assert_eq!(data.len(), echo.len());
        assert!(data == echo);
        Ok::<_, anyhow::Error>(())
    };
    let server = async {
        let (authority, pending) = Mieru::request(peer, PSK).await?;
        assert_eq!(authority, "echo.test:443");
        echo(pending.accept().await?).await
    };
    timeout(Duration::from_secs(5), async {
        tokio::try_join!(client, server)
    })
    .await??;
    Ok(())
}

async fn denied(protocol: Transport, wire: &[u8], password: &str) -> Result<anyhow::Error> {
    let (mut client, peer) = duplex(4096);
    client.write_all(wire).await?;
    client.shutdown().await?;
    let err = timeout(Duration::from_secs(2), session(protocol, peer, password))
        .await?
        .unwrap_err();
    let mut reply = Vec::new();
    client.read_to_end(&mut reply).await?;
    assert!(reply.is_empty());
    Ok(err)
}

#[tokio::test]
async fn both_protocols_gate_ack_on_the_real_destination_policy() -> Result<()> {
    for (protocol, wire) in [
        (
            Transport::Snell,
            snell_open(b"\x01\x01\x00\x09127.0.0.1\x01\xbb")?.0,
        ),
        (
            Transport::Mieru,
            mieru_open(
                b"\x05\x01\x00\x01\x7f\x00\x00\x01\x00\x50",
                mieru::now()?,
                0,
            )?
            .0,
        ),
    ] {
        let err = denied(protocol, &wire, PSK).await?;
        assert_eq!(
            err.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }
    Ok(())
}

#[tokio::test]
async fn invalid_open_wrong_key_and_bad_frames_never_receive_ack() -> Result<()> {
    let now = mieru::now()?;
    for (protocol, mut wire) in [
        (Transport::Snell, snell_open(SNELL_HOST)?.0),
        (Transport::Mieru, mieru_open(MIERU_HOST, now, 0)?.0),
    ] {
        denied(protocol, &wire, "unrelated").await?;
        wire[25] ^= 1;
        denied(protocol, &wire, PSK).await?;
    }
    for wire in [
        mieru_open(MIERU_HOST, now, 1)?.0,
        mieru_open(MIERU_HOST, now + 600, 0)?.0,
        mieru_open(b"\x05\x03\x00\x01\x7f\x00\x00\x01\x00\x50", now, 0)?.0,
        mieru_open(b"\x05\x01\x00\x03\x09echo.test\x01\xbbextra", now, 0)?.0,
    ] {
        denied(Transport::Mieru, &wire, PSK).await?;
    }
    for bad in [
        &b"\x01\x07\x00\x09echo.test\x01\xbb"[..],
        &b"\x01\x01\x00\x09echo.test\x01\xbbextra"[..],
        &b"\x01\x01\x00\x09echo.test\x00\x19"[..],
    ] {
        denied(Transport::Snell, &snell_open(bad)?.0, PSK).await?;
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn missing_open_is_bounded() {
    for protocol in [Transport::Snell, Transport::Mieru] {
        let (_client, peer) = duplex(512);
        let err = session(protocol, peer, PSK).await.unwrap_err();
        assert!(err.is::<tokio::time::error::Elapsed>());
    }
}
