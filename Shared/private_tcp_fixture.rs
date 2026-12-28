use std::{net::Ipv4Addr, sync::Arc};

use anyhow::Result;

use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::{
    ClientConfig, RootCertStore, ServerConfig,
    crypto::ring,
    pki_types::{PrivatePkcs8KeyDer, ServerName},
    server::WebPkiClientVerifier,
};
use sha2::{Digest, Sha224};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector, client};

use super::auth;
use crate::private_transport::Transport;

type Peer = client::TlsStream<TcpStream>;

pub(super) const KINDS: [Transport; 6] = [
    Transport::AnyTls,
    Transport::Vless,
    Transport::Trojan,
    Transport::Socks5,
    Transport::Socks4,
    Transport::Socks4a,
];

pub(super) async fn sockets() -> Result<(TcpStream, TcpStream)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (writer, (reader, _)) = tokio::try_join!(
        TcpStream::connect(listener.local_addr()?),
        listener.accept()
    )?;
    Ok((writer, reader))
}

pub(super) async fn peers(
    kind: Transport,
) -> Result<(Peer, tokio_rustls::server::TlsStream<TcpStream>)> {
    let mut ca = CertificateParams::default();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let issuer = CertifiedIssuer::self_signed(ca, KeyPair::generate()?)?;
    let device_key = KeyPair::generate()?;
    let device = CertificateParams::default().signed_by(&device_key, &issuer)?;
    let server = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])?;
    let mut roots = RootCertStore::empty();
    roots.add(server.cert.der().clone())?;
    let mut devices = RootCertStore::empty();
    devices.add(issuer.der().clone())?;
    let provider = Arc::new(ring::default_provider());
    let verifier =
        WebPkiClientVerifier::builder_with_provider(Arc::new(devices), provider.clone()).build()?;
    let mut settings = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            vec![server.cert.der().clone()],
            PrivatePkcs8KeyDer::from(server.signing_key.serialize_der()).into(),
        )?;
    let mut client = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(roots)
        .with_client_auth_cert(
            vec![device.der().clone()],
            PrivatePkcs8KeyDer::from(device_key.serialize_der()).into(),
        )?;
    settings.alpn_protocols = vec![kind.alpn().to_vec()];
    client.alpn_protocols = settings.alpn_protocols.clone();
    let (a, b) = sockets().await?;
    let (sender, receiver) = tokio::try_join!(
        TlsConnector::from(Arc::new(client))
            .connect(ServerName::IpAddress(Ipv4Addr::LOCALHOST.into()), a),
        TlsAcceptor::from(Arc::new(settings)).accept(b)
    )?;
    assert_eq!(sender.get_ref().1.alpn_protocol(), Some(kind.alpn()));
    Ok((sender, receiver))
}

pub(super) fn login(kind: Transport, peer: &Peer) -> Result<Vec<u8>> {
    let session = peer.get_ref().1;
    Ok(match kind {
        Transport::AnyTls => {
            let mut request = auth::anytls(session)?.to_vec();
            request.extend_from_slice(b"\0\0\x04\0\0\0\0\0\x03v=2\x01\0\0\0\x01\0\0");
            request.extend_from_slice(b"\x02\0\0\0\x01\0\x07\x01\x7f\0\0\x01\0\x50");
            request
        }
        Transport::Vless => {
            let mut request = vec![0];
            request.extend_from_slice(&auth::vless(session)?);
            request.extend_from_slice(&[0, 1, 0, 80, 1, 127, 0, 0, 1]);
            request
        }
        Transport::Trojan => {
            let hash = Sha224::digest(auth::trojan(session)?.as_bytes());
            let mut request = format!("{hash:x}\r\n").into_bytes();
            request.extend_from_slice(b"\x01\x01\x7f\0\0\x01\0\x50\r\n");
            request
        }
        Transport::Socks5 => vec![5, 1, 0, 5, 1, 0, 1, 127, 0, 0, 1, 0, 80],
        Transport::Socks4 | Transport::Socks4a => vec![4, 1, 0, 80, 127, 0, 0, 1, 0],
        _ => unreachable!(),
    })
}

pub(super) fn reply(kind: Transport, connected: bool) -> &'static [u8] {
    match (kind, connected) {
        (Transport::AnyTls, true) => b"\x0a\0\0\0\0\0\x03v=2\x07\0\0\0\x01\0\0",
        (Transport::AnyTls, false) => b"\x0a\0\0\0\0\0\x03v=2\x07\0\0\0\x01\0\x06denied",
        (Transport::Socks4 | Transport::Socks4a, true) => &[0, 90, 0, 0, 0, 0, 0, 0],
        (Transport::Socks4 | Transport::Socks4a, false) => &[0, 91, 0, 0, 0, 0, 0, 0],
        (Transport::Socks5, true) => &[5, 0, 5, 0, 0, 1, 0, 0, 0, 0, 0, 0],
        (Transport::Socks5, false) => &[5, 0, 5, 2, 0, 1, 0, 0, 0, 0, 0, 0],
        (Transport::Vless, true) => &[0, 0],
        (Transport::Trojan, true) => &[0],
        (Transport::Vless | Transport::Trojan, false) => &[],
        _ => unreachable!(),
    }
}
