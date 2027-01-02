use std::{
    io::{self, ErrorKind},
    net::{Ipv4Addr, Ipv6Addr},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Result, bail, ensure};
use bytes::{Buf, Bytes, BytesMut};
use marmo_proto::{vless::Uuid, vmess};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio_util::{
    codec::{Decoder, Encoder, Framed},
    io::{SinkWriter, StreamReader},
};

use super::private_ss;
use crate::private_transport::Transport;

pub(super) trait Wire: AsyncRead + AsyncWrite + Send + Unpin {}
impl<S: AsyncRead + AsyncWrite + Send + Unpin> Wire for S {}

pub(super) async fn accept(
    kind: Transport,
    socket: impl Wire + 'static,
    key: [u8; 32],
) -> Result<(String, Box<dyn Wire>)> {
    match kind {
        Transport::Shadowsocks | Transport::Ssr => {
            let mut stream = private_ss::stream(socket, &key, kind == Transport::Ssr)?;
            let host = match stream.read_u8().await? {
                1 => Ipv4Addr::from(stream.read_u32().await?).to_string(),
                3 => {
                    let mut host = vec![0; usize::from(stream.read_u8().await?)];
                    stream.read_exact(&mut host).await?;
                    ensure!(!host.contains(&b':'), "invalid hostname");
                    String::from_utf8(host)?
                }
                4 => format!("[{}]", Ipv6Addr::from(stream.read_u128().await?)),
                _ => bail!("unsupported private address"),
            };
            let port = stream.read_u16().await?;
            Ok((format!("{host}:{port}"), Box::new(stream)))
        }
        Transport::VMess => vmess_request(socket, key).await,
        _ => bail!("unsupported private record protocol"),
    }
}

async fn vmess_request(
    mut socket: impl Wire + 'static,
    key: [u8; 32],
) -> Result<(String, Box<dyn Wire>)> {
    let id = u128::from_be_bytes(key[..16].try_into()?);
    let command = vmess::CmdKey::derive(&Uuid::parse(&format!("{id:032x}"))?);
    let mut header = [0; vmess::REQUEST_HEADER_MAX];
    let mut read = 0;
    let request = loop {
        let n = socket.read(&mut header[read..]).await?;
        ensure!(n != 0, "incomplete VMess request");
        read += n;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        match vmess::request_progress(&header[..read], &command, now) {
            vmess::RequestProgress::NeedMore => continue,
            vmess::RequestProgress::Complete(request) => break request,
            _ => bail!("invalid VMess request"),
        }
    };
    ensure!(
        request.command == vmess::COMMAND_TCP
            && request.security == vmess::Security::Aes128Gcm
            && request.option
                == vmess::OPTION_STREAM | vmess::OPTION_MASKING | vmess::OPTION_PADDING,
        "unsupported private VMess request"
    );
    let mut stream = Framed::new(socket, Body::new(&request)?);
    stream
        .read_buffer_mut()
        .extend_from_slice(&header[request.consumed..read]);
    buffer_vmess_reply(&request, stream.write_buffer_mut())?;
    Ok((
        request.target.to_string(),
        Box::new(SinkWriter::new(StreamReader::new(stream))),
    ))
}

fn buffer_vmess_reply(request: &vmess::Request, buffer: &mut BytesMut) -> Result<()> {
    let mut reply = [0; 64];
    let len = vmess::encode_response(request, &mut reply)?;
    buffer.extend_from_slice(&reply[..len]);
    Ok(())
}

struct Body {
    recv: vmess::ChunkDecoder,
    send: vmess::ChunkEncoder,
    ended: bool,
    output: Vec<u8>,
}

impl Body {
    fn new(request: &vmess::Request) -> Result<Self> {
        let (key, iv) = vmess::response_keys(&request.body_key, &request.body_iv);
        let mut padding = [0; 64];
        rustls::crypto::ring::default_provider()
            .secure_random
            .fill(&mut padding)
            .map_err(|_| anyhow::anyhow!("VMess padding unavailable"))?;
        Ok(Self {
            recv: vmess::ChunkDecoder::new(
                request.security,
                &request.body_key,
                &request.body_iv,
                request.option,
            ),
            send: vmess::ChunkEncoder::new(request.security, &key, &iv, request.option, padding),
            ended: false,
            output: Vec::new(),
        })
    }
}

impl Decoder for Body {
    type Item = Bytes;
    type Error = io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> io::Result<Option<Bytes>> {
        if self.ended && !src.is_empty() {
            return Err(ErrorKind::InvalidData.into());
        }
        match self.recv.progress(src).map_err(io::Error::other)? {
            vmess::ChunkProgress::NeedMore { .. } => Ok(None),
            vmess::ChunkProgress::Complete { consumed, data } => {
                src.advance(consumed);
                self.ended = data.is_empty();
                Ok(Some(Bytes::from(data)))
            }
        }
    }
}

impl Encoder<&[u8]> for Body {
    type Error = io::Error;

    fn encode(&mut self, src: &[u8], dst: &mut BytesMut) -> io::Result<()> {
        for chunk in src.chunks(vmess::CHUNK_PLAINTEXT_MAX) {
            self.send
                .encode(chunk, &mut self.output)
                .map_err(io::Error::other)?;
            dst.extend_from_slice(&self.output);
        }
        Ok(())
    }
}
