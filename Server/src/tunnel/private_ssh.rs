use std::{sync::Arc, time::Duration};

use anyhow::Result;
use russh::{
    Channel,
    keys::{HashAlg, PrivateKey, ssh_key::private::Ed25519Keypair},
    server::{self, Auth},
};
use subtle::ConstantTimeEq;
use tokio::{
    io::AsyncWriteExt,
    net::TcpStream,
    sync::oneshot,
    time::{Instant, timeout, timeout_at},
};
use tokio_rustls::server::TlsStream;
use zeroize::Zeroizing;

use super::{DIAL, IDLE, Target, Upstream};

#[path = "../../../Shared/ssh_auth.rs"]
mod auth;

type Forward = (Channel<server::Msg>, Upstream);

struct Peer {
    password: Zeroizing<String>,
    channel: Option<oneshot::Sender<Forward>>,
}

impl server::Handler for Peer {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        Ok(
            if user == "fastway" && bool::from(password.as_bytes().ct_eq(self.password.as_bytes()))
            {
                Auth::Accept
            } else {
                Auth::reject()
            },
        )
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<server::Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        let Some(sender) = self.channel.take() else {
            return Ok(());
        };
        let Ok(port) = u16::try_from(port) else {
            return Ok(());
        };
        if host.len() > 253 {
            return Ok(());
        }
        let authority = super::host_port(host, port);
        let Some(target) = Target::parse(&authority) else {
            return Ok(());
        };
        let Ok(Ok(upstream)) = timeout(DIAL, target.connect()).await else {
            return Ok(());
        };
        reply.accept().await;
        let _ = sender.send((channel, upstream));
        Ok(())
    }
}

pub(crate) async fn serve(mut tls: TlsStream<TcpStream>) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(8);
    let password = auth::password(tls.get_ref().1)?;
    let key: PrivateKey = Ed25519Keypair::from_seed(&rand::random()).into();
    let pin = key.public_key().fingerprint(HashAlg::Sha256);
    let mut config = server::Config::default();
    config.max_channels = 1;
    config.max_auth_attempts = 2;
    config.window_size = 256 * 1024;
    config.inactivity_timeout = Some(IDLE);
    config.keys.push(key);
    let (tx, rx) = oneshot::channel();
    let handler = Peer {
        password,
        channel: Some(tx),
    };
    let (_handle, transport) = timeout_at(deadline, async {
        tls.write_all(pin.as_bytes()).await?;
        tls.flush().await?;
        server::start_stream(Arc::new(config), tls, handler).await
    })
    .await??;
    let forward = async move {
        if let Ok((channel, upstream)) = timeout_at(deadline, rx).await? {
            upstream.pipe(channel.into_stream()).await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    tokio::pin!(transport);
    tokio::select! {
        result = &mut transport => Ok(result?),
        result = forward => {
            result?;
            // The channel queues its final data, EOF or rejection on the SSH driver.
            // Keep polling until the peer closes, bounded even if it never responds.
            let _ = timeout(super::HEADER, transport).await;
            Ok(())
        }
    }
}
