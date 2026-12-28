use std::collections::BTreeMap;
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use nix::ifaddrs::getifaddrs;
use tokio::{net::TcpStream, sync::Semaphore, task::spawn_blocking};

static LOOKUPS: Semaphore = Semaphore::const_new(32);

// getaddrinfo exposes no record TTL. Limit reuse to a short burst of connections.
const DNS_LIFETIME: Duration = Duration::from_secs(5);
const MAX_ENTRIES: usize = 256;
const MAX_ADDRESSES: usize = 16;

struct Answer {
    expires: Instant,
    addresses: Vec<SocketAddr>,
}

type Name = (String, u16);
type DnsCache = Mutex<BTreeMap<Name, Answer>>;
type Pending = Mutex<BTreeMap<Name, Weak<tokio::sync::Mutex<()>>>>;
static PENDING: Pending = Mutex::new(BTreeMap::new());
static DNS: DnsCache = Mutex::new(BTreeMap::new());

fn resolve(
    cache: &DnsCache,
    key: (String, u16),
    now: Instant,
    lookup: impl FnOnce(&str, u16) -> io::Result<Vec<SocketAddr>>,
    local: impl FnOnce() -> io::Result<Vec<Ipv4Addr>>,
) -> io::Result<Vec<SocketAddr>> {
    let cached = cache
        .lock()
        .unwrap()
        .get(&key)
        .filter(|answer| answer.expires > now)
        .map(|answer| answer.addresses.clone());
    if let Some(addresses) = cached {
        let vetted = allowed_addresses(addresses, &local()?);
        if vetted.is_err() {
            cache.lock().unwrap().remove(&key);
        }
        return vetted;
    }

    let vetted = allowed_addresses(lookup(&key.0, key.1)?, &local()?)?;
    if vetted.len() <= MAX_ADDRESSES {
        let mut entries = cache.lock().unwrap();
        if entries.len() == MAX_ENTRIES && !entries.contains_key(&key) {
            let oldest = entries
                .iter()
                .min_by_key(|(_, a)| a.expires)
                .unwrap()
                .0
                .clone();
            entries.remove(&oldest);
        }
        entries.insert(
            key,
            Answer {
                expires: now + DNS_LIFETIME,
                addresses: vetted.clone(),
            },
        );
    }
    Ok(vetted)
}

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
        let port = self.port;
        let vetted = match self.host {
            Host::Address(ip) => {
                let permit = LOOKUPS.try_acquire().map_err(|_| ErrorKind::WouldBlock)?;
                spawn_blocking(move || {
                    let _permit = permit;
                    allowed_addresses(vec![SocketAddr::new(ip.into(), port)], &local_addresses()?)
                })
                .await??
            }
            Host::Name(name) => {
                lookup_name(
                    (format!("{}.", name.to_ascii_lowercase()), port),
                    |name, port| Ok((name, port).to_socket_addrs()?.collect()),
                    local_addresses,
                )
                .await?
            }
        };
        TcpStream::connect(vetted.as_slice()).await
    }
}

fn miss_lock(key: &Name) -> io::Result<Option<Arc<tokio::sync::Mutex<()>>>> {
    if DNS
        .lock()
        .unwrap()
        .get(key)
        .is_some_and(|a| a.expires > Instant::now())
    {
        return Ok(None);
    }
    let mut pending = PENDING.lock().unwrap();
    if let Some(lock) = pending.get(key).and_then(Weak::upgrade) {
        return Ok(Some(lock));
    }
    if pending.len() >= MAX_ENTRIES {
        pending.retain(|_, lock| lock.strong_count() > 0);
        if pending.len() >= MAX_ENTRIES {
            return Err(ErrorKind::WouldBlock.into());
        }
    }
    let lock = Arc::new(tokio::sync::Mutex::new(()));
    pending.insert(key.clone(), Arc::downgrade(&lock));
    Ok(Some(lock))
}

async fn lookup_name(
    key: Name,
    lookup: impl FnOnce(&str, u16) -> io::Result<Vec<SocketAddr>> + Send + 'static,
    local: impl FnOnce() -> io::Result<Vec<Ipv4Addr>> + Send + 'static,
) -> io::Result<Vec<SocketAddr>> {
    let guard = match miss_lock(&key)? {
        Some(lock) => Some(lock.lock_owned().await),
        None => None,
    };
    let permit = LOOKUPS.try_acquire().map_err(|_| ErrorKind::WouldBlock)?;
    spawn_blocking(move || {
        // getaddrinfo can outlive a cancelled dial. Hold both limits until it returns.
        let _permits = (guard, permit);
        resolve(&DNS, key, Instant::now(), lookup, local)
    })
    .await?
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

    #[tokio::test]
    async fn simultaneous_misses_share_one_resolution_and_recheck_each_dial() -> io::Result<()> {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let queries = Arc::new(AtomicUsize::new(0));
        let checks = Arc::new(AtomicUsize::new(0));
        let call = || {
            let queries = queries.clone();
            let checks = checks.clone();
            lookup_name(
                ("burst.example.".to_owned(), 443),
                move |_, _| {
                    queries.fetch_add(1, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(40));
                    Ok(vec!["1.1.1.1:443".parse().unwrap()])
                },
                move || {
                    checks.fetch_add(1, Ordering::Relaxed);
                    local()
                },
            )
        };
        let (a, b, c, d) = tokio::try_join!(call(), call(), call(), call())?;
        for answer in [a, b, c, d] {
            assert_eq!(answer, ["1.1.1.1:443".parse::<SocketAddr>().unwrap()]);
        }
        assert_eq!(checks.load(Ordering::Relaxed), 4);
        assert_eq!(queries.load(Ordering::Relaxed), 1);
        Ok(())
    }

    fn no_lookup(_: &str, _: u16) -> io::Result<Vec<SocketAddr>> {
        panic!("expected a cache hit")
    }

    fn local() -> io::Result<Vec<Ipv4Addr>> {
        Ok(vec![Ipv4Addr::LOCALHOST])
    }

    #[test]
    fn cache_hits_preserve_order_and_do_not_extend_expiry() {
        let cache = DnsCache::default();
        let key = ("example.test.".to_owned(), 443);
        let now = Instant::now();
        let answer = vec![
            "8.8.8.8:443".parse().unwrap(),
            "1.1.1.1:443".parse().unwrap(),
        ];
        resolve(&cache, key.clone(), now, |_, _| Ok(answer.clone()), local).unwrap();
        let hit = now + DNS_LIFETIME / 2;
        assert_eq!(
            resolve(&cache, key.clone(), hit, no_lookup, local).unwrap(),
            answer
        );
        let changed = vec!["1.0.0.1:443".parse().unwrap()];
        assert_eq!(
            resolve(
                &cache,
                key,
                now + DNS_LIFETIME,
                |_, _| Ok(changed.clone()),
                local
            )
            .unwrap(),
            changed
        );
    }

    #[test]
    fn new_local_address_denies_the_entire_hit_and_evicts_it() {
        let cache = DnsCache::default();
        let key = ("example.test.".to_owned(), 443);
        let now = Instant::now();
        let answer = vec![
            "8.8.8.8:443".parse().unwrap(),
            "1.1.1.1:443".parse().unwrap(),
        ];
        resolve(&cache, key.clone(), now, |_, _| Ok(answer), local).unwrap();
        let err = resolve(&cache, key.clone(), now, no_lookup, || {
            Ok(vec![Ipv4Addr::new(1, 1, 1, 1)])
        })
        .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::PermissionDenied);
        let err = resolve(
            &cache,
            key,
            now,
            |_, _| Err(ErrorKind::TimedOut.into()),
            local,
        )
        .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::TimedOut);
    }

    #[test]
    fn denied_failed_and_oversized_answers_are_never_reused() {
        let cache = DnsCache::default();
        let key = ("example.test.".to_owned(), 443);
        let now = Instant::now();
        let public = "1.1.1.1:443".parse().unwrap();
        let mixed = vec![public, "10.0.0.1:443".parse().unwrap()];
        let query = |result| resolve(&cache, key.clone(), now, |_, _| result, local);
        assert_eq!(
            query(Ok(mixed)).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            query(Err(ErrorKind::TimedOut.into())).unwrap_err().kind(),
            ErrorKind::TimedOut
        );
        let large = vec![public; MAX_ADDRESSES + 1];
        assert_eq!(query(Ok(large.clone())).unwrap(), large);
        assert_eq!(query(Ok(vec![public])).unwrap(), vec![public]);
    }

    #[test]
    fn a_full_cache_evicts_the_oldest_name() {
        let cache = DnsCache::default();
        let key = |i| (format!("{i}.example.test."), 443);
        let now = Instant::now();
        let public = "1.1.1.1:443".parse().unwrap();
        for i in 0..=MAX_ENTRIES {
            let start = now + Duration::from_millis(i as u64);
            resolve(&cache, key(i), start, |_, _| Ok(vec![public]), local).unwrap();
        }
        let later = now + Duration::from_secs(1);
        let err = resolve(
            &cache,
            key(0),
            later,
            |_, _| Err(ErrorKind::TimedOut.into()),
            local,
        )
        .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::TimedOut);
        assert_eq!(
            resolve(&cache, key(1), later, no_lookup, local).unwrap(),
            vec![public]
        );
    }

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
