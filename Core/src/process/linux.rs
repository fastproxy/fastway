use super::Source;
use std::{
    fs,
    io::{BufRead, BufReader},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    os::unix::fs::MetadataExt,
    path::PathBuf,
    time::{Duration, Instant},
};

pub(super) fn resolve(source: Source, udp: bool) -> Option<PathBuf> {
    let end = Instant::now() + Duration::from_millis(250);
    let uid = unsafe { libc::geteuid() };
    let mut inode = None;
    let proto = if udp { "udp" } else { "tcp" };
    for suffix in ["", "6"] {
        let file = match fs::File::open(format!("/proc/net/{proto}{suffix}")) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        for line in BufReader::new(file).lines().skip(1) {
            if Instant::now() >= end {
                return None;
            }
            let line = line.ok()?;
            let mut fields = line.split_ascii_whitespace();
            let local = address(fields.nth(1)?)?;
            if local.port() != source.local.port() {
                continue;
            }
            let remote = address(fields.next()?)?;
            if source.matches(local, remote, udp) {
                let id = socket_inode(fields, uid)?;
                if inode.replace(id).is_some() {
                    return None;
                }
            }
        }
    }
    let target = PathBuf::from(format!("socket:[{}]", inode?));
    let mut owner = None;
    for process in fs::read_dir("/proc").ok()?.flatten() {
        if !process
            .file_name()
            .as_encoded_bytes()
            .iter()
            .all(u8::is_ascii_digit)
        {
            continue;
        }
        if !process.metadata().is_ok_and(|meta| meta.uid() == uid) {
            continue;
        }
        let Ok(fds) = fs::read_dir(process.path().join("fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            if Instant::now() >= end {
                return None;
            }
            if fs::read_link(fd.path()).ok().as_ref() == Some(&target) {
                if owner.is_some() {
                    return None;
                }
                owner = Some(fd.path());
                break;
            }
        }
    }
    let fd = owner?;
    let path = fs::read_link(fd.parent()?.parent()?.join("exe")).ok()?;
    (fs::read_link(fd).ok()? == target).then_some(path)
}

fn socket_inode(mut after_address: std::str::SplitAsciiWhitespace<'_>, uid: u32) -> Option<u64> {
    // /proc/net/{tcp,udp} columns following the peer: state, queues,
    // timer, retransmits, uid, timeout and inode.
    let owner = after_address.nth(4)?.parse::<u32>().ok()?;
    let inode = after_address.nth(1)?.parse::<u64>().ok()?;
    (owner == uid && inode != 0).then_some(inode)
}

fn address(field: &str) -> Option<SocketAddr> {
    let (hex, port) = field.split_once(':')?;
    let word = |s: &str| Some(u32::from_str_radix(s, 16).ok()?.to_ne_bytes());
    let ip = match hex.len() {
        8 => IpAddr::V4(Ipv4Addr::from(word(hex)?)),
        32 => {
            let mut ip = [0; 16];
            for (i, chunk) in ip.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                chunk.copy_from_slice(&word(hex.get(i * 8..i * 8 + 8)?)?);
            }
            IpAddr::V6(Ipv6Addr::from(ip))
        }
        _ => return None,
    };
    Some(SocketAddr::new(ip, u16::from_str_radix(port, 16).ok()?))
}

#[test]
fn socket_owner_must_match_even_when_the_core_can_read_other_accounts() {
    let record = "01 00000000:00000000 00:00000000 00000000 1000 0 31294 1";
    assert_eq!(
        socket_inode(record.split_ascii_whitespace(), 1000),
        Some(31294)
    );
    assert_eq!(socket_inode(record.split_ascii_whitespace(), 0), None);
    assert_eq!(
        socket_inode("01 0 0 0 1000 0 0".split_ascii_whitespace(), 1000),
        None
    );
}
