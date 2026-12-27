use std::sync::Arc;

use anyhow::{Result, ensure};
use bytes::Bytes;
use http::{Request, StatusCode, header};
use http_body_util::{BodyExt, Empty};
use hyper::{body::Body, client::conn::http1};
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::TlsConnector;

use super::{Destination, MuxConnector};
use crate::egress::Egress;

const HOST: &str = "chatgpt.com";
const MIN_BYTES: u64 = 32 * 1024;
const MAX_BYTES: u64 = 1024 * 1024;

impl MuxConnector {
    pub(crate) async fn validate(
        self: &Arc<Self>,
        egress: &Egress,
        tls: &TlsConnector,
    ) -> Result<()> {
        let destination = Destination::new(HOST, 443)?;
        let socket = self
            .connect(&destination, &egress.dialer, egress.resolver.as_ref())
            .await?;
        let stream = tls.connect(ServerName::try_from(HOST)?, socket).await?;
        validate_response(stream).await?;
        ensure!(self.healthy(), "mux pool retired");
        Ok(())
    }
}

async fn validate_response(stream: impl AsyncRead + AsyncWrite + Unpin) -> Result<()> {
    let (mut sender, connection) = http1::Builder::new()
        .max_buf_size(32 * 1024)
        .handshake(TokioIo::new(stream))
        .await?;
    let request = Request::get("/codex/")
        .header(header::HOST, HOST)
        .header(header::CONNECTION, "close")
        .body(Empty::<Bytes>::new())?;
    let check = async move {
        let mut response = sender.send_request(request).await?;
        ensure!(
            response.status() == StatusCode::OK,
            "unexpected mux probe status"
        );
        let headers = response.headers();
        ensure!(
            headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.split(';').next())
                .is_some_and(|s| s.trim().eq_ignore_ascii_case("text/html")),
            "expected HTML"
        );

        // An EOF-delimited body cannot distinguish a complete page from truncation.
        let declared = response.body().size_hint().exact();
        let chunked = headers
            .get(header::TRANSFER_ENCODING)
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"chunked"));
        ensure!(
            declared.is_some_and(|n| (MIN_BYTES..=MAX_BYTES).contains(&n)) || chunked,
            "invalid mux probe framing or length"
        );
        let mut received = 0;
        while let Some(frame) = response.body_mut().frame().await {
            if let Some(data) = frame?.data_ref() {
                received += data.len() as u64;
                ensure!(received <= MAX_BYTES, "mux probe too large");
            }
        }
        ensure!(
            received >= MIN_BYTES && declared.is_none_or(|n| n == received),
            "incomplete mux probe"
        );
        Ok::<_, anyhow::Error>(())
    };
    let drive = async {
        connection.without_shutdown().await?;
        Ok::<_, anyhow::Error>(())
    };
    tokio::try_join!(check, drive)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex};

    async fn probe(status: u16, mime: &str, framing: &str, body: &[u8]) -> bool {
        let (client, peer) = duplex(2048);
        let server = async {
            let mut socket = BufReader::new(peer);
            let mut line = String::new();
            while !line.ends_with("\r\n\r\n") {
                assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
            }
            let request = line.to_ascii_lowercase();
            assert!(request.starts_with("get /codex/ http/1.1\r\n"));
            assert!(request.contains("host: chatgpt.com\r\n"));
            assert!(request.contains("connection: close\r\n"));
            assert_eq!(request.lines().count(), 4);
            let head = format!("HTTP/1.1 {status} Test\r\nContent-Type: {mime}\r\n{framing}\r\n");
            socket.write_all(head.as_bytes()).await.unwrap();
            let _ = socket.write_all(body).await;
        };
        tokio::join!(validate_response(client), server).0.is_ok()
    }

    #[tokio::test]
    async fn probe_requires_complete_bounded_html() {
        let body = vec![b'a'; MIN_BYTES as usize];
        let mime = "text/html; charset=utf-8";
        let length = "Content-Length: 32768\r\n";
        assert!(probe(200, mime, length, &body).await);
        assert!(!probe(403, mime, length, &body).await);
        assert!(!probe(200, "text/plain", length, &body).await);
        assert!(!probe(200, mime, "", &body).await);
        assert!(!probe(200, mime, "Content-Length: 2\r\n", b"ok").await);
        assert!(!probe(200, mime, "Content-Length: 32769\r\n", &body).await);
        let chunked = "Transfer-Encoding: chunked\r\n";
        let mut wire = [b"8000\r\n", body.as_slice(), b"\r\n"].concat();
        assert!(!probe(200, mime, chunked, &wire).await);
        wire.extend_from_slice(b"0\r\n\r\n");
        assert!(probe(200, mime, chunked, &wire).await);
        let mut large = b"100001\r\n".to_vec();
        large.resize(large.len() + MAX_BYTES as usize + 1, b'a');
        large.extend_from_slice(b"\r\n0\r\n\r\n");
        assert!(!probe(200, mime, chunked, &large).await);
    }
}
