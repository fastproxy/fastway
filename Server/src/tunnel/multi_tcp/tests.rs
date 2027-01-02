use std::time::Duration;

use super::*;

#[path = "../../../../Shared/private_tcp_fixture.rs"]
mod fixture;
use fixture::{KINDS, login, peers, reply, sockets};

#[tokio::test]
async fn every_protocol_refuses_loopback_without_success_bytes() -> Result<()> {
    for kind in KINDS {
        let (mut peer, server) = peers(kind).await?;
        peer.write_all(&login(kind, &peer)?).await?;
        serve(kind, server).await?;
        let mut response = Vec::new();
        peer.read_to_end(&mut response).await?;
        let expected = reply(kind, false);
        assert_eq!(response, expected, "{kind:?}");
    }
    Ok(())
}

#[tokio::test]
async fn success_preserves_the_first_bytes_in_both_directions() -> Result<()> {
    for kind in KINDS {
        let (mut peer, mut server) = peers(kind).await?;
        peer.write_all(&login(kind, &peer)?).await?;
        assert_eq!(request(kind, &mut server).await?, "127.0.0.1:80");
        let (upstream, mut echo) = sockets().await?;
        let check = async {
            let expected = reply(kind, true);
            let mut response = vec![0; expected.len()];
            peer.read_exact(&mut response).await?;
            assert_eq!(response, expected, "{kind:?}");
            if kind == Transport::AnyTls {
                peer.write_all(b"\0\0\0\0\0\0\x01x\x08\0\0\0\x13\0\0")
                    .await?;
                expect(&mut peer, [9, 0, 0, 0, 19, 0, 0]).await?;
                peer.write_all(&[2, 0, 0, 0, 1, 0, 4]).await?;
            }
            peer.write_all(b"ping").await?;
            expect(&mut echo, *b"ping").await?;
            echo.write_all(b"pong").await?;
            if kind == Transport::AnyTls {
                expect(&mut peer, [2, 0, 0, 0, 1, 0, 4]).await?;
            }
            expect(&mut peer, *b"pong").await?;
            if kind == Transport::AnyTls {
                peer.write_all(&[3, 0, 0, 0, 1, 0, 0]).await?;
            }
            peer.shutdown().await?;
            echo.shutdown().await?;
            if kind == Transport::AnyTls {
                expect(&mut peer, [3, 0, 0, 0, 1, 0, 0]).await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(5), async {
            tokio::try_join!(respond(kind, server, Some(Upstream::tcp(upstream)?)), check)
        })
        .await??;
    }
    Ok(())
}

#[tokio::test]
async fn ipv6_hosts_use_the_protocol_address_type_and_preserve_the_payload() -> Result<()> {
    let host = "2001:db8::1234".parse::<Ipv6Addr>()?;
    let mut frame = vec![4];
    frame.extend(host.octets());
    frame.extend(443u16.to_be_bytes());
    frame.push(42);
    let mut input = frame.as_slice();
    assert_eq!(socks_address(&mut input).await?, "[2001:db8::1234]:443");
    assert_eq!(input, [42]);
    assert!(
        address(&mut frame.as_slice(), Encoding::Vless)
            .await
            .is_err()
    );
    frame[0] = 3;
    assert_eq!(
        address(&mut frame.as_slice(), Encoding::Vless).await?,
        "[2001:db8::1234]"
    );
    Ok(())
}

#[tokio::test]
async fn rejects_cross_session_credentials_and_non_tcp_commands() -> Result<()> {
    for kind in [Transport::AnyTls, Transport::Vless, Transport::Trojan] {
        let (other, _) = peers(kind).await?;
        let (mut peer, mut server) = peers(kind).await?;
        peer.write_all(&login(kind, &other)?).await?;
        assert!(request(kind, &mut server).await.is_err());
    }
    let (mut peer, mut server) = peers(Transport::Socks5).await?;
    peer.write_all(&[5, 1, 0, 5, 3, 0]).await?;
    assert!(request(Transport::Socks5, &mut server).await.is_err());
    Ok(())
}

#[tokio::test]
async fn remote_dns_is_bounded_and_never_implicit_for_socks4() -> Result<()> {
    let domain = b"\x04\x01\x01\xbb\0\0\0\x01\0echo.test\0";
    assert_eq!(
        socks4(&mut &domain[..], Transport::Socks4a).await?,
        "echo.test:443"
    );
    assert!(socks4(&mut &domain[..], Transport::Socks4).await.is_err());
    let literal = b"\x04\x01\x01\xbb\0\0\0\x01\0[::1]\0";
    assert!(socks4(&mut &literal[..], Transport::Socks4a).await.is_err());
    let mut overlong = domain[..9].to_vec();
    overlong.extend([b'a'; 254]);
    overlong.push(0);
    assert!(
        socks4(&mut &overlong[..], Transport::Socks4a)
            .await
            .is_err()
    );
    assert!(socks_address(&mut &[4u8][..]).await.is_err());
    Ok(())
}

#[tokio::test]
async fn anytls_rejects_oversized_auth_padding_and_early_application_data() -> Result<()> {
    let (peer, _) = peers(Transport::AnyTls).await?;
    let login = login(Transport::AnyTls, &peer)?;
    let request = &login[32..];
    assert_eq!(anytls::request(&mut &request[..]).await?, "127.0.0.1:80");
    assert!(anytls::request(&mut &[4u8, 1][..]).await.is_err());
    let mut old = request.to_vec();
    let version = old.windows(3).position(|w| w == b"v=2").unwrap();
    old[version + 2] = b'1';
    assert!(anytls::request(&mut &old[..]).await.is_err());
    let mut early = request.to_vec();
    let address_length = early.len() - 8;
    early[address_length] += 1;
    early.push(42);
    assert!(anytls::request(&mut &early[..]).await.is_err());
    Ok(())
}

#[tokio::test]
async fn anytls_drains_final_padding_and_preserves_a_large_reply_under_backpressure() -> Result<()>
{
    let (mut user, client) = tokio::io::duplex(64);
    let (upstream, mut origin) = tokio::io::duplex(256);
    let reply = vec![0xa7; 1024 * 1024 + 73];
    let send = async {
        user.write_all(b"\x02\0\0\0\x01\0\x04ping\x03\0\0\0\x01\0\0")
            .await?;
        user.write_all(b"\0\0\0\0\0\x04\0").await?;
        user.write_all(&[0; 1024]).await?;
        user.shutdown().await?;
        let mut body = Vec::new();
        loop {
            let command = user.read_u8().await?;
            assert_eq!(user.read_u32().await?, 1);
            let size = user.read_u16().await? as usize;
            if command == 3 {
                assert_eq!(size, 0);
                break;
            }
            assert_eq!(command, 2);
            let start = body.len();
            body.resize(start + size, 0);
            user.read_exact(&mut body[start..]).await?;
        }
        assert_eq!(body, reply);
        Ok(())
    };
    let echo = async {
        let mut request = Vec::new();
        origin.read_to_end(&mut request).await?;
        assert_eq!(request, b"ping");
        origin.write_all(&reply).await?;
        origin.shutdown().await
    };
    timeout(Duration::from_secs(5), async {
        tokio::try_join!(anytls::relay(client, upstream), send, echo)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn anytls_rejects_truncated_overlong_and_non_padding_after_fin() {
    for mut tail in [
        b"\0\0\0\0\0\0\x02x".as_slice(),
        b"\0\0\0\0\0\x20\0".as_slice(),
        b"\x02\0\0\0\x01\0\x01x".as_slice(),
    ] {
        assert!(anytls::drain_padding(&mut tail).await.is_err());
    }
}

#[tokio::test(start_paused = true)]
async fn anytls_stalled_upload_expires_even_inside_a_frame() -> Result<()> {
    let (mut sender, client) = tokio::io::duplex(64);
    let (upstream, _reader) = tokio::io::duplex(64);
    sender.write_all(&[2, 0, 0, 0, 1, 0, 1]).await?;
    let error = anytls::relay(client, upstream).await.unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    Ok(())
}
