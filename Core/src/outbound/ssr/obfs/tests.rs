use hmac::{Hmac, Mac};
use sha1::Sha1;
use tokio::{io::AsyncReadExt, net::TcpListener, time::timeout};

use super::*;

const KEY: &[u8] = b"synthetic-key";
const AUTH: &str = "tls1.2_ticket_auth";
const FAST: &str = "tls1.2_ticket_fastauth";

async fn sockets() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (client, server) = tokio::join!(
        TcpStream::connect(listener.local_addr().unwrap()),
        listener.accept()
    );
    (client.unwrap(), server.unwrap().0)
}

#[test]
fn rejects_malformed_options_without_exposing_parameters() {
    for (mode, param) in [
        ("http_post", "test\r\nX: private"),
        ("http_simple", "private#Host: override"),
        ("http_mix", "private#X: value\\n\\nX: extra"),
        (AUTH, "private,"),
        (FAST, "private#X: extra"),
        ("unknown", "private"),
    ] {
        let err = Obfs::new(mode, "server.test", 80, param).err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(!err.to_string().contains("private"));
    }
}

#[tokio::test]
async fn http_prefix_and_split_header_preserve_both_streams() -> io::Result<()> {
    for mode in ["http_simple", "http_post", "http_mix"] {
        let config = Obfs::new(mode, "server.test", 8080, "a.test,b.test#X-Test: 1\\nY: 2")?;
        let (client, mut peer) = sockets().await;
        let mut client = config.open(client, KEY, 16, 7, true).await?;
        let request = [0xff; 23];
        client.write_all(&request).await?;
        client.write_all(b"second").await?;
        client.flush().await?;
        let mut wire = Vec::new();
        while !wire.ends_with(b"\r\n\r\n") {
            wire.push(peer.read_u8().await?);
        }
        let request = String::from_utf8(wire).unwrap();
        let (method, rest) = request.split_once(' ').unwrap();
        assert!(matches!(
            (mode, method),
            ("http_simple", "GET") | ("http_post", "POST") | ("http_mix", "GET" | "POST")
        ));
        assert!(rest.starts_with(&format!("/{} HTTP/1.1\r\nHost: ", "%ff".repeat(23))));
        assert!(request.contains("a.test:8080") || request.contains("b.test:8080"));
        assert!(request.ends_with("\r\nX-Test: 1\r\nY: 2\r\n\r\n"));
        let mut raw = [0; 6];
        peer.read_exact(&mut raw).await?;
        assert_eq!(&raw, b"second");
        peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\n\r")
            .await?;
        assert!(
            timeout(Duration::from_millis(10), client.read_u8())
                .await
                .is_err()
        );
        peer.write_all(b"\nreply!").await?;
        client.read_exact(&mut raw).await?;
        assert_eq!(&raw, b"reply!");
    }
    Ok(())
}

#[tokio::test]
async fn http_rejects_non_success_and_oversize_headers() -> io::Result<()> {
    let config = Obfs::new("http_post", "::1", 80, "")?;
    for packet in [
        b"HTTP/1.1 403 Forbidden\r\n\r\nbody".to_vec(),
        [b"HTTP/1.1 200 OK\r\nX: ".as_slice(), &[b'a'; 8192]].concat(),
    ] {
        let (client, mut peer) = sockets().await;
        let mut stream = config.open(client, KEY, 0, 0, true).await?;
        peer.write_all(&packet).await?;
        peer.shutdown().await?;
        assert_eq!(
            stream.read_u8().await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
    Ok(())
}

fn tag(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = Hmac::<Sha1>::new_from_slice(key).unwrap();
    mac.update(data);
    mac.finalize().into_bytes()[..10].to_vec()
}

async fn read_hello(peer: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut header = [0; 3];
    peer.read_exact(&mut header).await?;
    assert_eq!(header, [22, 3, 1]);
    let mut hello = vec![0; peer.read_u16().await? as usize];
    peer.read_exact(&mut hello).await?;
    assert_eq!(&hello[..2], &[1, 0]);
    assert_eq!(
        usize::from(u16::from_be_bytes([hello[2], hello[3]])),
        hello.len() - 4
    );
    assert_eq!(hello[38], 32);
    let key = [KEY, &hello[39..71]].concat();
    assert_eq!(tag(&key, &hello[6..28]), &hello[28..38]);
    assert!(hello.windows(8).any(|name| name == b"sni.test"));
    Ok(key)
}

fn response(key: &[u8], ticket: bool, bad_random: bool) -> Vec<u8> {
    let mut bytes = vec![22, 3, 3, 0, 81, 2, 0, 0, 77, 3, 3];
    bytes.extend_from_slice(&[0xaa; 22]);
    bytes.extend(tag(key, &[0xaa; 22]));
    if bad_random {
        bytes[33] ^= 1;
    }
    bytes.push(32);
    bytes.extend_from_slice(&key[KEY.len()..]);
    bytes.extend_from_slice(&[0xc0, 0x2f, 0, 0, 5, 0xff, 1, 0, 1, 0]);
    if ticket {
        bytes.extend_from_slice(&[22, 3, 3, 0, 8, 4, 0, 0, 4, 1, 2, 3, 4]);
    }
    bytes.extend_from_slice(&[20, 3, 3, 0, 1, 1, 22, 3, 3, 0, 40]);
    bytes.extend_from_slice(&[0xbb; 30]);
    bytes.extend(tag(key, &bytes));
    bytes
}

async fn read_target(peer: &mut TcpStream, key: &[u8]) -> io::Result<()> {
    let mut data = [0; 54];
    peer.read_exact(&mut data).await?;
    assert_eq!(&data[..11], &[20, 3, 3, 0, 1, 1, 22, 3, 3, 0, 32]);
    assert_eq!(tag(key, &data[..33]), &data[33..43]);
    assert_eq!(&data[43..], b"\x17\x03\x03\x00\x06target");
    Ok(())
}

#[tokio::test]
async fn ticket_modes_use_distinct_send_order_and_fresh_sessions() -> io::Result<()> {
    let mut previous = Vec::new();
    for mode in [AUTH, FAST] {
        let config = Obfs::new(mode, "server.test", 443, "sni.test")?;
        for ticket in [true, false] {
            let (client, mut peer) = sockets().await;
            let send = async {
                let mut stream = config.open(client, KEY, 16, 7, true).await?;
                stream.write_all(b"target").await?;
                stream.flush().await?;
                let mut reply = [0; 6];
                stream.read_exact(&mut reply).await?;
                assert_eq!(&reply, b"reply!");
                stream.write_all(&[3; 32769]).await?;
                stream.shutdown().await
            };
            let receive = async {
                let key = read_hello(&mut peer).await?;
                assert_ne!(previous, key);
                previous.clone_from(&key);
                if mode == FAST {
                    read_target(&mut peer, &key).await?;
                } else {
                    assert!(
                        timeout(Duration::from_millis(10), peer.read_u8())
                            .await
                            .is_err()
                    );
                }
                let mut reply = response(&key, ticket, false);
                reply.extend_from_slice(b"\x17\x03\x03\x00\x03rep\x17\x03\x03\x00\x03ly!");
                for chunk in reply.chunks(3) {
                    peer.write_all(chunk).await?;
                    tokio::task::yield_now().await;
                }
                if mode == AUTH {
                    read_target(&mut peer, &key).await?;
                }
                let mut total = 0;
                while total < 32769 {
                    let mut hdr = [0; 3];
                    peer.read_exact(&mut hdr).await?;
                    assert_eq!(hdr, [23, 3, 3]);
                    let len = usize::from(peer.read_u16().await?);
                    assert!((1..=16384).contains(&len));
                    let mut record = vec![0; len];
                    peer.read_exact(&mut record).await?;
                    assert!(record.iter().all(|b| *b == 3));
                    total += len;
                }
                assert_eq!(total, 32769);
                Ok::<_, io::Error>(())
            };
            timeout(Duration::from_secs(3), async {
                tokio::try_join!(send, receive)
            })
            .await??;
        }
    }
    Ok(())
}

#[tokio::test]
async fn ticket_checks_both_tags_and_rejects_truncation_before_payload() -> io::Result<()> {
    for mode in [AUTH, FAST] {
        let config = Obfs::new(mode, "server.test", 443, "sni.test")?;
        for failure in ["random", "finished", "truncated"] {
            let (client, mut peer) = sockets().await;
            let read = async {
                let mut stream = config.open(client, KEY, 16, 7, true).await?;
                stream.write_all(b"target").await?;
                stream.flush().await?;
                stream.read_u8().await
            };
            let write = async {
                let key = read_hello(&mut peer).await?;
                if mode == FAST {
                    read_target(&mut peer, &key).await?;
                }
                let mut reply = response(&key, false, failure == "random");
                if failure == "finished" {
                    *reply.last_mut().unwrap() ^= 1;
                }
                if failure == "truncated" {
                    reply.pop();
                } else {
                    reply.extend_from_slice(b"\x17\x03\x03\x00\x01X");
                }
                peer.write_all(&reply).await?;
                peer.shutdown().await
            };
            let (result, sent) =
                timeout(Duration::from_secs(3), async { tokio::join!(read, write) }).await?;
            sent?;
            let err = result.unwrap_err();
            assert_eq!(
                err.kind(),
                if failure == "truncated" {
                    io::ErrorKind::UnexpectedEof
                } else {
                    io::ErrorKind::InvalidData
                }
            );
            assert!(!err.to_string().contains("synthetic"));
        }
    }
    Ok(())
}

#[tokio::test]
async fn fastauth_deadline_only_covers_the_handshake() -> io::Result<()> {
    let config = Obfs::new(FAST, "sni.test", 443, "")?;
    let (client, mut peer) = sockets().await;
    let mut stream = config.open(client, KEY, 16, 7, true).await?;
    stream.write_all(b"target").await?;
    stream.flush().await?;
    let key = read_hello(&mut peer).await?;
    read_target(&mut peer, &key).await?;
    peer.write_all(&response(&key, false, false)).await?;
    assert!(
        timeout(Duration::from_millis(10), stream.read_u8())
            .await
            .is_err()
    );
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(10)).await;
    tokio::time::resume();
    assert!(
        timeout(Duration::from_millis(10), stream.read_u8())
            .await
            .is_err()
    );
    peer.write_all(b"\x17\x03\x03\x00\x01X").await?;
    assert_eq!(stream.read_u8().await?, b'X');

    let (client, _stalled) = sockets().await;
    let mut stream = config.open(client, KEY, 16, 7, true).await?;
    stream.write_all(b"target").await?;
    stream.flush().await?;
    tokio::time::pause();
    let err = timeout(Duration::from_secs(9), stream.read_u8())
        .await?
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    Ok(())
}

#[tokio::test]
async fn ticket_rejects_oversized_or_wrong_type_application_records() -> io::Result<()> {
    for bad_record in [[23, 3, 3, 255, 255], [22, 3, 3, 0, 1], [23, 3, 1, 0, 1]] {
        let config = Obfs::new(FAST, "sni.test", 443, "")?;
        let (client, mut peer) = sockets().await;
        let mut stream = config.open(client, KEY, 16, 7, true).await?;
        stream.write_all(b"target").await?;
        stream.flush().await?;
        let key = read_hello(&mut peer).await?;
        read_target(&mut peer, &key).await?;
        let mut reply = response(&key, false, false);
        reply.extend_from_slice(&bad_record);
        peer.write_all(&reply).await?;
        peer.shutdown().await?;
        assert_eq!(
            stream.read_u8().await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
    Ok(())
}

#[tokio::test]
async fn reading_after_write_flushes_request_without_an_explicit_flush() -> io::Result<()> {
    let config = Obfs::new(FAST, "sni.test", 443, "")?;
    let (client, mut peer) = sockets().await;
    let mut stream = config.open(client, KEY, 16, 7, true).await?;
    stream.write_all(b"target").await?;
    let server = async {
        let key = read_hello(&mut peer).await?;
        read_target(&mut peer, &key).await?;
        let mut reply = response(&key, false, false);
        reply.extend_from_slice(b"\x17\x03\x03\x00\x01X");
        peer.write_all(&reply).await
    };
    let ((), byte) = timeout(Duration::from_secs(3), async {
        tokio::try_join!(server, stream.read_u8())
    })
    .await??;
    assert_eq!(byte, b'X');
    Ok(())
}

#[tokio::test]
async fn backpressure_on_writes_does_not_block_reads() -> io::Result<()> {
    let config = Obfs::new("http_simple", "server.test", 80, "")?;
    let (client, mut peer) = sockets().await;
    let mut stream = config.open(client, KEY, 16, 7, true).await?;
    stream.write_all(&[1; 23]).await?;
    stream.flush().await?;
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") {
        header.push(peer.read_u8().await?);
    }
    let (mut reader, mut writer) = tokio::io::split(stream);
    let outgoing = vec![7; 2 * 1024 * 1024];
    let send = async {
        writer.write_all(&outgoing).await?;
        writer.shutdown().await
    };
    let receive = async {
        let mut buf = vec![0; outgoing.len()];
        reader.read_exact(&mut buf).await?;
        assert!(buf.iter().all(|b| *b == 9));
        Ok::<_, io::Error>(())
    };
    let server = async {
        peer.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await?;
        peer.write_all(&vec![9; outgoing.len()]).await?;
        let mut buf = Vec::new();
        peer.read_to_end(&mut buf).await?;
        assert_eq!(buf, outgoing);
        Ok::<_, io::Error>(())
    };
    timeout(Duration::from_secs(5), async {
        tokio::try_join!(send, receive, server)
    })
    .await??;
    Ok(())
}

#[test]
fn short_origin_address_is_complete_before_http_payload() -> io::Result<()> {
    let mut ip = vec![1, 127, 0, 0, 1, 0, 80];
    let original = ip.clone();
    let http = Obfs::new("http_simple", "relay.test", 80, "")?;
    http.prepare_origin(&mut ip, 6);
    assert_eq!(ip, original);
    Obfs::new("tls1.2_ticket_auth", "relay.test", 443, "")?.prepare_origin(&mut ip, 0);
    assert_eq!(ip, original);
    http.prepare_origin(&mut ip, 0);
    assert_eq!(&ip[..2], &[0x80, 8]);
    assert_eq!(&ip[2 + usize::from(ip[1])..], original.as_slice());
    Ok(())
}

#[test]
fn ticket_buffer_grows_only_after_complete_bulk_records() -> io::Result<()> {
    let mut records = Wire::Records {
        until_bulk: BULK_THRESHOLD,
    };
    let mut src = BytesMut::with_capacity(2048);
    let initial = src.capacity();
    assert!(records.decode(&mut src)?.is_none());
    assert_eq!(src.capacity(), initial);
    for step in 0..4 {
        src.put_slice(&[23, 3, 3, 4, 0]);
        src.put_bytes(step, 1024);
        let block = records.decode(&mut src)?.unwrap();
        assert_eq!(block.as_ref(), &[step; 1024]);
        drop(block);
        assert!(records.decode(&mut src)?.is_none());
        if step < 3 {
            assert!(src.capacity() < 2 * RECORD);
        }
    }
    assert!(src.capacity() >= 2 * RECORD);
    src.put_slice(&[23, 3, 3, 0, 11, 0]);
    assert_eq!(
        records.decode_eof(&mut src).unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
    Ok(())
}

#[tokio::test]
async fn ready_tickets_yield_after_six_records_and_preserve_the_first_error() -> io::Result<()> {
    let (stream, mut peer) = tokio::io::duplex(256);
    for byte in 0..9 {
        peer.write_all(&[23, 3, 3, 0, 1, byte]).await?;
    }
    peer.write_all(&[22, 3, 3, 0, 1, 0]).await?;
    let framed = Framed::new(
        stream,
        Wire::Records {
            until_bulk: BULK_THRESHOLD,
        },
    );
    let mut client = super::super::Batch::<_, 6>::new(StreamReader::new(framed));
    let mut received = [0; 16];
    assert_eq!(client.read(&mut received).await?, 6);
    assert_eq!(client.read(&mut received[6..]).await?, 3);
    assert_eq!(&received[..9], &[0, 1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(
        client.read_u8().await.unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    Ok(())
}
