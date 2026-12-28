//! xray-h3 0.0.800 adds :scheme and :path even to ordinary CONNECT.
//! Replace the single opening HEADERS frame at its public QUIC boundary.
//! The library still drives control streams, response decoding and all DATA.
use futures_util::future::BoxFuture;
use std::{
    pin::{Pin, pin},
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
    time::Duration,
};

use anyhow::{Result, ensure};
use bytes::{Buf, BufMut, Bytes, BytesMut};
use h3::{
    error::Code,
    quic::{self, ConnectionErrorIncoming, StreamErrorIncoming, StreamId, WriteBuf},
};
use xray_proxy::outbound::Http2ConnectRequest;

pub(super) type Pending = Arc<Mutex<Option<Stream>>>;

pub(super) struct Connect<T> {
    inner: T,
    request: Pending,
}

impl Connect<h3_quinn::Connection> {
    pub(super) fn new(connection: quinn::Connection, request: Pending) -> Self {
        Self {
            inner: h3_quinn::Connection::new(connection),
            request,
        }
    }
}

impl Stream {
    pub(super) async fn new(
        connection: &quinn::Connection,
        request: &Http2ConnectRequest,
    ) -> Result<Self> {
        let mut headers = BytesMut::new();
        // HEADERS, two-byte QUIC length, zero dynamic QPACK references, static CONNECT.
        headers.extend_from_slice(&[1, 0, 0, 0, 0, 0xcf]);
        literal(&mut headers, ":authority", request.authority());
        for (key, value) in request.fields() {
            literal(&mut headers, key, value);
        }
        let size = headers.len() - 3;
        ensure!(size < 16384, "CONNECT header block too large");
        headers[1..3].copy_from_slice(&(0x4000 | size as u16).to_be_bytes());
        let (send, recv) = connection.open_bi().await?;
        Ok(Self {
            send,
            recv: Some(Receive(recv)),
            headers: headers.freeze(),
            pending: None,
            finishing: None,
        })
    }
}

// RFC 9204 §4.5.6. All literals, including proxy-authorization, are never indexed.
fn literal(block: &mut BytesMut, name: &str, value: &str) {
    for (text, flags, mask) in [(name, 0x30, 7usize), (value, 0, 127)] {
        block.put_u8(flags | text.len().min(mask) as u8);
        if text.len() >= mask {
            let mut remaining = text.len() - mask;
            while remaining >= 128 {
                block.put_u8(remaining as u8 | 0x80);
                remaining >>= 7;
            }
            block.put_u8(remaining as u8);
        }
        block.extend_from_slice(text.as_bytes());
    }
}

pub(super) struct Stream {
    send: quinn::SendStream,
    recv: Option<Receive>,
    headers: Bytes,
    pending: Option<WriteBuf<Bytes>>,
    finishing: Option<BoxFuture<'static, Result<(), StreamErrorIncoming>>>,
}

pub(super) struct Receive(quinn::RecvStream);

fn stream_error(err: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> StreamErrorIncoming {
    StreamErrorIncoming::Unknown(err.into())
}

impl quic::Connection<Bytes> for Connect<h3_quinn::Connection> {
    type RecvStream = h3_quinn::RecvStream;
    type OpenStreams = Connect<h3_quinn::OpenStreams>;
    fn poll_accept_recv(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Result<Self::RecvStream, ConnectionErrorIncoming>> {
        quic::Connection::<Bytes>::poll_accept_recv(&mut self.inner, cx)
    }
    fn poll_accept_bidi(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Result<Stream, ConnectionErrorIncoming>> {
        ready!(quic::Connection::<Bytes>::poll_accept_bidi(
            &mut self.inner,
            cx
        ))?;
        Poll::Ready(Err(ConnectionErrorIncoming::InternalError(
            "unexpected server request stream".into(),
        )))
    }
    fn opener(&self) -> Self::OpenStreams {
        Connect {
            inner: quic::Connection::<Bytes>::opener(&self.inner),
            request: self.request.clone(),
        }
    }
}

impl<T> quic::OpenStreams<Bytes> for Connect<T>
where
    T: quic::OpenStreams<Bytes, SendStream = h3_quinn::SendStream<Bytes>>,
{
    type BidiStream = Stream;
    type SendStream = h3_quinn::SendStream<Bytes>;
    fn poll_open_bidi(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Poll<Result<Stream, StreamErrorIncoming>> {
        Poll::Ready(
            self.request
                .lock()
                .unwrap()
                .take()
                .ok_or_else(|| stream_error("CONNECT already opened")),
        )
    }
    fn poll_open_send(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Result<Self::SendStream, StreamErrorIncoming>> {
        self.inner.poll_open_send(cx)
    }
    fn close(&mut self, code: Code, reason: &[u8]) {
        self.inner.close(code, reason);
    }
}

impl quic::SendStream<Bytes> for Stream {
    fn send_data<D: Into<WriteBuf<Bytes>>>(&mut self, data: D) -> Result<(), StreamErrorIncoming> {
        let data = data.into();
        if !self.headers.is_empty() {
            if data.chunk().first() != Some(&1) {
                return Err(stream_error("expected CONNECT headers"));
            }
        } else if self.pending.replace(data).is_some() {
            return Err(stream_error("overlapping CONNECT writes"));
        }
        Ok(())
    }
    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), StreamErrorIncoming>> {
        let buf: &mut dyn Buf = match self.pending.as_mut() {
            Some(data) => data,
            None => &mut self.headers,
        };
        while buf.has_remaining() {
            let n = ready!(Pin::new(&mut self.send).poll_write(cx, buf.chunk()))
                .map_err(stream_error)?;
            if n == 0 {
                return Poll::Ready(Err(stream_error("CONNECT write made no progress")));
            }
            buf.advance(n);
        }
        self.pending = None;
        Poll::Ready(Ok(()))
    }
    fn poll_finish(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), StreamErrorIncoming>> {
        // A server-first FIN can make this the last active handle. Keep it until
        // Quinn acknowledges the upload, or dropping it discards queued bytes.
        if self.finishing.is_none() {
            self.send.finish().map_err(stream_error)?;
            let stopped = self.send.stopped();
            self.finishing = Some(Box::pin(async move {
                if tokio::time::timeout(Duration::from_secs(30), stopped)
                    .await
                    .map_err(stream_error)?
                    .map_err(stream_error)?
                    .is_some()
                {
                    return Err(stream_error("proxy stopped CONNECT upload"));
                }
                Ok(())
            }));
        }
        self.finishing.as_mut().unwrap().as_mut().poll(cx)
    }
    fn send_id(&self) -> StreamId {
        u64::from(self.send.id()).try_into().unwrap()
    }
    fn reset(&mut self, code: u64) {
        let _ = self
            .send
            .reset(quinn::VarInt::from_u64(code).unwrap_or(quinn::VarInt::MAX));
    }
}

impl quic::RecvStream for Receive {
    type Buf = Bytes;
    fn poll_data(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Result<Option<Bytes>, StreamErrorIncoming>> {
        let mut future = pin!(self.0.read_chunk(64 * 1024, true));
        future
            .as_mut()
            .poll(cx)
            .map_ok(|chunk| chunk.map(|c| c.bytes))
            .map_err(stream_error)
    }
    fn recv_id(&self) -> StreamId {
        u64::from(self.0.id()).try_into().unwrap()
    }
    fn stop_sending(&mut self, code: u64) {
        let _ = self
            .0
            .stop(quinn::VarInt::from_u64(code).unwrap_or(quinn::VarInt::MAX));
    }
}

impl quic::RecvStream for Stream {
    type Buf = Bytes;
    fn poll_data(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Result<Option<Bytes>, StreamErrorIncoming>> {
        self.recv.as_mut().unwrap().poll_data(cx)
    }
    fn recv_id(&self) -> StreamId {
        self.recv.as_ref().unwrap().recv_id()
    }
    fn stop_sending(&mut self, code: u64) {
        self.recv.as_mut().unwrap().stop_sending(code)
    }
}

impl quic::BidiStream<Bytes> for Stream {
    type SendStream = Self;
    type RecvStream = Receive;
    fn split(mut self) -> (Self::SendStream, Self::RecvStream) {
        let recv = self.recv.take().unwrap();
        (self, recv)
    }
}

#[test]
fn never_indexes_credentials_and_encodes_long_values() {
    let mut block = BytesMut::new();
    literal(&mut block, "proxy-authorization", &"a".repeat(300));
    assert_eq!(&block[..24], b"\x37\x0cproxy-authorization\x7f\xad\x01");
    assert_eq!(&block[24..], &[b'a'; 300]);
}
