//! A root registration and each subsequent, unprivileged flow start with MAGIC.
//! Each flow then carries a u16-sized JSON header, followed by TCP bytes or
//! u16-sized UDP datagrams. All lengths are big-endian.
use std::{
    io,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt};

pub const MAGIC: &[u8; 4] = b"FWT1";
pub const HANDSHAKE: Duration = Duration::from_secs(3);

pub fn socket_path(pid: i32, port: u16) -> PathBuf {
    PathBuf::from(format!("/tmp/fastway-{pid}-{port}/tun.sock"))
}

pub fn valid_domain(name: &str) -> bool {
    name.len() <= 253
        && name.parse::<IpAddr>().is_err()
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Header {
    pub local: SocketAddr,
    pub remote: SocketAddr,
    pub udp: bool,
    pub domain: Option<String>,
}

pub async fn check_version(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<()> {
    let mut version = [0; 4];
    stream.read_exact(&mut version).await?;
    if &version != MAGIC {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

impl Header {
    pub async fn read(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<Self> {
        check_version(stream).await?;
        let size = stream.read_u16().await? as usize;
        if size > 512 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = [0; 512];
        stream.read_exact(&mut bytes[..size]).await?;
        let header: Self = serde_json::from_slice(&bytes[..size])?;
        if header.local.port() == 0
            || header.remote.port() == 0
            || header.local.is_ipv4() != header.remote.is_ipv4()
            || header
                .domain
                .as_deref()
                .is_some_and(|name| !valid_domain(name))
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(header)
    }
}
