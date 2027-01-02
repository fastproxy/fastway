#[path = "../../../Shared/mieru.rs"]
mod mieru;
#[path = "../../../Shared/snell.rs"]
mod snell;

use std::{
    future::ready,
    net::{Ipv4Addr, Ipv6Addr},
};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use bytes::BytesMut;
use futures_util::{StreamExt, TryStreamExt};
use ring::rand::{SecureRandom, SystemRandom};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf, join, split},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::server::TlsStream;
use tokio_util::{
    codec::{FramedRead, FramedWrite},
    io::{SinkWriter, StreamReader},
};

use super::{DIAL, HEADER, Target, Upstream};
use crate::private_transport::Transport;

pub(crate) async fn serve(kind: Transport, tls: TlsStream<TcpStream>) -> Result<()> {
    let key = tls.get_ref().1.export_keying_material(
        [0u8; 32],
        b"EXPORTER-fastway-inner",
        Some(kind.alpn()),
    )?;
    let password = STANDARD_NO_PAD.encode(key);
    session(kind, tls, &password).await
}

async fn session<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    kind: Transport,
    socket: S,
    password: &str,
) -> Result<()> {
    match kind {
        Transport::Snell => {
            let (authority, pending) = timeout(HEADER, Snell::request(socket, password)).await??;
            let upstream = connect(&authority).await?;
            let client = timeout(HEADER, pending.accept(password)).await??;
            upstream.pipe(client).await?;
        }
        Transport::Mieru => {
            let (authority, pending) = timeout(HEADER, Mieru::request(socket, password)).await??;
            let upstream = connect(&authority).await?;
            let client = timeout(HEADER, pending.accept()).await??;
            upstream.pipe(client).await?;
        }
        _ => bail!("invalid paired transport"),
    }
    Ok(())
}

async fn connect(authority: &str) -> Result<Upstream> {
    let target = Target::parse(authority).context("invalid paired destination")?;
    let upstream = timeout(DIAL, target.connect()).await??;
    Ok(upstream)
}

fn authority(request: &[u8], protocol: Transport) -> Result<String> {
    let (host, port) = match (protocol, request) {
        (Transport::Snell, [1, 1, 0, len, rest @ ..])
        | (Transport::Mieru, [5, 1, 0, 3, len, rest @ ..])
            if (1..=253).contains(len) && rest.len() == usize::from(*len) + 2 =>
        {
            let (host, port) = rest.split_at(usize::from(*len));
            (std::str::from_utf8(host)?.to_owned(), port)
        }
        (Transport::Mieru, [5, 1, 0, 1, a, b, c, d, port @ ..]) if port.len() == 2 => {
            (Ipv4Addr::new(*a, *b, *c, *d).to_string(), port)
        }
        (Transport::Mieru, [5, 1, 0, 4, rest @ ..]) if rest.len() == 18 => {
            let (ip, port) = rest.split_at(16);
            (Ipv6Addr::from(<[u8; 16]>::try_from(ip)?).to_string(), port)
        }
        _ => bail!("invalid paired CONNECT request"),
    };
    Ok(super::host_port(
        &host,
        u16::from_be_bytes(port.try_into()?),
    ))
}

struct Snell<S> {
    input: FramedRead<ReadHalf<S>, snell::Records>,
    output: WriteHalf<S>,
    salt: [u8; 16],
}

impl<S: AsyncRead + AsyncWrite + Unpin> Snell<S> {
    async fn request(mut socket: S, psk: &str) -> Result<(String, Self)> {
        let mut salt = [0; 16];
        socket.read_exact(&mut salt).await?;
        let rx = snell::Direction::new(snell::Format::PAIRED, psk, &salt)?;
        let (input, output) = split(socket);
        let mut input = FramedRead::new(input, snell::Records { rx, body: None });
        let request = input.try_next().await?.context("missing Snell request")?;
        let authority = authority(&request, Transport::Snell)?;
        Ok((
            authority,
            Self {
                input,
                output,
                salt,
            },
        ))
    }

    async fn accept(mut self, psk: &str) -> Result<impl AsyncRead + AsyncWrite + Unpin> {
        let mut salt = [0; 16];
        snell::random(&mut salt)?;
        ensure!(self.salt != salt, "repeated Snell salt");
        let mut tx = snell::Direction::new(snell::Format::PAIRED, psk, &salt)?;
        let mut wire = BytesMut::from(&salt[..]);
        tx.frame(&[0], &mut wire)?;
        self.output.write_all(&wire).await?;
        self.output.flush().await?;
        let data = self
            .input
            .take_while(|record| ready(!matches!(record, Ok(data) if data.is_empty())));
        let reader = StreamReader::new(data);
        let writer = SinkWriter::new(FramedWrite::new(self.output, tx));
        Ok(join(reader, writer))
    }
}

fn open_mieru(
    password: &str,
    nonce: [u8; mieru::NONCE],
    wire: [u8; mieru::HEADER + mieru::TAG],
    now: u64,
) -> Result<(mieru::Direction, usize, u8)> {
    let secret = mieru::secret(mieru::PAIRED_USER, password);
    // The first record can cross the two-minute key boundary during a TCP handshake.
    let (mut rx, header) = [now, now.saturating_sub(120), now.saturating_add(120)]
        .into_iter()
        .find_map(|epoch| {
            let mut rx = mieru::Direction {
                cipher: mieru::cipher(&secret, epoch),
                nonce,
                id: 0,
                seq: 0,
            };
            let mut header = wire;
            rx.open(&mut header).ok()?;
            Some((rx, header))
        })
        .context("Mieru authentication failed")?;
    let u32_at = |i: usize| u32::from_be_bytes(header[i..i + 4].try_into().unwrap());
    let len = u16::from_be_bytes([header[15], header[16]]) as usize;
    ensure!(
        header[0] == mieru::OPEN
            && header[14] == 0
            && u32_at(2).abs_diff((now / 60) as u32) <= 1
            && u32_at(6) != 0
            && u32_at(10) == 0
            && (1..=1024).contains(&len),
        "invalid Mieru open"
    );
    rx.id = u32_at(6);
    rx.seq = 1;
    Ok((rx, len, header[17]))
}

struct Mieru<S> {
    socket: S,
    rx: mieru::Direction,
    nonce: [u8; mieru::NONCE],
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> Mieru<S> {
    async fn request(mut socket: S, password: &str) -> Result<(String, Self)> {
        use mieru::{HEADER, NONCE, PAIRED_USER, TAG};
        let mut nonce = [0; NONCE];
        socket.read_exact(&mut nonce).await?;
        ensure!(
            nonce[20..] == mieru::hint(PAIRED_USER, &nonce),
            "invalid Mieru user"
        );
        let mut wire = [0; HEADER + TAG];
        socket.read_exact(&mut wire).await?;
        let (mut rx, len, suffix) = open_mieru(password, nonce, wire, mieru::now()?)?;
        let request = rx.read_payload(&mut socket, 0, len, suffix).await?;
        let authority = authority(&request, Transport::Mieru)?;
        Ok((authority, Self { socket, rx, nonce }))
    }

    async fn accept(mut self) -> Result<impl AsyncRead + AsyncWrite + Unpin> {
        let mut nonce = [0; mieru::NONCE];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| anyhow::anyhow!("Mieru RNG failure"))?;
        ensure!(nonce != self.nonce, "repeated Mieru nonce");
        let mut tx = mieru::Sender::new(
            mieru::Direction {
                cipher: self.rx.cipher.clone(),
                nonce,
                id: self.rx.id,
                seq: 0,
            },
            mieru::DOWN,
        );
        let mut wire = BytesMut::from(&nonce[..]);
        tx.segment(mieru::OPENED, &[5, 0, 0, 1, 0, 0, 0, 0, 0, 0], &mut wire)?;
        self.socket.write_all(&wire).await?;
        self.socket.flush().await?;
        Ok(mieru::tunnel(self.socket, self.rx, tx, true))
    }
}

#[cfg(test)]
mod tests;
