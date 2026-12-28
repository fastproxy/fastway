//! https://github.com/anytls/anytls-go/blob/main/docs/protocol.md
use std::io::{self, ErrorKind};

use anyhow::{Result, ensure};
use bytes::Buf;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, split},
    sync::{Mutex, Notify},
};

use super::{super::with_idle, socks_address};

const HEADER: usize = 7;
const STREAM: u32 = 1;
const WASTE: u8 = 0;
const SYN: u8 = 1;
const PSH: u8 = 2;
const FIN: u8 = 3;
const SETTINGS: u8 = 4;
const HEART_REQUEST: u8 = 8;
const HEART_RESPONSE: u8 = 9;

async fn header(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<(u8, u32, usize)> {
    let mut header = [0; HEADER];
    reader.read_exact(&mut header).await?;
    let mut bytes = header.as_slice();
    Ok((bytes.get_u8(), bytes.get_u32(), bytes.get_u16() as usize))
}

pub(super) async fn request(reader: &mut (impl AsyncRead + Unpin)) -> Result<String> {
    let padding = reader.read_u16().await? as usize;
    let mut buffer = [0; 1024];
    ensure!(padding <= buffer.len(), "oversized AnyTLS login");
    reader.read_exact(&mut buffer[..padding]).await?;
    let (cmd, id, size) = header(reader).await?;
    ensure!(
        cmd == SETTINGS && id == 0 && size <= buffer.len(),
        "invalid AnyTLS settings"
    );
    reader.read_exact(&mut buffer[..size]).await?;
    let mut versions = std::str::from_utf8(&buffer[..size])?
        .lines()
        .filter_map(|field| field.strip_prefix("v="));
    ensure!(
        versions.next() == Some("2") && versions.next().is_none(),
        "expected AnyTLS v2"
    );
    ensure!(
        header(reader).await? == (SYN, STREAM, 0),
        "expected AnyTLS SYN"
    );
    let (cmd, id, size) = header(reader).await?;
    ensure!(
        cmd == PSH && id == STREAM && size <= 257,
        "expected AnyTLS destination"
    );
    reader.read_exact(&mut buffer[..size]).await?;
    let mut frame = &buffer[..size];
    let authority = socks_address(&mut frame).await?;
    ensure!(frame.is_empty(), "unexpected data before AnyTLS SYNACK");
    Ok(authority)
}

pub(super) fn response(success: bool) -> &'static [u8] {
    // ServerSettings followed by SYNACK. A nonempty SYNACK means failure.
    if success {
        b"\x0a\0\0\0\0\0\x03v=2\x07\0\0\0\x01\0\0"
    } else {
        b"\x0a\0\0\0\0\0\x03v=2\x07\0\0\0\x01\0\x06denied"
    }
}

// A private client can finish the last padded packet after stream FIN.
pub(super) async fn drain_padding(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<()> {
    let mut remaining = 8192usize;
    let mut bytes = [0; HEADER];
    while reader.read(&mut bytes[..1]).await? != 0 {
        reader.read_exact(&mut bytes[1..]).await?;
        let size = u16::from_be_bytes([bytes[5], bytes[6]]) as usize;
        if bytes[0] != WASTE || HEADER + size > remaining {
            return Err(ErrorKind::InvalidData.into());
        }
        remaining -= HEADER + size;
        let mut scratch = [0; 1024];
        let mut left = size;
        while left > 0 {
            let n = left.min(scratch.len());
            reader.read_exact(&mut scratch[..n]).await?;
            left -= n;
        }
    }
    Ok(())
}

pub(super) async fn relay(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    upstream: impl AsyncRead + AsyncWrite + Unpin,
) -> io::Result<()> {
    let (mut recv, send) = split(stream);
    let (mut incoming, mut outgoing) = split(upstream);
    let send = Mutex::new(send);
    let progress = Notify::new();
    let upload = async {
        let mut body = Vec::new();
        loop {
            let (cmd, id, len) = header(&mut recv).await?;
            match (cmd, id, len) {
                (PSH, STREAM, 1..) | (WASTE, _, _) => {
                    body.resize(len, 0);
                    recv.read_exact(&mut body).await?;
                    if cmd == PSH {
                        outgoing.write_all(&body).await?;
                        progress.notify_one();
                    }
                }
                (FIN, STREAM, 0) => {
                    outgoing.shutdown().await?;
                    return drain_padding(&mut recv).await;
                }
                (HEART_REQUEST, _, 0) => {
                    let mut frame = [HEART_RESPONSE, 0, 0, 0, 0, 0, 0];
                    frame[1..5].copy_from_slice(&id.to_be_bytes());
                    let mut writer = send.lock().await;
                    writer.write_all(&frame).await?;
                    writer.flush().await?;
                }
                _ => return Err(ErrorKind::InvalidData.into()),
            }
        }
    };
    let download = async {
        let mut frame = vec![0; 16 * 1024];
        frame[1..5].copy_from_slice(&STREAM.to_be_bytes());
        loop {
            let n = incoming.read(&mut frame[HEADER..]).await?;
            frame[0] = if n == 0 { FIN } else { PSH };
            frame[5..7].copy_from_slice(&(n as u16).to_be_bytes());
            let mut writer = send.lock().await;
            writer.write_all(&frame[..HEADER + n]).await?;
            writer.flush().await?;
            if n == 0 {
                return writer.shutdown().await;
            }
            progress.notify_one();
        }
    };
    with_idle(
        async {
            tokio::try_join!(upload, download)?;
            Ok(())
        },
        &progress,
    )
    .await
}
