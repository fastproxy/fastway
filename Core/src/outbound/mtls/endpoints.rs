use std::{
    net::{IpAddr, SocketAddr, UdpSocket},
    time::Duration,
};

use super::{Kind, Node};
use tokio::time::sleep;
use xray_transport::{TransportDialer, hysteria::HysteriaError, protect_std_udp_socket};

pub(super) fn udp_socket(
    remote: SocketAddr,
    dialer: &TransportDialer,
) -> anyhow::Result<UdpSocket> {
    let socket = UdpSocket::bind(if remote.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    })?;
    protect_std_udp_socket(&socket, dialer.socket_protector())?;
    Ok(socket)
}

pub(super) fn quic_unreachable(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(unreachable)
        || matches!(
            error.downcast_ref::<quinn::ConnectionError>(),
            Some(quinn::ConnectionError::TimedOut | quinn::ConnectionError::Reset)
        )
        || matches!(
            error.downcast_ref::<HysteriaError>(),
            Some(HysteriaError::Timeout)
        )
}

pub(super) fn unreachable(error: &std::io::Error) -> bool {
    Kind::transport(error.kind()) == Kind::Unreachable
        || matches!(
            error.kind(),
            std::io::ErrorKind::AddrNotAvailable | std::io::ErrorKind::Unsupported
        )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Endpoints {
    pub(super) primary: SocketAddr,
    pub(super) alternate: Option<IpAddr>,
}

impl Endpoints {
    pub(super) fn new(node: &Node, port: u16) -> anyhow::Result<Self> {
        Ok(Self {
            primary: SocketAddr::new(node.server.parse()?, port),
            alternate: node.x_fastway_alternate_ip,
        })
    }

    // Race authentication only. The caller owns the deadline and sends the
    // destination after this returns and the other attempt has been dropped.
    pub(super) async fn authenticate<T, E, F>(
        self,
        start: impl Fn(SocketAddr) -> F,
        unreachable: impl Fn(&E) -> bool,
    ) -> Result<T, E>
    where
        F: Future<Output = Result<T, E>>,
    {
        let Some(ip) = self.alternate else {
            return start(self.primary).await;
        };
        let alternate = SocketAddr::new(ip, self.primary.port());
        let mut primary = Box::pin(start(self.primary));
        tokio::select! {
            biased;
            result = &mut primary => {
                return match result {
                    Err(error) if unreachable(&error) => Box::pin(start(alternate)).await,
                    result => result,
                };
            }
            _ = sleep(Duration::from_millis(250)) => {}
        }
        let mut second = Box::pin(start(alternate));
        tokio::select! {
            biased;
            result = &mut primary => match result {
                Err(error) if unreachable(&error) => second.await,
                result => result,
            },
            result = &mut second => match result {
                Err(error) if unreachable(&error) => primary.await,
                result => result,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbound::mtls::Failure;
    use std::cell::Cell;
    use tokio::time::Instant;

    #[tokio::test(start_paused = true)]
    async fn fallback_is_staggered_bounded_and_stops_on_rejection() {
        let endpoints = Endpoints {
            primary: "[::1]:443".parse().unwrap(),
            alternate: Some("127.0.0.1".parse().unwrap()),
        };
        for (error, expected, delay) in [
            (Some(Failure::Tls(Kind::Rejected)), 1, 0),
            (Some(Failure::Tcp(Kind::Unreachable)), 2, 0),
            (None, 2, 250),
        ] {
            let attempts = Cell::new(0);
            let started = Instant::now();
            let result = endpoints
                .authenticate(
                    |addr| {
                        attempts.set(attempts.get() + 1);
                        async move {
                            if addr == endpoints.primary {
                                match error {
                                    Some(error) => return Err(error),
                                    None => std::future::pending().await,
                                }
                            }
                            Ok(addr)
                        }
                    },
                    |error| error.unreachable(),
                )
                .await;
            assert_eq!(attempts.get(), expected);
            assert_eq!(started.elapsed(), Duration::from_millis(delay));
            if expected == 1 {
                assert_eq!(result, Err(Failure::Tls(Kind::Rejected)));
            } else {
                assert_eq!(result.unwrap(), "127.0.0.1:443".parse().unwrap());
            }
        }
    }
}
