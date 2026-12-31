use std::{fmt::Write, io, net::Ipv4Addr, sync::Arc, time::Duration};

use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::{StreamExt, stream::FuturesUnordered};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
    time::{Instant, MissedTickBehavior, interval_at, timeout},
};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use super::Failure;
use crate::{
    egress::Egress,
    outbound::{self, BoxStream, Destination},
};

const MAX_CLIENTS: usize = 4;
pub(super) const MAX_ATTEMPTS: usize = 24;
pub(super) const ACCEPT_WINDOW: Duration = Duration::from_secs(30);
const USER: &[u8] = b"fastway";

pub(super) struct Relay {
    listener: TcpListener,
    secret: Zeroizing<String>,
    host: String,
    destination: Destination,
    physical: Arc<Egress>,
}

impl Relay {
    pub(super) async fn bind(
        gateway: &str,
        physical: Arc<Egress>,
        config: &mut String,
    ) -> Result<Self, Failure> {
        let url = url::Url::parse(gateway).map_err(|_| Failure::Invalid)?;
        let host = url.host_str().ok_or(Failure::Invalid)?;
        let destination =
            Destination::new(host, url.port().unwrap_or(443)).map_err(|_| Failure::Invalid)?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let secret = Zeroizing::new(URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>()));
        // The local SOCKS connection's MSS does not describe the path to the gateway.
        writeln!(
            config,
            "no-dtls\nbase-mtu=1406\nproxy=socks5://fastway:{}@{}",
            secret.as_str(),
            listener.local_addr()?
        )
        .map_err(|_| Failure::Failed)?;
        Ok(Self {
            listener,
            secret,
            host: host.to_owned(),
            destination,
            physical,
        })
    }

    pub(super) async fn serve(self: Arc<Self>, stopping: CancellationToken) -> io::Result<()> {
        let mut clients = FuturesUnordered::new();
        let mut accepted = 0;
        let mut window = interval_at(Instant::now() + ACCEPT_WINDOW, ACCEPT_WINDOW);
        window.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _ = stopping.cancelled() => break,
                _ = window.tick() => accepted = 0,
                _ = clients.next(), if !clients.is_empty() => {}
                result = self.listener.accept(), if clients.len() < MAX_CLIENTS && accepted < MAX_ATTEMPTS => {
                    accepted += 1;
                    clients.push(self.forward(result?.0, &stopping));
                }
            }
        }
        while clients.next().await.is_some() {}
        Ok(())
    }

    async fn forward(&self, mut socket: TcpStream, stopping: &CancellationToken) -> Result<()> {
        socket.set_nodelay(true)?;
        let mut upstream = tokio::select! {
            biased;
            _ = stopping.cancelled() => return Ok(()),
            stream = timeout(Duration::from_secs(12), self.connect(&mut socket)) => stream??,
        };
        copy_bidirectional(&mut socket, &mut upstream).await?;
        Ok(())
    }

    async fn connect(&self, socket: &mut TcpStream) -> Result<BoxStream> {
        let mut buffer = [0u8; 255];
        ensure!(socket.read_u8().await? == 5);
        let count = socket.read_u8().await? as usize;
        socket.read_exact(&mut buffer[..count]).await?;
        if !buffer[..count].contains(&2) {
            socket.write_all(&[5, 0xff]).await?;
            anyhow::bail!("SOCKS password required");
        }
        socket.write_all(&[5, 2]).await?;
        ensure!(socket.read_u8().await? == 1);
        let username = socket.read_u8().await? as usize;
        socket.read_exact(&mut buffer[..username]).await?;
        let length = socket.read_u8().await? as usize;
        let mut password = Zeroizing::new([0u8; 255]);
        socket.read_exact(&mut password[..length]).await?;
        if &buffer[..username] != USER
            || !bool::from(self.secret.as_bytes().ct_eq(&password[..length]))
        {
            socket.write_all(&[1, 1]).await?;
            anyhow::bail!("SOCKS authentication failed");
        }
        socket.write_all(&[1, 0]).await?;

        // OpenConnect 9.21 uses the domain form even for numeric addresses.
        let mut request = [0; 4];
        socket.read_exact(&mut request).await?;
        if request != [5, 1, 0, 3] {
            socket.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            anyhow::bail!("unsupported SOCKS command");
        }
        let length = socket.read_u8().await? as usize;
        socket.read_exact(&mut buffer[..length]).await?;
        let port = socket.read_u16().await?;
        if !self.host.as_bytes().eq_ignore_ascii_case(&buffer[..length])
            || port != self.destination.port
        {
            socket.write_all(&[5, 2, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            anyhow::bail!("unexpected VPN gateway");
        }
        let upstream = outbound::direct(
            &self.destination,
            &self.physical.dialer,
            self.physical.resolver.as_ref(),
        )
        .await?;
        socket.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        Ok(upstream)
    }
}
