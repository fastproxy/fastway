use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const SERVICE: &str = "192.0.2.1:65535";
pub const MAGIC: &[u8; 6] = b"FWUDP\x01";
pub const MAX_AUTHORITY: usize = 253 + 1 + 5;
pub const MAX_PACKET: usize = 65507;

pub async fn check_version(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<()> {
    let mut magic = [0; MAGIC.len()];
    reader.read_exact(&mut magic).await?;
    if &magic != MAGIC {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(())
}

pub async fn read_packet(
    reader: &mut (impl AsyncRead + Unpin),
    buffer: &mut Vec<u8>,
) -> io::Result<()> {
    let size = usize::from(reader.read_u16().await?);
    if size > MAX_PACKET {
        return Err(ErrorKind::InvalidData.into());
    }
    buffer.resize(size, 0);
    reader.read_exact(buffer).await?;
    Ok(())
}

pub async fn write_packet(
    writer: &mut (impl AsyncWrite + Unpin),
    frame: &mut [u8],
) -> io::Result<()> {
    let size = frame
        .len()
        .checked_sub(2)
        .filter(|n| *n <= MAX_PACKET)
        .ok_or(ErrorKind::InvalidInput)?;
    frame[..2].copy_from_slice(&(size as u16).to_be_bytes());
    writer.write_all(frame).await?;
    writer.flush().await
}

pub(crate) fn gateway_ip(ip: IpAddr) -> bool {
    !ip.is_unspecified()
        && !ip.is_multicast()
        && match ip {
            IpAddr::V4(ip) => !ip.is_broadcast(),
            IpAddr::V6(ip) => !ip.is_unicast_link_local() && ip.to_ipv4_mapped().is_none(),
        }
}

pub fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public(v4),
        IpAddr::V6(v6) => {
            // Accept only native global unicast. Exclude special-purpose assignments,
            // documentation and transition prefixes even within 2000::/3.
            let segments = v6.segments();
            matches!(segments[0], 0x2000..=0x3fff)
                && !matches!(
                    segments,
                    [0x2001, 0..=0x1ff | 0xdb8, ..]
                        | [0x2002 | 0x3ffe, ..]
                        | [0x2620, 0x4f, 0x8000, ..]
                        | [0x3fff, 0..=0xfff, ..]
                )
        }
    }
}

pub fn public(ip: Ipv4Addr) -> bool {
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_documentation()
        || matches!(
            ip.octets(),
            [0 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [192, 0, 0, _]
                | [192, 31, 196, _]
                | [192, 52, 193, _]
                | [192, 88, 99, _]
                | [192, 175, 48, _]
                | [198, 18 | 19, ..]
                | [168, 63, 129, 16]
        ))
}

pub fn valid_domain(name: &str) -> bool {
    let valid_label = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
    };
    let Some((_, suffix)) = name.rsplit_once('.') else {
        return false;
    };
    name.len() <= 253
        && name.split('.').all(valid_label)
        && suffix.bytes().any(|c| c.is_ascii_alphabetic())
        && ![
            "localhost",
            "local",
            "internal",
            "localdomain",
            "lan",
            "home",
            "arpa",
            "onion",
        ]
        .iter()
        .any(|blocked| suffix.eq_ignore_ascii_case(blocked))
}
