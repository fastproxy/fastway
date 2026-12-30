use super::*;
use rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, duplex},
    time::sleep,
};
use tokio_rustls::TlsAcceptor;

fn endpoints(name: &str) -> (TlsConnector, TlsAcceptor) {
    let leaf = rcgen::generate_simple_self_signed(vec![name.into()]).unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(leaf.cert.der().clone()).unwrap();
    let key = PrivatePkcs8KeyDer::from(leaf.signing_key.serialize_der());
    let mut tls =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![leaf.cert.der().clone()], key.into())
            .unwrap();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    (connector(roots).unwrap(), TlsAcceptor::from(Arc::new(tls)))
}

async fn read_head(reader: &mut BufReader<impl AsyncRead + Unpin>) -> String {
    let mut header = String::new();
    while !header.ends_with("\r\n\r\n") {
        assert!(reader.read_line(&mut header).await.unwrap() > 0);
        assert!(header.len() < 1024);
    }
    header.to_ascii_lowercase()
}

#[tokio::test(start_paused = true)]
async fn verifies_tls_and_byte_counts_and_times_first_byte_before_remaining_headers() {
    let (tls, listener) = endpoints(HOST);
    let (send, mut recv) = tokio::sync::mpsc::channel(1);
    let mut count = 0;
    let client = measure_on(&tls, || {
        let (request, peer) = duplex(6000);
        send.try_send(peer).unwrap();
        count += 1;
        let reused = count > 1;
        async move { Ok((Box::new(request) as BoxStream, reused)) }
    });
    let server = async {
        for delay in [100, 300, 200, 1000, 1000] {
            let stream = listener.accept(recv.recv().await.unwrap()).await.unwrap();
            assert_eq!(stream.get_ref().1.server_name(), Some(HOST));
            let mut socket = BufReader::new(stream);
            let request = read_head(&mut socket).await;
            assert!(request.contains("host: speed.cloudflare.com\r\n"));
            assert!(request.contains("accept-encoding: identity\r\n"));
            assert!(!request.contains("authorization"));
            sleep(Duration::from_millis(delay)).await;
            if delay != 1000 {
                assert!(request.starts_with("get /__down?bytes=1 http/1.1\r\n"));
                socket.write_all(b"H").await.unwrap();
                socket.flush().await.unwrap();
                sleep(Duration::from_millis(125)).await;
                socket
                    .write_all(b"TTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n0")
                    .await
                    .unwrap();
            } else if request.starts_with("get ") {
                assert!(request.starts_with("get /__down?bytes=1048576 http/1.1\r\n"));
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n100000\r\n")
                    .await
                    .unwrap();
                for _ in 0..64 {
                    socket.write_all(&[0; 16384]).await.unwrap();
                }
                socket.write_all(b"\r\n0\r\n\r\n").await.unwrap();
            } else {
                assert!(request.starts_with("post /__up http/1.1\r\n"));
                assert!(request.contains("content-length: 262144\r\n"));
                let mut bytes = vec![255; 262144];
                socket.read_exact(&mut bytes).await.unwrap();
                assert!(bytes.iter().all(|v| *v == 0));
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .await
                    .unwrap();
            }
            socket.flush().await.unwrap();
        }
    };
    let (sample, ()) = timeout(Duration::from_secs(10), async {
        tokio::join!(client, server)
    })
    .await
    .unwrap();
    assert_eq!(sample.failure, None);
    assert_eq!(
        (sample.attempts, sample.successes, sample.reused),
        (5, 5, 4)
    );
    assert_eq!(sample.ttfb_ms, Some(200.0));
    assert_eq!(sample.jitter_ms, Some(150.0));
    assert_eq!(sample.download_mbps, Some(8.388608));
    assert_eq!(sample.upload_mbps, Some(2.097152));
}

#[tokio::test]
async fn a_wrong_endpoint_certificate_does_not_retry() {
    let (tls, listener) = endpoints("wrong.test");
    let (client, server) = duplex(4096);
    let mut once = Some(client);
    let probe = measure_on(&tls, || {
        let stream = once.take().unwrap();
        async move { Ok((Box::new(stream) as BoxStream, false)) }
    });
    let (sample, rejected) = tokio::join!(probe, listener.accept(server));
    assert!(rejected.is_err());
    assert_eq!(sample.failure, Some("https"));
    assert_eq!((sample.attempts, sample.successes), (1, 0));
}

#[tokio::test(start_paused = true)]
async fn a_stuck_dial_or_a_connect_denial_ends_the_row() {
    let (tls, _) = endpoints(HOST);
    let start = Instant::now();
    let stalled = measure_on(&tls, std::future::pending).await;
    assert_eq!(stalled.failure, Some("timeout"));
    assert_eq!(stalled.attempts, 1);
    assert!(start.elapsed() <= Duration::from_secs(16));
    let denied = measure_on(&tls, || async { Err("connect") }).await;
    assert_eq!(denied.failure, Some("connect"));
    assert_eq!(denied.attempts, 1);
    assert_eq!(denied.download_mbps, None);
}

#[tokio::test]
async fn redirects_wrong_lengths_or_unwritten_uploads_never_count_as_goodput() {
    for (step, response) in [
        (
            Step::Latency,
            "302 Found\r\nLocation: /\r\nContent-Length: 1\r\n\r\nx",
        ),
        (
            Step::Latency,
            "200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 1\r\n\r\nx",
        ),
        (Step::Latency, "200 OK\r\nContent-Length: 2\r\n\r\nxx"),
        (Step::Download, "200 OK\r\nContent-Length: 1048576\r\n\r\nx"),
        (Step::Download, "200 OK\r\nContent-Length: 1\r\n\r\nx"),
        (Step::Upload, "200 OK\r\nContent-Length: 0\r\n\r\n"),
    ] {
        let (request, peer) = duplex(512);
        let server = async move {
            let mut socket = BufReader::new(peer);
            read_head(&mut socket).await;
            socket
                .write_all(format!("HTTP/1.1 {response}").as_bytes())
                .await
                .unwrap();
        };
        let (result, ()) = tokio::join!(exchange(request, step, Instant::now()), server);
        assert!(result.is_err(), "{response:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn node_download_measures_one_complete_verified_transfer() {
    for length in [DOWNLOAD, DOWNLOAD - 1] {
        let (tls, listener) = endpoints(HOST);
        let (client, server) = duplex(65536);
        let transfer = download_on(&tls, Box::new(client));
        let respond = async {
            let stream = listener.accept(server).await.unwrap();
            assert_eq!(stream.get_ref().1.server_name(), Some(HOST));
            let mut socket = BufReader::new(stream);
            let request = read_head(&mut socket).await;
            assert!(request.starts_with("get /__down?bytes=1048576 http/1.1\r\n"));
            assert!(request.contains("host: speed.cloudflare.com\r\n"));
            assert!(!request.contains("authorization"));
            sleep(Duration::from_millis(500)).await;
            socket
                .write_all(
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n").as_bytes(),
                )
                .await
                .unwrap();
            socket.write_all(&vec![0; length]).await.unwrap();
            socket.flush().await.unwrap();
        };
        let (result, ()) = tokio::join!(transfer, respond);
        if length == DOWNLOAD {
            assert_eq!(result, Ok(16.777216));
        } else {
            assert_eq!(result, Err("transfer"));
        }
    }
}
