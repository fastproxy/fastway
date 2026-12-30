use std::{
    io,
    net::IpAddr,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};

use bytes::{Buf, BufMut, Bytes, BytesMut};
use futures_util::TryStreamExt;
use rand::{Rng, seq::IndexedRandom};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::TcpStream,
    time::{Sleep, sleep},
};
use tokio_util::{
    codec::{Decoder, Encoder, Framed},
    io::{SinkWriter, StreamReader},
};

use crate::outbound::{BoxStream, private_ss::BULK_THRESHOLD};

mod ticket;

const RECORD: usize = 16 * 1024;
const HEADER_LIMIT: usize = 8192;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid SSR transport response")
}

fn bad_options() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "invalid SSR transport settings",
    )
}

#[derive(Clone)]
pub(super) struct Obfs {
    hosts: Vec<String>,
    mode: Mode,
}

#[derive(Clone)]
enum Mode {
    Http { method: Method, headers: String },
    Ticket { fast: bool },
}

#[derive(Clone, Copy)]
enum Method {
    Get,
    Post,
    Mix,
}

impl Obfs {
    pub(super) fn new(name: &str, server: &str, port: u16, param: &str) -> io::Result<Self> {
        if param.len() > HEADER_LIMIT || port == 0 {
            return Err(bad_options());
        }
        let (names, custom) = param.split_once('#').unwrap_or((param, ""));
        let mode = match name {
            "http_simple" | "http_post" | "http_mix" => Mode::Http {
                method: match name {
                    "http_simple" => Method::Get,
                    "http_post" => Method::Post,
                    _ => Method::Mix,
                },
                headers: custom_headers(custom)?,
            },
            "tls1.2_ticket_auth" | "tls1.2_ticket_fastauth" if !param.contains('#') => {
                Mode::Ticket {
                    fast: name == "tls1.2_ticket_fastauth",
                }
            }
            _ => return Err(bad_options()),
        };
        let names = if names.is_empty() { server } else { names };
        let hosts = names
            .split(',')
            .map(|name| {
                let host = name.trim_matches(' ');
                let unbracketed = host
                    .strip_prefix('[')
                    .and_then(|v| v.strip_suffix(']'))
                    .unwrap_or(host);
                let ip = unbracketed.parse::<IpAddr>().ok();
                if host.is_empty()
                    || host.len() > 253
                    || (ip.is_none()
                        && !host
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_')))
                {
                    return Err(bad_options());
                }
                Ok(match mode {
                    Mode::Http { .. } => {
                        let mut authority = if matches!(ip, Some(IpAddr::V6(_))) {
                            format!("[{unbracketed}]")
                        } else {
                            unbracketed.to_owned()
                        };
                        if port != 80 {
                            authority.push_str(&format!(":{port}"));
                        }
                        authority
                    }
                    Mode::Ticket { .. } if ip.is_some() => String::new(),
                    Mode::Ticket { .. } => host.to_owned(),
                })
            })
            .collect::<io::Result<_>>()?;
        Ok(Self { hosts, mode })
    }

    pub(super) fn prepare_origin(&self, address: &mut Vec<u8>, iv_len: usize) {
        // Strict HTTP peers require at least 13 bytes in the initial record.
        // Use the SSR address prefix so no application data has to arrive first.
        if matches!(self.mode, Mode::Http { .. }) && iv_len + address.len() < 13 {
            let padding = rand::random::<[u8; 8]>();
            address.splice(..0, [0x80, 8].into_iter().chain(padding));
        }
    }

    pub(super) fn uses_tickets(&self) -> bool {
        matches!(self.mode, Mode::Ticket { .. })
    }

    pub(super) fn overhead(&self) -> usize {
        match self.mode {
            Mode::Ticket { .. } => 5,
            Mode::Http { .. } => 0,
        }
    }

    pub(super) async fn open(
        &self,
        socket: TcpStream,
        key: &[u8],
        iv_len: usize,
        head_len: usize,
        origin: bool,
    ) -> io::Result<BoxStream> {
        let host = self
            .hosts
            .choose(&mut rand::rng())
            .ok_or_else(bad_options)?;
        let mut framed = match &self.mode {
            Mode::Http { method, headers } => {
                let post = match method {
                    Method::Get => false,
                    Method::Post => true,
                    Method::Mix => rand::random(),
                };
                let head = iv_len.saturating_add(head_len).clamp(13, 512);
                Framed::new(
                    socket,
                    Wire::Http {
                        request: Some(HttpRequest {
                            head,
                            post,
                            host: host.clone(),
                            headers: headers.clone(),
                        }),
                        response: true,
                    },
                )
            }
            Mode::Ticket { fast } => {
                let (auth, hello, finished) = ticket::handshake(key, host)?;
                let mut wire = Framed::new(socket, Wire::Handshake(auth));
                if *fast {
                    wire.write_buffer_mut().extend_from_slice(&hello);
                } else {
                    wire.get_mut().write_all(&hello).await?;
                    wire.try_next().await?.ok_or_else(invalid)?;
                }
                wire.write_buffer_mut().extend_from_slice(&finished);
                wire
            }
        };
        framed.set_backpressure_boundary(RECORD);
        let stream = Transport {
            inner: SinkWriter::new(StreamReader::new(framed)),
            deadline: None,
            flush_on_read: false,
        };
        // Authenticated protocols already combine reads after checking frames.
        // With origin, collect a bounded number of ready ticket records here.
        if origin && self.uses_tickets() {
            Ok(Box::new(super::Batch::<_, 6>::new(stream)))
        } else {
            Ok(Box::new(stream))
        }
    }
}

fn custom_headers(text: &str) -> io::Result<String> {
    let mut headers = String::new();
    let text = text
        .replace("\\r\\n", "\n")
        .replace("\\n", "\n")
        .replace("\r\n", "\n");
    for line in text.trim_end_matches('\n').split_terminator('\n') {
        let (key, value) = line.split_once(':').ok_or_else(bad_options)?;
        let key = http::HeaderName::from_bytes(key.as_bytes()).map_err(|_| bad_options())?;
        if key == http::header::HOST || http::HeaderValue::from_str(value).is_err() {
            return Err(bad_options());
        }
        headers.push_str(line);
        headers.push_str("\r\n");
    }
    Ok(headers)
}

struct HttpRequest {
    head: usize,
    post: bool,
    host: String,
    headers: String,
}

impl HttpRequest {
    fn encode(&self, data: &[u8], dst: &mut BytesMut) {
        let n = if data.len() <= self.head + 64 {
            data.len()
        } else {
            self.head + rand::rng().random_range(0..=64)
        };
        dst.extend_from_slice(if self.post { b"POST /" } else { b"GET /" });
        const HEX: &[u8] = b"0123456789abcdef";
        for &b in &data[..n] {
            dst.extend_from_slice(&[b'%', HEX[(b >> 4) as usize], HEX[(b & 15) as usize]]);
        }
        dst.extend_from_slice(b" HTTP/1.1\r\nHost: ");
        dst.extend_from_slice(self.host.as_bytes());
        dst.extend_from_slice(b"\r\n");
        if self.headers.is_empty() {
            dst.extend_from_slice(b"Accept: */*\r\nConnection: keep-alive\r\n");
            if self.post {
                let boundary = rand::random::<u64>();
                dst.extend_from_slice(
                    format!("Content-Type: multipart/form-data; boundary={boundary:016x}\r\n")
                        .as_bytes(),
                );
            }
        } else {
            dst.extend_from_slice(self.headers.as_bytes());
        }
        dst.extend_from_slice(b"\r\n");
        dst.extend_from_slice(&data[n..]);
    }
}

enum Wire {
    Http {
        request: Option<HttpRequest>,
        response: bool,
    },
    Handshake(ticket::Auth),
    Records {
        until_bulk: usize,
    },
}

impl Encoder<&[u8]> for Wire {
    type Error = io::Error;

    fn encode(&mut self, data: &[u8], dst: &mut BytesMut) -> io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        match self {
            Self::Http { request, .. } => match request.take() {
                Some(request) => request.encode(data, dst),
                None => dst.extend_from_slice(data),
            },
            Self::Handshake(_) | Self::Records { .. } => {
                dst.extend_from_slice(&[23, 3, 3]);
                dst.put_u16(data.len() as u16);
                dst.extend_from_slice(data);
            }
        }
        Ok(())
    }
}

impl Decoder for Wire {
    type Item = Bytes;
    type Error = io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> io::Result<Option<Bytes>> {
        match self {
            Self::Http { response, .. } => {
                if *response {
                    let mut fields = [httparse::EMPTY_HEADER; 64];
                    let mut reply = httparse::Response::new(&mut fields);
                    let status = reply
                        .parse(&src[..src.len().min(HEADER_LIMIT)])
                        .map_err(|_| invalid())?;
                    let httparse::Status::Complete(n) = status else {
                        return if src.len() >= HEADER_LIMIT {
                            Err(invalid())
                        } else {
                            Ok(None)
                        };
                    };
                    if reply.code != Some(200) {
                        return Err(invalid());
                    }
                    src.advance(n);
                    *response = false;
                }
                Ok((!src.is_empty()).then(|| src.split().freeze()))
            }
            Self::Handshake(auth) => {
                let Some(n) = auth.verify(src)? else {
                    return Ok(None);
                };
                src.advance(n);
                *self = Self::Records {
                    until_bulk: BULK_THRESHOLD,
                };
                Ok(Some(Bytes::new()))
            }
            Self::Records { until_bulk } => {
                let Some(len) = ticket::record_len(src, 23)? else {
                    // Grow only after receiving bulk data, including a run of
                    // small records. Reserve space for the next two reads.
                    if *until_bulk == 0 {
                        src.reserve(2 * RECORD);
                    }
                    return Ok(None);
                };
                *until_bulk = until_bulk.saturating_sub(len - 5);
                src.advance(5);
                Ok(Some(src.split_to(len - 5).freeze()))
            }
        }
    }

    fn decode_eof(&mut self, src: &mut BytesMut) -> io::Result<Option<Bytes>> {
        let frame = self.decode(src)?;
        if frame.is_none()
            && (!src.is_empty()
                || matches!(self, Self::Handshake(_) | Self::Http { response: true, .. }))
        {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(frame)
    }
}

struct Transport {
    inner: SinkWriter<StreamReader<Framed<TcpStream, Wire>, Bytes>>,
    deadline: Option<Pin<Box<Sleep>>>,
    flush_on_read: bool,
}

impl AsyncRead for Transport {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        dst: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        // Flush a completed write if the caller switches to reading. A pending
        // writer owns its socket waker and must still be able to read concurrently.
        if self.flush_on_read
            && let Poll::Ready(result) = Pin::new(&mut self.inner).poll_flush(cx)
        {
            self.flush_on_read = false;
            result?;
        }
        let result = Pin::new(&mut self.inner).poll_read(cx, dst);
        if result.is_pending()
            && matches!(self.inner.get_ref().get_ref().codec(), Wire::Handshake(_))
        {
            let timer = self
                .deadline
                .get_or_insert_with(|| Box::pin(sleep(Duration::from_secs(8))));
            if timer.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
            }
        } else {
            self.deadline = None;
        }
        result
    }
}

impl AsyncWrite for Transport {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.inner).poll_write(cx, &data[..data.len().min(RECORD)]);
        self.flush_on_read = matches!(result, Poll::Ready(Ok(_)));
        result
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.flush_on_read = false;
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.flush_on_read = false;
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests;
