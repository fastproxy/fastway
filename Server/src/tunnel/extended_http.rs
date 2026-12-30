use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use http::{HeaderMap, StatusCode, header};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::server::TlsStream;
use zeroize::Zeroizing;

use super::{HEADER, multiplex};
use crate::private_transport::Transport;

#[path = "../../../Shared/http_auth.rs"]
mod auth;

pub(crate) async fn serve(kind: Transport, tls: TlsStream<TcpStream>) -> Result<()> {
    let password = auth::password(tls.get_ref().1, kind)?;
    serve_one(tls, kind, &password).await
}

fn authorized(headers: &HeaderMap, kind: Transport, password: &str) -> bool {
    let mut auth = headers.get_all(header::PROXY_AUTHORIZATION).iter();
    let Some(value) = auth.next() else {
        return false;
    };
    let plain = Zeroizing::new(format!("{}:{password}", kind.id()));
    let mut expected = Zeroizing::new(String::with_capacity(6 + plain.len().div_ceil(3) * 4));
    expected.push_str("Basic ");
    STANDARD.encode_string(plain.as_bytes(), &mut expected);
    if auth.next().is_some()
        || !bool::from(expected.as_bytes().ct_eq(value.as_bytes()))
        || headers.contains_key("padding-type-request")
    {
        return false;
    }

    let mut padding = headers.get_all("padding").iter();
    match kind {
        Transport::Naive => {
            padding.next().is_some_and(|v| !v.is_empty()) && padding.next().is_none()
        }
        Transport::TrustTunnel => {
            let mut agents = headers.get_all(header::USER_AGENT).iter();
            padding.next().is_none()
                && agents
                    .next()
                    .is_some_and(|v| matches!(v.as_bytes(), b"macOS Fastway" | b"Linux Fastway"))
                && agents.next().is_none()
        }
        _ => false,
    }
}

async fn serve_one(
    socket: impl AsyncRead + AsyncWrite + Unpin,
    kind: Transport,
    password: &str,
) -> Result<()> {
    let handshake = multiplex::builder(1, 1024 * 1024).handshake(socket);
    let mut connection = timeout(HEADER, handshake).await??;
    let (request, mut reply) = timeout(HEADER, connection.accept())
        .await?
        .context("missing HTTP/2 CONNECT")??;
    let handle = Box::pin(async {
        if !authorized(request.headers(), kind, password) {
            return multiplex::reject(&mut reply, StatusCode::PROXY_AUTHENTICATION_REQUIRED);
        }
        if kind == Transport::Naive {
            multiplex::connect::<true>(request, reply).await
        } else {
            multiplex::connect::<false>(request, reply).await
        }
    });
    let next = connection.accept();
    tokio::pin!(next);
    let extra = tokio::select! {
        result = handle => {
            result?;
            timeout(HEADER, next).await?
        }
        request = &mut next => request,
    };
    ensure!(extra.transpose()?.is_none(), "unexpected second CONNECT");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::{Request, Version, request::Builder};
    use tokio::io::duplex;

    fn request(kind: Transport, password: &str) -> Builder {
        let value = STANDARD.encode(format!("{}:{password}", kind.id()));
        Request::connect("127.0.0.1:443")
            .version(Version::HTTP_2)
            .header(header::PROXY_AUTHORIZATION, format!("Basic {value}"))
    }

    async fn response(kind: Transport, builder: Builder) -> Result<StatusCode> {
        let (client, server) = duplex(8192);
        let server = tokio::spawn(serve_one(server, kind, "fixture"));
        let (sender, driver) = h2::client::handshake(client).await?;
        let driver = tokio::spawn(driver);
        let mut sender = sender.ready().await?;
        let (status, body) = sender.send_request(builder.body(())?, false)?;
        let status = status.await.context("missing HTTP status")?.status();
        drop(body);
        drop(sender);
        driver.await?.context("client close")?;
        server.await?.context("server close")?;
        Ok(status)
    }

    #[tokio::test]
    async fn paired_protocols_authenticate_before_enforcing_the_target_policy() -> Result<()> {
        for (kind, name, value) in [
            (Transport::Naive, "padding", "fixture"),
            (Transport::TrustTunnel, "user-agent", "macOS Fastway"),
        ] {
            let valid = || request(kind, "fixture").header(name, value);
            let denied = timeout(HEADER, response(kind, valid())).await??;
            assert_eq!(denied, StatusCode::FORBIDDEN);
            for malformed in [
                request(kind, "stale").header(name, value),
                request(kind, "fixture"),
                valid().header(name, value),
                valid().header(header::PROXY_AUTHORIZATION, "Basic fake"),
                valid().header("padding", "extra"),
                valid().header("padding-type-request", "1, 0"),
            ] {
                let status = timeout(HEADER, response(kind, malformed)).await??;
                assert_eq!(status, StatusCode::PROXY_AUTHENTICATION_REQUIRED);
            }
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn paired_streams_require_a_preface_and_connect_within_the_deadline() -> Result<()> {
        let (_silent, socket) = duplex(8192);
        let error = serve_one(socket, Transport::Naive, "fixture")
            .await
            .unwrap_err();
        assert!(error.is::<tokio::time::error::Elapsed>());
        let (client, socket) = duplex(8192);
        let server = tokio::spawn(serve_one(socket, Transport::Naive, "fixture"));
        let (_sender, driver) = h2::client::handshake(client).await?;
        let driver = tokio::spawn(driver);
        assert!(
            server
                .await?
                .unwrap_err()
                .is::<tokio::time::error::Elapsed>()
        );
        let _ = driver.await?;
        Ok(())
    }
}
