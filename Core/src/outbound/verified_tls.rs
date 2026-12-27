use std::sync::{Arc, LazyLock};

use anyhow::{Result, ensure};
use rustls::{ClientConfig, RootCertStore, crypto::ring, pki_types::ServerName, version::TLS13};
use tokio::net::TcpStream;
use tokio_rustls::{TlsConnector, client::TlsStream};

use super::{Destination, Node};

pub(super) fn roots() -> Arc<RootCertStore> {
    static ROOTS: LazyLock<Arc<RootCertStore>> = LazyLock::new(|| {
        Arc::new(RootCertStore::from_iter(
            webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
        ))
    });
    ROOTS.clone()
}

pub(super) struct Client {
    server_name: ServerName<'static>,
    tls: TlsConnector,
}

impl Client {
    pub(super) fn new(node: &Node, roots: Arc<RootCertStore>) -> Result<Self> {
        ensure!(
            !node.skip_cert_verify && node.reality_opts.is_none(),
            "verified TLS required"
        );
        let address = Destination::new(&node.server, node.port)?;
        let server_name = ServerName::try_from(node.servername.clone().unwrap_or(address.host))?;
        let versions = if node.tls13 {
            &[&TLS13][..]
        } else {
            rustls::DEFAULT_VERSIONS
        };
        let mut config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_protocol_versions(versions)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        if let Some(alpn) = &node.alpn {
            ensure!(
                alpn.len() <= 16 && alpn.iter().all(|s| (1..=255).contains(&s.len())),
                "invalid TLS ALPN"
            );
            config.alpn_protocols = alpn.iter().map(|s| s.as_bytes().to_vec()).collect();
        }
        Ok(Self {
            server_name,
            tls: TlsConnector::from(Arc::new(config)),
        })
    }

    pub(super) async fn connect(&self, socket: TcpStream) -> Result<TlsStream<TcpStream>> {
        Ok(self.tls.connect(self.server_name.clone(), socket).await?)
    }
}
