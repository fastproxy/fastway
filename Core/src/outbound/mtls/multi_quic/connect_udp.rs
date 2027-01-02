use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use bytes::Bytes;
use http::{Method, Request};
use quinn::{Connection, SendDatagramError};
use tokio::{
    sync::{Mutex as AsyncMutex, OwnedSemaphorePermit},
    time::{Instant, timeout_at},
};
use tokio_util::{sync::CancellationToken, task::AbortOnDropHandle};
use xray_transport::TransportDialer;

use super::{CONNECT, Client, Destination, Parent, Protocol, masque};
use crate::{
    outbound::datagram::{Datagram, DatagramTooLarge},
    private_udp,
};

pub(super) struct Session {
    sender: Mutex<h3::client::SendRequest<h3_quinn::OpenStreams, Bytes>>,
    routes: masque::Routes,
    driver: AbortOnDropHandle<()>,
    retired: CancellationToken,
}

impl Session {
    pub(super) async fn new(connection: Connection) -> Result<Self> {
        ensure!(
            connection.max_datagram_size().is_some(),
            "missing QUIC datagrams"
        );
        let (mut h3, sender) = h3::client::builder()
            .enable_datagram(true)
            .send_grease(false)
            .max_field_section_size(8192)
            .build(h3_quinn::Connection::new(connection.clone()))
            .await?;
        let routes = masque::Routes::default();
        let dispatch = routes.clone();
        let driver = AbortOnDropHandle::new(tokio::spawn(async move {
            tokio::select! {
                _ = h3.wait_idle() => connection.close(0x100u32.into(), b""),
                _ = dispatch.receive(&connection) => {},
            }
        }));
        let settings = sender
            .peer_settings()
            .await
            .context("missing HTTP/3 settings")?;
        ensure!(
            settings.enable_extended_connect() && settings.enable_datagram(),
            "CONNECT-UDP unavailable"
        );
        Ok(Self {
            sender: Mutex::new(sender),
            routes,
            driver,
            retired: CancellationToken::new(),
        })
    }

    pub(super) fn active(&self) -> bool {
        !self.retired.is_cancelled() && !self.driver.is_finished()
    }
}

impl Client {
    pub(in super::super) async fn connect_udp(
        &self,
        target: &Destination,
        dialer: &Arc<TransportDialer>,
    ) -> Result<Box<dyn Datagram>> {
        let allowed = match target.ip {
            Some(ip) => {
                private_udp::public_ip(ip)
                    && ip != self.endpoints.primary.ip()
                    && Some(ip) != self.endpoints.alternate
            }
            None => private_udp::valid_domain(&target.host),
        };
        ensure!(
            allowed && matches!(target.port, 80 | 443 | 1024..),
            "invalid CONNECT-UDP destination"
        );
        let pool = self.native_udp.as_deref().context("CONNECT-UDP disabled")?;
        let permit = pool.slots.clone().try_acquire_owned()?;
        let started = Instant::now();
        let (parent, _) = self.session(pool, dialer, &mut false, started).await?;
        let request = Request::builder()
            .method(Method::CONNECT)
            .extension(h3::ext::Protocol::CONNECT_UDP)
            .uri(format!(
                "https://{}{}{}/{}/",
                parent.connection.remote_address(),
                masque::PREFIX,
                target.host.replace(':', "%3A"),
                target.port
            ))
            .header(masque::CAPSULE, "?1")
            .body(())?;
        let Protocol::ConnectUdp(session) = &parent.protocol else {
            bail!("missing datagram session")
        };
        let mut sender = session.sender.lock().unwrap().clone();
        let (id, route, mut stream) = timeout_at(started + CONNECT, async {
            // An outer routing deadline can cancel this future before CONNECT.
            // Retire the parent for future opens only. Existing flows keep it.
            let pending = session.retired.drop_guard_ref();
            let mut stream = sender.send_request(request).await?;
            let id = stream.id().index();
            let route = session.routes.register(id)?;
            let response = stream.recv_response().await?;
            pending.disarm();
            ensure!(
                response.status().is_success() && masque::accepts_capsules(response.headers()),
                "CONNECT-UDP denied"
            );
            Ok::<_, anyhow::Error>((id, route, stream))
        })
        .await??;
        let closed = CancellationToken::new();
        let guard = closed.clone().drop_guard();
        let control = AbortOnDropHandle::new(tokio::spawn(async move {
            let _guard = guard;
            let _ = stream.recv_data().await;
        }));
        Ok(Box::new(Association {
            parent,
            id,
            route: AsyncMutex::new(route),
            closed,
            _control: control,
            _permit: permit,
        }))
    }
}

struct Association {
    parent: Arc<Parent>,
    id: u64,
    route: AsyncMutex<masque::Route>,
    closed: CancellationToken,
    _control: AbortOnDropHandle<()>,
    _permit: OwnedSemaphorePermit,
}

#[async_trait]
impl Datagram for Association {
    async fn send(&self, payload: &[u8]) -> Result<()> {
        let connection = &self.parent.connection;
        ensure!(!self.closed.is_cancelled(), "CONNECT-UDP stream closed");
        if payload.len() > private_udp::MAX_PACKET {
            return Err(DatagramTooLarge.into());
        }
        match connection.send_datagram(masque::packet(self.id, payload)) {
            Ok(()) => Ok(()),
            Err(SendDatagramError::TooLarge) => Err(DatagramTooLarge.into()),
            Err(error) => Err(error.into()),
        }
    }

    async fn recv(&self) -> Result<Bytes> {
        let mut route = self.route.lock().await;
        tokio::select! {
            biased;
            _ = self.closed.cancelled() => bail!("CONNECT-UDP stream closed"),
            _ = self.parent.connection.closed() => bail!("CONNECT-UDP session closed"),
            data = route.recv_udp() => data.context("CONNECT-UDP receiver closed"),
        }
    }
}
