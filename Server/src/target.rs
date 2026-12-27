use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};

use nix::ifaddrs::getifaddrs;
use std::io::{self, ErrorKind};
use tokio::{net::TcpStream, sync::Semaphore, task::spawn_blocking};

static LOOKUPS: Semaphore = Semaphore::const_new(32);

fn local_addresses() -> io::Result<Vec<Ipv4Addr>> {
    let local: Vec<_> = getifaddrs()?
        .flat_map(|iface| [iface.address, iface.broadcast])
        .flatten()
        .filter_map(|addr| addr.as_sockaddr_in().map(|addr| addr.ip()))
        .collect();
    if local.is_empty() {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(local)
}

pub struct Target<'a> {
    host: Host<'a>,
    port: u16,
}

enum Host<'a> {
    Address(Ipv4Addr),
    Name(&'a str),
}

impl<'a> Target<'a> {
    pub fn parse(authority: &'a str) -> Option<Self> {
        let (name, port) = authority.rsplit_once(':')?;
        let port = match port {
            "80" => 80,
            "443" => 443,
            _ => return None,
        };
        let host = if let Ok(address) = name.parse() {
            Host::Address(address)
        } else {
            let valid_label = |label: &str| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            };
            let (_, suffix) = name.rsplit_once('.')?;
            if name.len() > 253
                || !name.split('.').all(valid_label)
                || !suffix.bytes().any(|c| c.is_ascii_alphabetic())
                || [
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
            {
                return None;
            }
            Host::Name(name)
        };
        Some(Self { host, port })
    }

    pub async fn connect(&self) -> io::Result<TcpStream> {
        let host = match self.host {
            Host::Address(ip) => ip.to_string(),
            Host::Name(name) => format!("{name}."),
        };
        let port = self.port;
        // getaddrinfo can outlive the async timeout. Keep its permit until it returns.
        let permit = LOOKUPS.try_acquire().map_err(|_| ErrorKind::WouldBlock)?;
        let vetted = spawn_blocking(move || {
            let _permit = permit;
            let addresses = (host.as_str(), port).to_socket_addrs()?.collect();
            allowed_addresses(addresses, &local_addresses()?)
        })
        .await??;
        TcpStream::connect(vetted.as_slice()).await
    }
}

fn allowed_addresses(
    addresses: Vec<SocketAddr>,
    local: &[Ipv4Addr],
) -> io::Result<Vec<SocketAddr>> {
    let mut vetted = Vec::new();
    for address in addresses {
        let IpAddr::V4(ip) = address.ip().to_canonical() else {
            continue;
        };
        if !public(ip) || local.contains(&ip) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        vetted.push(SocketAddr::new(ip.into(), address.port()));
    }
    if vetted.is_empty() {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(vetted)
}

fn public(ip: Ipv4Addr) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authority_requires_an_unambiguous_web_destination() {
        for valid in [
            "www.example.com:443",
            "1.1.1.1:80",
            "xn--bcher-kva.example:443",
        ] {
            assert!(Target::parse(valid).is_some());
        }
        for invalid in [
            "example.com",
            "example.com:8080",
            "example.com:0443",
            "127.1:80",
            "example.com.:443",
            "host:443",
            "foo..com:443",
            "bad-.com:443",
            "user@example.com:443",
            "https://example.com:443",
            "a.test/path:80",
            "a.localhost:443",
            "metadata.google.internal:80",
            "[::ffff:127.0.0.1]:443",
        ] {
            assert!(Target::parse(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn rejects_entire_mixed_answer_with_nonpublic_or_local_ipv4() {
        let local = ["1.2.3.4".parse().unwrap()];
        let public = "1.1.1.1:443".parse().unwrap();
        assert_eq!(
            allowed_addresses(vec![public], &local).unwrap(),
            vec![public]
        );
        for blocked in [
            "0.0.0.0:80",
            "10.0.0.1:80",
            "100.100.100.200:80",
            "127.0.0.1:80",
            "169.254.169.254:80",
            "172.16.0.1:80",
            "192.168.0.1:80",
            "192.0.2.1:80",
            "198.18.0.1:80",
            "203.0.113.1:80",
            "224.0.0.1:80",
            "255.255.255.255:80",
            "[::ffff:127.0.0.1]:80",
            "168.63.129.16:80",
            "1.2.3.4:80",
        ] {
            let answer = vec![public, blocked.parse().unwrap()];
            assert!(allowed_addresses(answer, &local).is_err(), "{blocked}");
        }
        assert!(allowed_addresses(vec!["[::1]:443".parse().unwrap()], &local).is_err());
        assert!(allowed_addresses(vec![], &local).is_err());
    }
}
