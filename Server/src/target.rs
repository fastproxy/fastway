use crate::private_udp::{public_ip, valid_domain};
use std::collections::BTreeMap;
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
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
    local: impl FnOnce() -> io::Result<Vec<IpAddr>>,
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

fn local_addresses() -> io::Result<Vec<IpAddr>> {
    let local: Vec<_> = getifaddrs()?
        .flat_map(|iface| [iface.address, iface.broadcast])
        .flatten()
        .filter_map(|addr| {
            addr.as_sockaddr_in()
                .map(|v4| IpAddr::V4(v4.ip()))
                .or_else(|| {
                    addr.as_sockaddr_in6()
                        .map(|v6| IpAddr::V6(v6.ip()).to_canonical())
                })
        })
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
    Address(IpAddr),
    Name(&'a str),
}

impl<'a> Target<'a> {
    pub fn parse(authority: &'a str) -> Option<Self> {
        Self::parse_for(authority, |port| matches!(port, 80 | 443))
    }

    pub fn parse_for(authority: &'a str, allowed: impl FnOnce(u16) -> bool) -> Option<Self> {
        let (name, number) = authority.rsplit_once(':')?;
        if number.starts_with('0') || !number.as_bytes().first()?.is_ascii_digit() {
            return None;
        }
        let port = number.parse::<u16>().ok().filter(|&port| allowed(port))?;
        let host = if let Ok(address) = name.parse::<Ipv4Addr>() {
            Host::Address(address.into())
        } else if let Some(literal) = name.strip_prefix('[') {
            let address = literal.strip_suffix(']')?.parse::<Ipv6Addr>().ok()?;
            if address.to_ipv4_mapped().is_some() {
                return None;
            }
            Host::Address(address.into())
        } else {
            if !valid_domain(name) {
                return None;
            }
            Host::Name(name)
        };
        Some(Self { host, port })
    }

    pub async fn connect(&self) -> io::Result<TcpStream> {
        self.vetted_addresses().await?.connect().await
    }

    pub async fn vetted_addresses(&self) -> io::Result<Addresses> {
        let port = self.port;
        let addresses = match self.host {
            Host::Address(ip) => {
                let permit = LOOKUPS.try_acquire().map_err(|_| ErrorKind::WouldBlock)?;
                spawn_blocking(move || {
                    let _permit = permit;
                    allowed_addresses(vec![SocketAddr::new(ip, port)], &local_addresses()?)
                })
                .await?
            }
            Host::Name(name) => {
                lookup_name(
                    (format!("{}.", name.to_ascii_lowercase()), port),
                    |name, port| Ok((name, port).to_socket_addrs()?.collect()),
                    local_addresses,
                )
                .await
            }
        }?;
        Ok(Addresses::new(addresses))
    }
}

pub struct Addresses {
    pub preferred: Vec<SocketAddr>,
    pub alternate: Vec<SocketAddr>,
}

impl Addresses {
    fn new(mut preferred: Vec<SocketAddr>) -> Self {
        let first_v4 = preferred[0].is_ipv4();
        let mut alternate = Vec::new();
        preferred.retain(|addr| {
            let same_family = addr.is_ipv4() == first_v4;
            if !same_family && alternate.len() < MAX_ADDRESSES {
                alternate.push(*addr);
            }
            same_family
        });
        preferred.truncate(MAX_ADDRESSES);
        Self {
            preferred,
            alternate,
        }
    }

    async fn connect(&self) -> io::Result<TcpStream> {
        let primary = TcpStream::connect(self.preferred.as_slice());
        if self.alternate.is_empty() {
            return primary.await;
        }
        race(primary, TcpStream::connect(self.alternate.as_slice())).await
    }
}

const FAMILY_DELAY: Duration = Duration::from_millis(250);

async fn race<T>(
    preferred: impl Future<Output = io::Result<T>>,
    alternate: impl Future<Output = io::Result<T>>,
) -> io::Result<T> {
    tokio::pin!(preferred, alternate);
    match tokio::time::timeout(FAMILY_DELAY, &mut preferred).await {
        Ok(Ok(connected)) => Ok(connected),
        Ok(Err(_)) => alternate.await,
        Err(_) => tokio::select! {
            result = &mut preferred => match result {
                Ok(connected) => Ok(connected),
                Err(_) => alternate.await,
            },
            result = &mut alternate => match result {
                Ok(connected) => Ok(connected),
                Err(_) => preferred.await,
            },
        },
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
    local: impl FnOnce() -> io::Result<Vec<IpAddr>> + Send + 'static,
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

fn allowed_addresses(addresses: Vec<SocketAddr>, local: &[IpAddr]) -> io::Result<Vec<SocketAddr>> {
    if addresses.is_empty()
        || addresses.iter().any(|address| {
            !public_ip(address.ip())
                || local.contains(&address.ip())
                || matches!(address, SocketAddr::V6(v6) if v6.scope_id() != 0)
        })
    {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(addresses)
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

    fn local() -> io::Result<Vec<IpAddr>> {
        Ok(vec![Ipv4Addr::LOCALHOST.into()])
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
            Ok(vec![Ipv4Addr::new(1, 1, 1, 1).into()])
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
            "[2606:4700:4700::1111]:443",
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
            "[::ffff:8.8.8.8]:443",
            "2606:4700:4700::1111:443",
            "[2606:4700:4700::1111%1]:443",
            "[2606:4700:4700::1111]:22",
            "[1.1.1.1]:80",
        ] {
            assert!(Target::parse(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn rejects_forbidden_ipv6_even_with_other_public_answers() {
        let public_v6 = "[2606:4700:4700::1111]:443".parse().unwrap();
        let public_v4 = "8.8.8.8:443".parse().unwrap();
        let local = ["2001:4860:4860::8888".parse().unwrap()];
        for answer in [vec![public_v6], vec![public_v4, public_v6]] {
            assert_eq!(allowed_addresses(answer.clone(), &local).unwrap(), answer);
        }
        for blocked in [
            "[::]:443",
            "[::1]:443",
            "[::ffff:1.1.1.1]:443",
            "[::ffff:10.0.0.1]:443",
            "[64:ff9b::a00:1]:443",
            "[64:ff9b:1::a00:1]:443",
            "[100::1]:443",
            "[2001::1]:443",
            "[2001:2::1]:443",
            "[2001:20::1]:443",
            "[2001:db8::1]:443",
            "[2001:4860:4860::8888]:443",
            "[2002:7f00:1::]:443",
            "[2620:4f:8000::1]:443",
            "[3fff:fff::1]:443",
            "[fc00::1]:443",
            "[fd00:ec2::254]:443",
            "[fe80::1]:443",
            "[ff02::1]:443",
            "[2606:4700:4700::1111%1]:443",
        ] {
            let answer = vec![public_v6, public_v4, blocked.parse().unwrap()];
            assert_eq!(
                allowed_addresses(answer, &local).unwrap_err().kind(),
                ErrorKind::PermissionDenied,
                "{blocked}"
            );
        }
    }

    #[test]
    fn cache_hits_recheck_local_ipv6() {
        let cache = DnsCache::default();
        let key = ("example.test.".to_owned(), 443);
        let now = Instant::now();
        let v6: SocketAddr = "[2606:4700:4700::1111]:443".parse().unwrap();
        let answer = vec!["1.1.1.1:443".parse().unwrap(), v6];
        resolve(&cache, key.clone(), now, |_, _| Ok(answer), local).unwrap();
        let result = resolve(&cache, key, now, no_lookup, || Ok(vec![v6.ip()]));
        assert_eq!(result.unwrap_err().kind(), ErrorKind::PermissionDenied);
    }

    #[tokio::test(start_paused = true)]
    async fn fallback_starts_only_after_delay_or_failure() -> io::Result<()> {
        let start = tokio::time::Instant::now();
        let fast = race(async { Ok(1) }, async { panic!("unexpected fallback") }).await?;
        assert_eq!(fast, 1);
        let refused = async { Err(ErrorKind::ConnectionRefused.into()) };
        let fallback = race(refused, async { Ok(2) }).await?;
        assert_eq!(fallback, 2);
        assert_eq!(start.elapsed(), Duration::ZERO);

        let stalled = std::future::pending();
        assert_eq!(race(stalled, async { Ok(3) }).await?, 3);
        assert!((FAMILY_DELAY..FAMILY_DELAY * 2).contains(&start.elapsed()));
        let slow = async {
            tokio::time::sleep(FAMILY_DELAY * 2).await;
            Ok(4)
        };
        let refused = async { Err(ErrorKind::ConnectionRefused.into()) };
        assert_eq!(race(slow, refused).await?, 4);
        Ok(())
    }

    #[tokio::test]
    async fn tcp_can_fall_back_in_either_direction() -> io::Result<()> {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };
        for (unavailable, receiver) in [("[::1]:0", "127.0.0.1:0"), ("127.0.0.1:0", "[::1]:0")] {
            let receiver = TcpListener::bind(receiver).await?;
            let destination = receiver.local_addr()?;
            let addresses = Addresses::new(vec![unavailable.parse().unwrap(), destination]);
            let mut stream = addresses.connect().await?;
            assert_eq!(stream.peer_addr()?, destination);
            stream.write_all(b"ok").await?;
            let (mut peer, _) = receiver.accept().await?;
            let mut data = [0; 2];
            peer.read_exact(&mut data).await?;
            assert_eq!(&data, b"ok");
        }
        Ok(())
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
