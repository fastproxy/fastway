use anyhow::Result;
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

use super::{BoxStream, Destination};
use crate::{outbound::h2_connect::ConnectRequest, private_transport::Transport};

#[path = "../../../../Shared/http_auth.rs"]
mod auth;

pub(super) async fn connect(
    kind: Transport,
    tls: TlsStream<TcpStream>,
    target: &Destination,
) -> Result<BoxStream> {
    let password = auth::password(tls.get_ref().1, kind)?;
    let protocol = ConnectRequest::paired(kind, &password)?;
    let request = protocol.encode(target)?;
    protocol.open_h2(tls, &request).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context, ensure};
    use base64::{Engine, engine::general_purpose::STANDARD};
    use bytes::Bytes;
    use http::{Response, header};
    use rustls::{
        ClientConfig, RootCertStore, ServerConfig, crypto::ring, pki_types::PrivatePkcs8KeyDer,
        server::WebPkiClientVerifier,
    };
    use std::{net::Ipv4Addr, sync::Arc, time::Duration};
    use tokio::{io::AsyncReadExt, net::TcpListener, time::timeout};
    use tokio_rustls::{TlsAcceptor, TlsConnector};
    use tokio_util::task::AbortOnDropHandle;

    async fn pair(
        kind: Transport,
    ) -> Result<(
        TlsStream<TcpStream>,
        tokio_rustls::server::TlsStream<TcpStream>,
    )> {
        let gateway = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])?;
        let device = rcgen::generate_simple_self_signed(vec!["device.test".into()])?;
        let provider = Arc::new(ring::default_provider());
        let mut gateways = RootCertStore::empty();
        gateways.add(gateway.cert.der().clone())?;
        let mut devices = RootCertStore::empty();
        devices.add(device.cert.der().clone())?;
        let mut client = ClientConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_root_certificates(gateways)
            .with_client_auth_cert(
                vec![device.cert.der().clone()],
                PrivatePkcs8KeyDer::from(device.signing_key.serialize_der()).into(),
            )?;
        let mut server = ServerConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(
                WebPkiClientVerifier::builder_with_provider(Arc::new(devices), provider).build()?,
            )
            .with_single_cert(
                vec![gateway.cert.der().clone()],
                PrivatePkcs8KeyDer::from(gateway.signing_key.serialize_der()).into(),
            )?;
        client.alpn_protocols = vec![kind.alpn().to_vec()];
        server.alpn_protocols = client.alpn_protocols.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let socket = TcpStream::connect(listener.local_addr()?).await?;
        let peer = listener.accept().await?.0;
        let name = rustls::pki_types::ServerName::IpAddress(Ipv4Addr::LOCALHOST.into());
        Ok(tokio::try_join!(
            TlsConnector::from(Arc::new(client)).connect(name, socket),
            TlsAcceptor::from(Arc::new(server)).accept(peer)
        )?)
    }

    async fn exchange(kind: Transport, status: u16, padding: bool) -> Result<()> {
        let (tls, server) = pair(kind).await?;
        let password = auth::password(server.get_ref().1, kind)?;
        let expected = STANDARD.encode(format!("{}:{}", kind.id(), password.as_str()));
        let client = AbortOnDropHandle::new(tokio::spawn(async move {
            let target = Destination::new("target.test", 443)?;
            let stream = connect(kind, tls, &target).await;
            if status != 200 || (kind == Transport::Naive) != padding {
                ensure!(stream.is_err(), "private CONNECT was not rejected");
            } else {
                let mut stream = stream?;
                let mut data = [0; 4];
                stream.read_exact(&mut data).await?;
                assert_eq!(&data, b"pong");
            }
            Ok::<_, anyhow::Error>(())
        }));
        let mut conn = h2::server::handshake(server).await?;
        let (request, mut reply) = conn.accept().await.context("missing private CONNECT")??;
        assert_eq!(request.method(), http::Method::CONNECT);
        assert_eq!(request.uri().authority().unwrap(), "target.test:443");
        let headers = request.headers();
        ensure!(
            headers[header::PROXY_AUTHORIZATION] == format!("Basic {expected}"),
            "invalid binding"
        );
        assert_eq!(headers.contains_key("padding"), kind == Transport::Naive);
        if kind == Transport::TrustTunnel {
            assert!(headers[header::USER_AGENT].to_str()?.ends_with(" Fastway"));
        }
        let mut response = Response::builder().status(status);
        if padding {
            response = response.header("padding", "fixture");
        }
        let mut send = reply.send_response(response.body(())?, status != 200)?;
        if status == 200 {
            let data = if padding {
                &b"\0\x04\x02pong00"[..]
            } else {
                b"pong"
            };
            send.send_data(Bytes::from_static(data), true)?;
        }
        let _driver = AbortOnDropHandle::new(tokio::spawn(async move { conn.accept().await }));
        client.await?
    }

    #[tokio::test]
    async fn requires_session_credentials_and_the_selected_connect_response() -> Result<()> {
        for (kind, status, padding) in [
            (Transport::TrustTunnel, 200, false),
            (Transport::TrustTunnel, 200, true),
            (Transport::Naive, 200, true),
            (Transport::Naive, 200, false),
            (Transport::Naive, 403, true),
            (Transport::TrustTunnel, 407, false),
        ] {
            timeout(Duration::from_secs(5), exchange(kind, status, padding)).await??;
        }
        let (client, _server) = pair(Transport::TrustTunnel).await?;
        let target = Destination::new("target.test", 443)?;
        assert!(connect(Transport::Naive, client, &target).await.is_err());
        Ok(())
    }
}
