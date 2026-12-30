use std::{
    io,
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use arrayvec::ArrayVec;
use bytes::Bytes;
use http::{Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use rustls::{ClientConfig, RootCertStore, client::Resumption, pki_types::ServerName};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    time::{Instant, timeout},
};
use tokio_rustls::TlsConnector;
use xray_transport::DnsResolver;

use super::{MtlsFailure, Sample, State, Transport, failure_code};
use crate::outbound::{BoxStream, Destination};

const HOST: &str = "speed.cloudflare.com";
const DOWNLOAD: usize = 1024 * 1024;
const UPLOAD: usize = 256 * 1024;
const DEADLINE: Duration = Duration::from_secs(15);
type Result<T> = std::result::Result<T, &'static str>;

fn connector(roots: RootCertStore) -> Result<TlsConnector> {
    let mut tls =
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|_| "https")?
            .with_root_certificates(roots)
            .with_no_client_auth();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    tls.resumption = Resumption::disabled();
    Ok(TlsConnector::from(Arc::new(tls)))
}

async fn destination(state: &State, transport: Transport) -> Result<Destination> {
    if transport != Transport::Socks4 {
        return Destination::new(HOST, 443).map_err(|_| "dns");
    }
    let resolver = state.catalog.read().unwrap().egress.resolver.clone();
    let answer = timeout(Duration::from_secs(3), resolver.resolve_all(HOST, 443))
        .await
        .map_err(|_| "timeout")?
        .map_err(|_| "dns")?;
    answer
        .socket_addrs()
        .iter()
        .find_map(|address| match address {
            SocketAddr::V4(v4)
                if v4.port() == 443 && super::super::standby::public_ipv4(*v4.ip()) =>
            {
                Destination::new(&v4.ip().to_string(), 443).ok()
            }
            _ => None,
        })
        .ok_or("dns")
}

pub(in crate::state) async fn node_download(
    node: &super::super::Entry,
    egress: &crate::egress::Egress,
) -> Result<f64> {
    let tls = connector(RootCertStore::from_iter(
        webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
    ))?;
    let target = Destination::new(HOST, 443).map_err(|_| "destination")?;
    timeout(DEADLINE, async {
        let socket = super::super::dial::dial_node(node, &target, egress)
            .await
            .ok_or("unavailable")?;
        download_on(&tls, socket).await
    })
    .await
    .map_err(|_| "timeout")?
}

async fn download_on(tls: &TlsConnector, socket: BoxStream) -> Result<f64> {
    let server = ServerName::try_from(HOST).map_err(|_| "https")?;
    let stream = tls.connect(server, socket).await.map_err(|_| "https")?;
    exchange(stream, Step::Download, Instant::now()).await
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(super) async fn measure(state: &State, transport: Transport) -> Sample {
    let setup = async {
        let target = destination(state, transport).await?;
        let tls = connector(RootCertStore::from_iter(
            webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
        ))?;
        let sample = measure_on(&tls, || async {
            state
                .private_probe(transport, &target)
                .await
                .map_err(|error| {
                    error
                        .downcast_ref::<MtlsFailure>()
                        .copied()
                        .map_or("unavailable", failure_code)
                })
        })
        .await;
        Ok(sample)
    };
    setup.await.unwrap_or_else(|failure| Sample {
        at: now(),
        attempts: 1,
        failure: Some(failure),
        ..Sample::default()
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Latency,
    Download,
    Upload,
}

async fn measure_on<F: Future<Output = Result<(BoxStream, bool)>> + Send>(
    tls: &TlsConnector,
    mut dial: impl FnMut() -> F,
) -> Sample {
    use Step::*;
    let mut sample = Sample::default();
    let mut delays = ArrayVec::<f64, 3>::new();
    for step in [Latency, Latency, Latency, Download, Upload] {
        sample.attempts += 1;
        let probe = async {
            let started = Instant::now();
            let (stream, reused) = dial().await?;
            let server = ServerName::try_from(HOST).map_err(|_| "https")?;
            let stream = tls.connect(server, stream).await.map_err(|_| "https")?;
            let timing = exchange(stream, step, started).await?;
            Ok((timing, reused))
        };
        match timeout(DEADLINE, probe).await.unwrap_or(Err("timeout")) {
            Ok((timing, reused)) => {
                sample.successes += 1;
                sample.reused += u8::from(reused);
                match step {
                    Latency => delays.push(timing),
                    Download => sample.download_mbps = Some(timing),
                    Upload => sample.upload_mbps = Some(timing),
                }
            }
            Err(failure) => {
                sample.failure = Some(failure);
                if step != Latency
                    || delays.is_empty()
                    || !matches!(failure, "transfer" | "timeout")
                {
                    break;
                }
            }
        }
    }
    sample.at = now();
    if delays.len() > 1 {
        sample.jitter_ms = Some(
            delays
                .windows(2)
                .map(|pair| (pair[1] - pair[0]).abs())
                .sum::<f64>()
                / (delays.len() - 1) as f64,
        );
    }
    delays.sort_unstable_by(f64::total_cmp);
    sample.ttfb_ms = match delays.as_slice() {
        [a, b] => Some((a + b) / 2.0),
        _ => delays.get(delays.len() / 2).copied(),
    };
    sample
}

async fn exchange(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    step: Step,
    started: Instant,
) -> Result<f64> {
    let (method, path, payload, expected) = match step {
        Step::Latency => ("GET", "/__down?bytes=1".into(), Bytes::new(), 1),
        Step::Download => (
            "GET",
            format!("/__down?bytes={DOWNLOAD}"),
            Bytes::new(),
            DOWNLOAD,
        ),
        Step::Upload => ("POST", "/__up".into(), Bytes::from_static(&[0; UPLOAD]), 0),
    };
    let length = payload.len();
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, HOST)
        .header(header::CONNECTION, "close")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::ACCEPT_ENCODING, "identity")
        .header(header::CONTENT_LENGTH, length)
        .body(Full::new(payload))
        .map_err(|_| "response")?;
    let meter = Meter {
        stream,
        first_byte: None,
        tail: 0,
        sent: None,
    };
    let (mut sender, connection) = http1::Builder::new()
        .max_buf_size(32 * 1024)
        .handshake(TokioIo::new(meter))
        .await
        .map_err(|_| "transfer")?;
    let transfer = Instant::now();
    let receive = async move {
        let response = sender.send_request(request).await.map_err(|_| "transfer")?;
        if !(response.status() == StatusCode::OK
            || (step == Step::Upload && response.status() == StatusCode::NO_CONTENT))
            || response
                .headers()
                .get_all(header::CONTENT_ENCODING)
                .iter()
                .any(|h| !h.as_bytes().eq_ignore_ascii_case(b"identity"))
        {
            return Err("response");
        }
        let limit = if step == Step::Upload { 4096 } else { expected };
        let mut body = response.into_body();
        let mut received = 0;
        while let Some(frame) = body.frame().await {
            if let Some(chunk) = frame.map_err(|_| "transfer")?.data_ref() {
                received += chunk.len();
                if received > limit {
                    return Err("transfer");
                }
            }
        }
        if step != Step::Upload && received != expected {
            return Err("transfer");
        }
        Ok(())
    };
    let drive = async { connection.without_shutdown().await.map_err(|_| "transfer") };
    let (parts, ()) = tokio::try_join!(drive, receive)?;
    let meter = parts.io.into_inner();
    if meter.sent != Some(length) {
        return Err("transfer");
    }
    let first = meter.first_byte.ok_or("response")?;
    if step == Step::Latency {
        return Ok(first.duration_since(started).as_secs_f64() * 1000.0);
    }
    Ok((length + expected) as f64 * 8.0 / (transfer.elapsed().as_secs_f64().max(1e-6) * 1e6))
}

// Count plaintext actually written below HTTP. A server can return 200 before
// the request body has finished, and the headers may span several writes.
struct Meter<S> {
    stream: S,
    first_byte: Option<Instant>,
    tail: u32,
    sent: Option<usize>,
}

impl<S: AsyncRead + Unpin> AsyncRead for Meter<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        ready!(Pin::new(&mut self.stream).poll_read(cx, buf))?;
        if buf.filled().len() > before && self.first_byte.is_none() {
            self.first_byte = Some(Instant::now());
        }
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Meter<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let n = ready!(Pin::new(&mut self.stream).poll_write(cx, buf))?;
        if let Some(sent) = &mut self.sent {
            *sent += n;
        } else {
            for (i, byte) in buf[..n].iter().enumerate() {
                self.tail = self.tail << 8 | u32::from(*byte);
                if self.tail == u32::from_be_bytes(*b"\r\n\r\n") {
                    self.sent = Some(n - i - 1);
                    break;
                }
            }
        }
        Poll::Ready(Ok(n))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests;
