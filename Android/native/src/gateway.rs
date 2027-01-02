use crate::{identity, private_udp};
use anyhow::{Result, ensure};
use fastway_core::mobile::{Engine, Pairing};
use fastway_tunnel::{TcpRelay, wire::Header};
use rustls::{RootCertStore, pki_types::CertificateDer, sign::CertifiedKey};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicI32, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::watch,
    time::sleep,
};
use x509_parser::{parse_x509_certificate, pem::parse_x509_pem};

pub(crate) static LAST_CONNECT: AtomicI32 = AtomicI32::new(0);

pub(crate) struct Gateway {
    pairing: Pairing,
    policy: Policy,
}

#[derive(Clone)]
pub(crate) struct Policy {
    address: IpAddr,
    alternate_ip: Option<IpAddr>,
    expires: watch::Sender<SystemTime>,
}

#[derive(Clone)]
pub(crate) struct PrivateRelay {
    pub engine: Arc<Engine>,
    policy: Policy,
}

fn expiry(der: &[u8], ca: bool) -> Result<SystemTime> {
    let (rest, cert) =
        parse_x509_certificate(der).map_err(|_| anyhow::anyhow!("invalid certificate"))?;
    ensure!(
        rest.is_empty() && cert.is_ca() == ca && cert.validity().is_valid(),
        "invalid certificate"
    );
    let seconds = u64::try_from(cert.validity().not_after.timestamp())?;
    let end = UNIX_EPOCH + Duration::from_secs(seconds);
    ensure!(end > SystemTime::now(), "expired");
    Ok(end)
}

fn certificate(bytes: &[u8]) -> Result<CertificateDer<'static>> {
    let bytes = bytes.trim_ascii();
    ensure!(
        bytes.starts_with(b"-----BEGIN CERTIFICATE-----"),
        "expected certificate"
    );
    let (rest, pem) = parse_x509_pem(bytes).map_err(|_| anyhow::anyhow!("invalid PEM"))?;
    ensure!(
        rest.is_empty() && pem.label == "CERTIFICATE",
        "expected one certificate"
    );
    Ok(pem.contents.into())
}

fn gateway_ips(input: &str) -> Result<(IpAddr, Option<IpAddr>)> {
    let parse = |value: &str| -> Result<IpAddr> {
        let ip: IpAddr = value.trim().parse()?;
        ensure!(private_udp::gateway_ip(ip), "invalid gateway address");
        Ok(ip)
    };
    let (first, second) = match input.split_once(',') {
        Some((first, second)) => (parse(first)?, Some(parse(second)?)),
        None => (parse(input)?, None),
    };
    ensure!(
        second.is_none_or(|ip| ip.is_ipv4() != first.is_ipv4()),
        "expected one address per family"
    );
    Ok((first, second))
}

impl Gateway {
    pub fn load(
        directory: &Path,
        ip: &str,
        ports: [i32; 4],
        client: &[u8],
        ca: &[u8],
    ) -> Result<Self> {
        let (ip, alternate_ip) = gateway_ips(ip)?;
        let [port, multi, quic, hy2] = ports;
        ensure!(port > 0, "invalid port");
        let optional = |n: i32| (n != 0).then(|| u16::try_from(n)).transpose();
        let address = SocketAddr::new(ip, port.try_into()?);
        let (multi, quic, hy2) = (optional(multi)?, optional(quic)?, optional(hy2)?);
        ensure!(multi != Some(address.port()), "duplicate TCP port");
        if quic.is_some() || hy2.is_some() {
            ensure!(
                quic.or(multi).unwrap_or(8443) != hy2.unwrap_or(address.port()),
                "duplicate UDP port"
            );
        }
        let client = certificate(client)?;
        let ca = certificate(ca)?;
        let validity = expiry(&client, false)?.min(expiry(&ca, true)?);
        RootCertStore::empty().add(ca.clone())?;
        let key = identity::key(directory)?;
        let provider = rustls::crypto::ring::default_provider();
        CertifiedKey::from_der(vec![client.clone()], key.clone_key().into(), &provider)?
            .keys_match()?;
        let (expires, _) = watch::channel(validity);
        let policy = Policy {
            address: ip,
            alternate_ip,
            expires: expires.clone(),
        };
        let pairing = Pairing {
            address,
            alternate_ip,
            multi,
            quic,
            hy2,
            client: client.as_ref().to_vec(),
            ca: ca.as_ref().to_vec(),
            key: key.secret_pkcs8_der().to_vec(),
            peer_checked: Arc::new(move |peer| {
                let Ok(end) = expiry(peer, false) else {
                    return false;
                };
                expires.send_if_modified(|until| {
                    if end >= *until {
                        return false;
                    }
                    *until = end;
                    true
                });
                *expires.borrow() > SystemTime::now()
            }),
        };
        Ok(Self { pairing, policy })
    }

    pub async fn start(self, root: &Path) -> Result<PrivateRelay> {
        LAST_CONNECT.store(0, Ordering::Relaxed);
        let engine = Arc::new(Engine::start_private(root, self.pairing).await?);
        Ok(PrivateRelay {
            engine,
            policy: self.policy,
        })
    }
}

impl Policy {
    async fn relay_until_certificate_expiry(
        &self,
        transfer: impl Future<Output = Result<()>>,
    ) -> io::Result<()> {
        let mut expiry = self.expires.subscribe();
        tokio::pin!(transfer);
        loop {
            let end = *expiry.borrow_and_update();
            let remaining = end
                .duration_since(SystemTime::now())
                .map_err(|_| io::ErrorKind::TimedOut)?;
            let checked = std::future::poll_fn(|cx| {
                if SystemTime::now() >= end {
                    return std::task::Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
                }
                transfer.as_mut().poll(cx).map_err(io::Error::other)
            });
            tokio::select! {
                biased;
                _ = expiry.changed() => continue,
                _ = sleep(remaining) => return Err(io::ErrorKind::TimedOut.into()),
                result = checked => return result,
            }
        }
    }

    fn permits(&self, header: &Header) -> bool {
        let remote = header.remote;
        !header.udp
            && matches!(remote.port(), 80 | 443)
            && match &header.domain {
                Some(name) => private_udp::valid_domain(name),
                None => {
                    let ip = remote.ip();
                    private_udp::public_ip(ip)
                        && ip != self.address
                        && Some(ip) != self.alternate_ip
                }
            }
    }
}

impl PrivateRelay {
    pub async fn expired(&self) {
        let mut expiry = self.policy.expires.subscribe();
        loop {
            let end = *expiry.borrow_and_update();
            let Ok(remaining) = end.duration_since(SystemTime::now()) else {
                return;
            };
            tokio::select! {
                _ = expiry.changed() => {},
                _ = sleep(remaining.min(Duration::from_secs(30))) => {},
            }
        }
    }
}

impl TcpRelay for PrivateRelay {
    async fn relay(
        self,
        header: Header,
        stream: impl AsyncRead + AsyncWrite + Unpin + Send,
    ) -> io::Result<()> {
        if !self.policy.permits(&header) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let transfer =
            self.engine
                .tcp_with_result(header.local, header.remote, header.domain, stream, |ok| {
                    LAST_CONNECT.store(if ok { 1 } else { -1 }, Ordering::Relaxed)
                });
        self.policy.relay_until_certificate_expiry(transfer).await
    }
}

#[cfg(test)]
mod tests;
