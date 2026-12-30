use std::{
    io,
    pin::Pin,
    sync::Mutex,
    task::{Context, Poll},
};

use anyhow::{Context as _, Result};
use bytes::{Bytes, BytesMut};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::TcpStream,
};
use tokio_util::{
    codec::{Decoder, Encoder, Framed},
    io::{SinkWriter, StreamReader},
};
use zeroize::Zeroizing;

use super::{BoxStream, Destination};
use crate::config::Node;

mod auth;
mod chain;
mod cipher;
mod obfs;

pub struct Client {
    cipher: cipher::Cipher,
    obfs: Option<obfs::Obfs>,
    protocol: Option<Protocol>,
}

struct Protocol {
    name: String,
    param: Zeroizing<String>,
    identity: Mutex<ConnectionId>,
}

#[derive(Clone, Copy)]
struct ConnectionId {
    client: [u8; 8],
    counter: u32,
}

impl ConnectionId {
    fn new() -> Self {
        Self {
            client: rand::random(),
            counter: rand::random_range(1..0x100_0000),
        }
    }

    fn take(&mut self) -> Self {
        if self.counter >= 0xff00_0000 {
            *self = Self::new();
        }
        let current = *self;
        self.counter += 1;
        current
    }
}

impl Client {
    pub(super) fn new(node: &Node) -> Result<Self> {
        let password = node
            .password
            .as_deref()
            .filter(|s| !s.is_empty())
            .context("missing proxy password")?;
        let method = node.cipher.as_deref().context("SSR cipher is missing")?;
        let name = node.protocol.as_deref().unwrap_or("origin");
        let param = node.protocol_param.as_deref().unwrap_or_default();
        let obfs = match node.obfs.as_deref().unwrap_or("plain") {
            "plain" => None,
            name => Some(obfs::Obfs::new(
                name,
                &node.server,
                node.port,
                node.obfs_param.as_deref().unwrap_or_default(),
            )?),
        };
        let protocol = if name == "origin" {
            None
        } else {
            if name.starts_with("auth_chain_") {
                chain::validate(name, param)?;
            } else {
                auth::validate(name, param)?;
            }
            Some(Protocol {
                name: name.to_owned(),
                param: Zeroizing::new(param.to_owned()),
                identity: Mutex::new(ConnectionId::new()),
            })
        };
        Ok(Self {
            cipher: cipher::Cipher::new(
                method,
                password,
                name,
                obfs.as_ref().is_some_and(obfs::Obfs::uses_tickets),
            )?,
            obfs,
            protocol,
        })
    }

    pub(super) async fn open(
        &self,
        socket: TcpStream,
        destination: &Destination,
    ) -> Result<BoxStream> {
        let mut address = Vec::with_capacity(destination.host.len() + 4);
        destination.append_socks_address(&mut address);
        let key = self.cipher.key();
        let iv = self.cipher.iv();
        let (socket, overhead): (BoxStream, _) = match &self.obfs {
            // Keep Linux splice available for an unwrapped socket.
            None if cfg!(target_os = "macos")
                && self.protocol.is_none()
                && self.cipher.is_plain() =>
            {
                (Box::new(plain_stream(socket)), 0)
            }
            None => (Box::new(socket), 0),
            Some(obfs) => {
                if self.protocol.is_none() {
                    obfs.prepare_origin(&mut address, iv.len());
                }
                (
                    obfs.open(
                        socket,
                        key,
                        iv.len(),
                        address.len(),
                        self.protocol.is_none(),
                    )
                    .await?,
                    obfs.overhead(),
                )
            }
        };
        let mut wire = self.cipher.open(socket, &iv)?;
        if let Some(protocol) = &self.protocol {
            let id = protocol.identity.lock().unwrap().take();
            let name = protocol.name.as_str();
            let param = protocol.param.as_str();
            let frames = if name.starts_with("auth_chain_") {
                Frames::Chain(Box::new(chain::Chain::new(
                    name, key, &iv, param, overhead, id,
                )?))
            } else {
                Frames::Auth(Box::new(auth::Auth::new(
                    name, key, &iv, param, overhead, id,
                )?))
            };
            let stream = SinkWriter::new(StreamReader::new(Framed::new(wire, frames)));
            wire = Box::new(Batch::<_, 12>::new(stream));
        }
        wire.write_all(&address).await?;
        wire.flush().await?;
        Ok(wire)
    }
}

// Keep the original decoder's read granularity when a bulk download is
// followed by short writes. Buffer two full relay reads before backpressure.
fn plain_stream<T: AsyncRead + AsyncWrite + Unpin>(
    socket: T,
) -> impl AsyncRead + AsyncWrite + Unpin {
    let mut stream = Framed::new(socket, Plain);
    stream.set_backpressure_boundary(128 * 1024);
    SinkWriter::new(StreamReader::new(stream))
}

struct Plain;

impl Encoder<&[u8]> for Plain {
    type Error = io::Error;

    fn encode(&mut self, input: &[u8], dst: &mut BytesMut) -> io::Result<()> {
        dst.extend_from_slice(input);
        Ok(())
    }
}

impl Decoder for Plain {
    type Item = Bytes;
    type Error = io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> io::Result<Option<Bytes>> {
        Ok((!src.is_empty()).then(|| src.split().freeze()))
    }
}

// A single peer write often spans several records. Drain only
// immediately ready data and return to the relay on the first Pending.
struct Batch<T, const LIMIT: usize> {
    stream: T,
    error: Option<io::Error>,
}

impl<T, const LIMIT: usize> Batch<T, LIMIT> {
    fn new(stream: T) -> Self {
        Self {
            stream,
            error: None,
        }
    }
}

impl<T: AsyncRead + Unpin, const LIMIT: usize> AsyncRead for Batch<T, LIMIT> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        if let Some(error) = self.error.take() {
            return Poll::Ready(Err(error));
        }
        let start = buf.filled().len();
        for _ in 0..LIMIT {
            let current = buf.filled().len();
            match Pin::new(&mut self.stream).poll_read(cx, buf) {
                Poll::Ready(Ok(())) => {
                    if buf.remaining() == 0 || buf.filled().len() == current {
                        break;
                    }
                }
                other if current == start => return other,
                Poll::Pending => break,
                Poll::Ready(Err(error)) => {
                    self.error = Some(error);
                    break;
                }
            }
        }
        Poll::Ready(Ok(()))
    }
}

impl<T: AsyncWrite + Unpin, const LIMIT: usize> AsyncWrite for Batch<T, LIMIT> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

const AUTH_READ: usize = 32 * 1024;

enum Frames {
    Auth(Box<auth::Auth>),
    Chain(Box<chain::Chain>),
}

impl Encoder<&[u8]> for Frames {
    type Error = io::Error;

    fn encode(&mut self, input: &[u8], dst: &mut BytesMut) -> io::Result<()> {
        let payload = match self {
            Self::Auth(auth) => auth.encode(input)?,
            Self::Chain(chain) => chain.encode(input)?,
        };
        dst.extend_from_slice(&payload);
        Ok(())
    }
}

impl Decoder for Frames {
    type Item = Bytes;
    type Error = io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> io::Result<Option<Bytes>> {
        if src.is_empty() {
            return Ok(None);
        }
        let data = match self {
            Self::Auth(auth) => auth.decode(src)?,
            Self::Chain(chain) => chain.decode(src)?,
        };
        src.clear();
        if data.len() >= super::private_ss::BULK_THRESHOLD {
            src.reserve(AUTH_READ);
        }
        Ok((!data.is_empty()).then(|| Bytes::from(data)))
    }

    fn decode_eof(&mut self, src: &mut BytesMut) -> io::Result<Option<Bytes>> {
        let data = self.decode(src)?;
        let partial = match self {
            Self::Auth(auth) => auth.is_pending(),
            Self::Chain(chain) => chain.is_pending(),
        };
        if data.is_none() && partial {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{FutureExt, StreamExt, stream};
    use tokio::io::AsyncReadExt;

    #[tokio::test]
    async fn plain_stream_flushes_small_writes_and_handles_backpressure_and_half_close()
    -> io::Result<()> {
        let (socket, mut target) = tokio::io::duplex(127);
        let mut client = plain_stream(socket);
        client.write_all(b"ping").await?;
        client.flush().await?;
        let mut ping = [0; 4];
        target.read_exact(&mut ping).await?;
        assert_eq!(&ping, b"ping");
        let block = vec![42; 64 * 1024];
        for _ in 0..2 {
            client.write_all(&block).now_or_never().unwrap()?;
        }
        assert!(client.write(b"end").now_or_never().is_none());
        let mut received = Vec::new();
        tokio::try_join!(
            async {
                client.write_all(b"end").await?;
                client.shutdown().await
            },
            target.read_to_end(&mut received)
        )?;
        assert_eq!(received.len(), 2 * block.len() + 3);
        assert!(received[..2 * block.len()].iter().all(|b| *b == 42));
        assert_eq!(&received[2 * block.len()..], b"end");
        target.write_all(b"tail").await?;
        target.shutdown().await?;
        received.clear();
        client.read_to_end(&mut received).await?;
        assert_eq!(received, b"tail");
        Ok(())
    }

    fn batch(
        chunks: impl futures_util::Stream<Item = io::Result<Bytes>> + Unpin,
    ) -> impl AsyncRead + Unpin {
        Batch::<_, 12>::new(StreamReader::new(chunks))
    }

    #[tokio::test]
    async fn ready_chunks_do_not_wait_for_more_or_lose_errors() {
        let chunks = stream::iter([
            Ok(Bytes::from_static(b"abc")),
            Ok(Bytes::from_static(b"def")),
        ]);
        let mut reader = batch(chunks.chain(stream::pending()));
        let mut out = [0; 8];
        assert_eq!(reader.read(&mut out).now_or_never().unwrap().unwrap(), 6);
        assert_eq!(&out[..6], b"abcdef");
        assert!(reader.read(&mut out).now_or_never().is_none());

        let mut reader = batch(stream::iter([
            Ok(Bytes::from_static(b"abc")),
            Err(io::ErrorKind::InvalidData.into()),
        ]));
        assert_eq!(reader.read(&mut out).await.unwrap(), 3);
        assert_eq!(&out[..3], b"abc");
        assert_eq!(
            reader.read(&mut out).await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[tokio::test]
    async fn ready_stream_yields_and_preserves_partial_reads() {
        let mut reader = batch(stream::iter(
            (0u8..64).map(|value| Ok(Bytes::from(vec![value; 3]))),
        ));
        let mut out = [0; 200];
        let n = reader.read(&mut out[..4]).await.unwrap();
        assert_eq!(n, 4);
        let m = reader.read(&mut out[n..]).await.unwrap();
        assert!(m > 0 && m <= 36);
        reader.read_exact(&mut out[n + m..192]).await.unwrap();
        for (i, chunk) in out[..192].as_chunks::<3>().0.iter().enumerate() {
            assert_eq!(chunk, &[i as u8; 3]);
        }
        assert_eq!(reader.read(&mut out).await.unwrap(), 0);
    }

    #[test]
    fn authentication_grows_after_bulk_data_and_rejects_truncated_tails() {
        let id = ConnectionId::new();
        let mut codec = Frames::Auth(Box::new(
            auth::Auth::new("verify_simple", b"sample", b"", "", 0, id).unwrap(),
        ));
        let mut wire = BytesMut::with_capacity(8192);
        codec.encode(b"short", &mut wire).unwrap();
        assert_eq!(codec.decode(&mut wire).unwrap().unwrap(), &b"short"[..]);
        assert_eq!(wire.capacity(), 8192);
        let payload = vec![4; 5000];
        codec.encode(&payload, &mut wire).unwrap();
        codec.encode(b"more", &mut wire).unwrap();
        wire.truncate(wire.len() - 1);
        assert_eq!(codec.decode(&mut wire).unwrap().unwrap(), payload);
        assert_eq!(wire.capacity(), AUTH_READ);
        assert_eq!(
            codec.decode_eof(&mut wire).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
}
