use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use xray_transport::TransportDialer;

use super::{
    BoxStream, Destination, Endpoints, Failure, Node, hysteria2, load_identity, multi_quic,
    validate_target, wireguard,
};
use crate::config::PrivacyMode;

pub(crate) struct Client(pub(super) Path);

pub(super) enum Path {
    Hysteria2(Box<hysteria2::Client>),
    WireGuard(Box<wireguard::Client>),
    Http3(Box<multi_quic::Client>),
}

impl Client {
    pub(in crate::outbound) fn load(node: &Node) -> Result<Self> {
        if node.private_hysteria2() {
            let client = hysteria2::Client::load(node)?;
            return Ok(Self(Path::Hysteria2(Box::new(client))));
        }
        let mode = node.privacy().context("expected a privacy mode")?;
        let endpoint = Node {
            name: node.name.clone(),
            kind: "fastway-mtls".into(),
            network: node.network.clone(),
            server: node.server.clone(),
            x_fastway_alternate_ip: node.x_fastway_alternate_ip,
            port: node.port,
            udp: node.udp,
            ..Node::default()
        };
        ensure!(
            node == &endpoint && node.port != 0,
            "invalid private endpoint"
        );
        let path = match mode {
            PrivacyMode::WireGuard => {
                Path::WireGuard(Box::new(wireguard::Client::protected(node)?))
            }
            PrivacyMode::Http3 => {
                let endpoints = Endpoints::new(node, node.port)?;
                Path::Http3(Box::new(multi_quic::Client::masque(
                    endpoints,
                    load_identity(endpoints.primary.ip(), node.port)?,
                )?))
            }
        };
        Ok(Self(path))
    }

    pub(crate) async fn connect(
        &self,
        target: &Destination,
        dialer: &Arc<TransportDialer>,
        waited: &mut bool,
    ) -> Result<BoxStream, Failure> {
        let (stream, _) = match &self.0 {
            Path::Hysteria2(client) => return client.connect(target, dialer, waited).await,
            Path::WireGuard(client) => client.open(target, dialer).await?,
            Path::Http3(client) => {
                validate_target(target)?;
                client.connect(target, dialer, waited).await?
            }
        };
        Ok(stream)
    }
}
