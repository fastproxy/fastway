use std::{
    fmt,
    net::{IpAddr, SocketAddr},
    sync::Arc,
};

use anyhow::{Result, ensure};
use quinn::rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error, SignatureScheme,
    client::{
        WebPkiServerVerifier,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    pki_types::{CertificateDer, ServerName, UnixTime},
};

use super::Identity;
use crate::mobile::{Pairing, PeerChecked};

#[derive(Clone)]
pub(crate) struct PairedTls {
    endpoint: SocketAddr,
    alternate_ip: Option<IpAddr>,
    pub(super) tcp: Arc<rustls::ClientConfig>,
    pub(super) quic: Arc<ClientConfig>,
    pub(super) checked: PeerChecked,
}

impl PartialEq for PairedTls {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.tcp, &other.tcp)
    }
}

impl PairedTls {
    pub(crate) fn new(pairing: Pairing) -> Result<Self> {
        let identity = Identity {
            ca: pairing.ca.into(),
            cert: pairing.client.into(),
            key: pairing.key.into(),
            peer_checked: None,
        };
        let quic_identity = Identity {
            ca: identity.ca.clone(),
            cert: identity.cert.clone(),
            key: identity.key.clone_key(),
            peer_checked: Some(pairing.peer_checked.clone()),
        };
        Ok(Self {
            endpoint: pairing.address,
            alternate_ip: pairing.alternate_ip,
            tcp: Arc::new(identity.tcp_config()?),
            quic: Arc::new(quic_identity.quic_config()?),
            checked: pairing.peer_checked,
        })
    }

    pub(super) fn endpoint(
        &self,
        ip: IpAddr,
        port: u16,
        alternate: Option<IpAddr>,
    ) -> Result<&Self> {
        ensure!(
            SocketAddr::new(ip, port) == self.endpoint && alternate == self.alternate_ip,
            "private endpoint changed"
        );
        Ok(self)
    }
}

pub(super) struct Observer {
    pub(super) verifier: Arc<WebPkiServerVerifier>,
    pub(super) checked: PeerChecked,
}

impl fmt::Debug for Observer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Observer")
    }
}

impl ServerCertVerifier for Observer {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.verifier
            .verify_server_cert(leaf, intermediates, name, ocsp, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.verifier
            .verify_tls12_signature(message, cert, signature)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        // rustls has verified the chain and IP. Require proof of possession
        // before letting a peer shorten the Android session's deadline.
        let valid = self
            .verifier
            .verify_tls13_signature(message, cert, signature)?;
        if !(self.checked)(cert) {
            return Err(Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ));
        }
        Ok(valid)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.verifier.supported_verify_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quinn::rustls::{
        self, ClientConnection, ServerConfig, ServerConnection, crypto::ring,
        pki_types::PrivatePkcs8KeyDer,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn quic_tls_observes_only_verified_gateway_and_can_reject_expiry() -> Result<()> {
        let gateway = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])?;
        let client = rcgen::generate_simple_self_signed(vec!["device.test".into()])?;
        let server = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(
                vec![gateway.cert.der().clone()],
                PrivatePkcs8KeyDer::from(gateway.signing_key.serialize_der()).into(),
            )?;
        let server = Arc::new(server);
        for (ip, allow, observed) in [
            ("127.0.0.2", true, 0),
            ("127.0.0.1", false, 1),
            ("127.0.0.1", true, 1),
        ] {
            let calls = Arc::new(AtomicUsize::new(0));
            let count = calls.clone();
            let expected = gateway.cert.der().clone();
            let tls = PairedTls::new(Pairing {
                address: format!("{ip}:443").parse()?,
                alternate_ip: None,
                multi: None,
                quic: None,
                hy2: None,
                client: client.cert.der().to_vec(),
                ca: gateway.cert.der().to_vec(),
                key: client.signing_key.serialize_der(),
                peer_checked: Arc::new(move |leaf| {
                    assert_eq!(leaf, expected.as_ref());
                    count.fetch_add(1, Ordering::Relaxed);
                    allow
                }),
            })?;
            let primary = ip.parse()?;
            assert!(tls.endpoint(primary, 443, None).is_ok());
            assert!(tls.endpoint(primary, 443, Some("::1".parse()?)).is_err());
            let mut peer = ServerConnection::new(server.clone())?;
            let mut device = ClientConnection::new(tls.quic, ServerName::try_from(ip)?)?;
            let mut hello = Vec::new();
            device.write_tls(&mut hello)?;
            peer.read_tls(&mut hello.as_slice())?;
            peer.process_new_packets()?;
            let mut response = Vec::new();
            peer.write_tls(&mut response)?;
            device.read_tls(&mut response.as_slice())?;
            let result = device.process_new_packets();
            assert_eq!(result.is_ok(), allow && observed == 1);
            assert_eq!(calls.load(Ordering::Relaxed), observed);
        }
        Ok(())
    }
}
