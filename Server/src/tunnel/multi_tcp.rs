use std::net::{Ipv4Addr, Ipv6Addr};

use anyhow::{Result, bail, ensure};
use sha2::{Digest, Sha224};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::server::TlsStream;

use super::{DIAL, HEADER, Target, Upstream};
use crate::private_transport::Transport;

mod anytls;
#[path = "../../../Shared/private_tcp_auth.rs"]
mod auth;

type Client = TlsStream<TcpStream>;

pub(crate) async fn serve(kind: Transport, mut tls: Client) -> Result<()> {
    let authority = timeout(HEADER, request(kind, &mut tls)).await??;
    let upstream = match Target::parse(&authority) {
        Some(target) => timeout(DIAL, target.connect())
            .await
            .ok()
            .and_then(Result::ok),
        None => None,
    };
    respond(kind, tls, upstream).await
}

async fn respond(kind: Transport, mut tls: Client, upstream: Option<Upstream>) -> Result<()> {
    let response: &[u8] = match (kind, upstream.is_some()) {
        (Transport::Socks4 | Transport::Socks4a, true) => &[0, 90, 0, 0, 0, 0, 0, 0],
        (Transport::Socks4 | Transport::Socks4a, false) => &[0, 91, 0, 0, 0, 0, 0, 0],
        (Transport::Socks5, true) => &[5, 0, 0, 1, 0, 0, 0, 0, 0, 0],
        (Transport::Socks5, false) => &[5, 2, 0, 1, 0, 0, 0, 0, 0, 0],
        (Transport::Vless, true) => &[0, 0],
        (Transport::Trojan, true) => &auth::TROJAN_CONNECTED,
        (Transport::AnyTls, connected) => anytls::response(connected),
        (Transport::Vless | Transport::Trojan, false) => &[],
        _ => bail!("unsupported private TCP protocol"),
    };
    timeout(HEADER, async {
        tls.write_all(response).await?;
        if upstream.is_none() {
            tls.shutdown().await
        } else {
            tls.flush().await
        }
    })
    .await??;
    if let Some(upstream) = upstream {
        if kind == Transport::AnyTls {
            match upstream {
                Upstream::Tcp(socket) => anytls::relay(tls, socket).await?,
                Upstream::Udp(flow) => {
                    flow.serve_framed_stream(async |socket| anytls::relay(tls, socket).await)
                        .await?
                }
            }
        } else {
            upstream.pipe(tls).await?;
        }
    }
    Ok(())
}

async fn request(kind: Transport, tls: &mut Client) -> Result<String> {
    match kind {
        Transport::Socks4 | Transport::Socks4a => socks4(tls, kind).await,
        Transport::Socks5 => {
            expect(tls, [5, 1, 0]).await?;
            tls.write_all(&[5, 0]).await?;
            tls.flush().await?;
            expect(tls, [5, 1, 0]).await?;
            socks_address(tls).await
        }
        Transport::Vless => {
            let user_id = auth::vless(tls.get_ref().1)?;
            expect(tls, [0]).await?;
            expect(tls, user_id).await?;
            expect(tls, [0, 1]).await?;
            let port = tls.read_u16().await?;
            let host = address(tls, Encoding::Vless).await?;
            Ok(format!("{host}:{port}"))
        }
        Transport::Trojan => {
            let password = auth::trojan(tls.get_ref().1)?;
            let hash = format!("{:x}", Sha224::digest(password.as_bytes()));
            let mut actual = [0u8; 56];
            tls.read_exact(&mut actual).await?;
            ensure!(
                bool::from(actual.ct_eq(hash.as_bytes())),
                "bad Trojan credential"
            );
            expect(tls, *b"\r\n\x01").await?;
            let addr = socks_address(tls).await?;
            expect(tls, *b"\r\n").await?;
            Ok(addr)
        }
        Transport::AnyTls => {
            let auth = auth::anytls(tls.get_ref().1)?;
            expect(tls, auth).await?;
            anytls::request(tls).await
        }
        _ => bail!("unsupported private TCP protocol"),
    }
}

async fn expect<const N: usize>(
    stream: &mut (impl AsyncRead + Unpin),
    expected: [u8; N],
) -> Result<()> {
    let mut bytes = [0; N];
    stream.read_exact(&mut bytes).await?;
    ensure!(
        bool::from(bytes.ct_eq(&expected)),
        "invalid private TCP handshake"
    );
    Ok(())
}

async fn socks4(reader: &mut (impl AsyncRead + Unpin), kind: Transport) -> Result<String> {
    expect(reader, [4, 1]).await?;
    let port = reader.read_u16().await?;
    let ip = Ipv4Addr::from(reader.read_u32().await?);
    expect(reader, [0]).await?;
    if !ip.octets().starts_with(&[0, 0, 0]) {
        return Ok(format!("{ip}:{port}"));
    }
    ensure!(
        kind == Transport::Socks4a && !ip.is_unspecified(),
        "invalid SOCKS4 address"
    );
    let mut name = Vec::new();
    loop {
        let byte = reader.read_u8().await?;
        if byte == 0 {
            break;
        }
        ensure!(name.len() < 253, "SOCKS4a hostname exceeds limit");
        name.push(byte);
    }
    ensure!(!name.contains(&b':'), "invalid SOCKS4a hostname");
    Ok(format!("{}:{port}", std::str::from_utf8(&name)?))
}

async fn socks_address(reader: &mut (impl AsyncRead + Unpin)) -> Result<String> {
    let host = address(reader, Encoding::Socks).await?;
    let port = reader.read_u16().await?;
    Ok(format!("{host}:{port}"))
}

enum Encoding {
    Socks,
    Vless,
}

async fn address(reader: &mut (impl AsyncRead + Unpin), encoding: Encoding) -> Result<String> {
    match (encoding, reader.read_u8().await?) {
        (_, 1) => Ok(Ipv4Addr::from(reader.read_u32().await?).to_string()),
        (Encoding::Vless, 3) | (Encoding::Socks, 4) => {
            Ok(format!("[{}]", Ipv6Addr::from(reader.read_u128().await?)))
        }
        (Encoding::Vless, 2) | (Encoding::Socks, 3) => {
            let size = reader.read_u8().await? as usize;
            ensure!((1..=253).contains(&size), "invalid hostname length");
            let mut name = vec![0; size];
            reader.read_exact(&mut name).await?;
            ensure!(!name.contains(&b':'), "invalid hostname");
            Ok(String::from_utf8(name)?)
        }
        _ => bail!("unsupported address type"),
    }
}

#[cfg(test)]
mod tests;
