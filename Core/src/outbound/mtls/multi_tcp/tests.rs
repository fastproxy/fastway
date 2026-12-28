use std::time::Duration;

use tokio::time::timeout;
use tokio_rustls::server;

use super::*;

#[path = "../../../../../Shared/private_tcp_fixture.rs"]
mod fixture;
use fixture::{KINDS, login, peers, reply};

async fn check_request(
    server: &mut server::TlsStream<TcpStream>,
    kind: Transport,
    expected: &[u8],
) -> Result<()> {
    let mut data = vec![0; expected.len()];
    match kind {
        Transport::AnyTls => {
            server.read_exact(&mut data[..32]).await?;
            assert!(data[..32] == expected[..32]);
            let padding = server.read_u16().await? as usize;
            assert!(padding <= 1024);
            server.read_exact(&mut vec![0; padding]).await?;
            assert_eq!(server.read_u8().await?, 4);
            assert_eq!(server.read_u32().await?, 0);
            let len = server.read_u16().await? as usize;
            assert!(len <= 1024);
            let mut settings = vec![0; len];
            server.read_exact(&mut settings).await?;
            assert!(settings.starts_with(b"v=2\n"));
            let mut frames = [0; 21];
            server.read_exact(&mut frames).await?;
            assert!(expected.ends_with(&frames));
        }
        Transport::Socks5 => {
            server.read_exact(&mut data[..3]).await?;
            assert_eq!(&data[..3], &[5, 1, 0]);
            server.write_all(&[5, 0]).await?;
            server.read_exact(&mut data[3..]).await?;
            assert_eq!(data, expected);
        }
        _ => {
            server.read_exact(&mut data).await?;
            assert!(data == expected);
        }
    }
    Ok(())
}

async fn attempt(kind: Transport, response: &[u8], should_connect: bool) -> Result<()> {
    let (peer, mut server) = peers(kind).await?;
    let expected = login(kind, &peer)?;
    let target = Destination::new("127.0.0.1", 80)?;
    let opening = connect(kind, peer, &target);
    tokio::pin!(opening);
    tokio::select! {
        biased;
        _ = &mut opening => panic!("{kind:?} completed without the response"),
        result = check_request(&mut server, kind, &expected) => result?,
    }
    assert!(futures_util::poll!(&mut opening).is_pending());
    let data = if kind == Transport::Socks5 {
        &response[2..]
    } else {
        response
    };
    server.write_all(data).await?;
    if should_connect {
        if kind == Transport::AnyTls {
            server.write_all(&[2, 0, 0, 0, 1, 0, 1]).await?;
        }
        server.write_u8(42).await?;
    }
    server.shutdown().await?;
    let stream = opening.await;
    if should_connect {
        assert_eq!(stream?.read_u8().await?, 42);
    } else {
        assert!(stream.is_err(), "{kind:?} accepted a refusal");
    }
    Ok(())
}

#[tokio::test]
async fn waits_for_success_and_preserves_first_application_byte() -> Result<()> {
    for kind in KINDS {
        for success in [false, true] {
            timeout(
                Duration::from_secs(5),
                attempt(kind, reply(kind, success), success),
            )
            .await??;
        }
    }
    Ok(())
}

#[tokio::test]
async fn rejects_wrong_status_and_anytls_without_version_confirmation() -> Result<()> {
    for (kind, status) in [
        (Transport::Trojan, &[1u8][..]),
        (Transport::Vless, &[0, 1][..]),
        (Transport::AnyTls, &[7, 0, 0, 0, 1, 0, 0][..]),
    ] {
        timeout(Duration::from_secs(5), attempt(kind, status, false)).await??;
    }
    Ok(())
}

#[tokio::test]
async fn anytls_preserves_both_half_close_orders() -> Result<()> {
    for remote_first in [true, false] {
        anytls_half_close(remote_first).await?;
    }
    Ok(())
}

async fn anytls_half_close(remote_first: bool) -> Result<()> {
    const RESPONSE: &[u8] = b"\x02\0\0\0\x01\0\x05reply\x03\0\0\0\x01\0\0";
    let kind = Transport::AnyTls;
    let (peer, mut server) = peers(kind).await?;
    let expected = login(kind, &peer)?;
    let gateway = async {
        check_request(&mut server, kind, &expected).await?;
        server.write_all(reply(kind, true)).await?;
        if remote_first {
            server.write_all(RESPONSE).await?;
        }
        let mut data = Vec::new();
        loop {
            let cmd = server.read_u8().await?;
            let id = server.read_u32().await?;
            let mut frame = vec![0; server.read_u16().await? as usize];
            server.read_exact(&mut frame).await?;
            match (cmd, id) {
                (0, _) => (),
                (2, 1) => data.extend(frame),
                (3, 1) => break,
                _ => bail!("unexpected AnyTLS frame"),
            }
        }
        assert_eq!(data, b"request");
        if !remote_first {
            server.write_all(RESPONSE).await?;
        }
        server.shutdown().await?;
        Ok::<_, anyhow::Error>(())
    };
    let user = async {
        let mut stream = connect(kind, peer, &Destination::new("127.0.0.1", 80)?).await?;
        let mut data = Vec::new();
        if remote_first {
            stream.read_to_end(&mut data).await?;
        }
        stream.write_all(b"request").await?;
        stream.shutdown().await?;
        stream.read_to_end(&mut data).await?;
        assert_eq!(data, b"reply");
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(5), async {
        tokio::try_join!(gateway, user)
    })
    .await??;
    Ok(())
}
