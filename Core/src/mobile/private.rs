use super::{Engine, Operation, Reply, Session};
use crate::{config::CompiledProfile, outbound::PairedTls, state::State};
use anyhow::Result;
use serde_json::json;
use std::{
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::Arc,
};

pub type PeerChecked = Arc<dyn Fn(&[u8]) -> bool + Send + Sync>;

/// Supplied only by the local pairing flow after validating the device
/// certificate and CA. Certificates and the PKCS#8 key are DER encoded.
pub struct Pairing {
    pub address: SocketAddr,
    pub alternate_ip: Option<IpAddr>,
    pub multi: Option<u16>,
    pub quic: Option<u16>,
    pub hy2: Option<u16>,
    pub client: Vec<u8>,
    pub ca: Vec<u8>,
    pub key: Vec<u8>,
    /// Record the verified gateway leaf's expiry. Returning false rejects it.
    pub peer_checked: PeerChecked,
}

impl Engine {
    pub async fn start_private(root: &Path, pairing: Pairing) -> Result<Self> {
        let profile = json!({
            "proxies": [{
                "name": "Gateway", "type": "fastway-mtls", "network": "h2",
                "server": pairing.address.ip(), "port": pairing.address.port(), "udp": false,
                "x-fastway-alternate-ip": pairing.alternate_ip
            }],
            "proxy-groups": [{"name": "Private", "type": "select", "proxies": ["Gateway"]}],
            "rules": ["MATCH,Private"],
            "x-fastway-preconnect": false,
            "x-fastway-multi-port": pairing.multi,
            "x-fastway-quic-port": pairing.quic,
            "x-fastway-hy2-port": pairing.hy2
        });
        let mut profile = CompiledProfile::parse(&serde_json::to_vec(&profile)?)?;
        profile.profile.proxies[0].paired_tls = Some(PairedTls::new(pairing)?);
        let state = State::new(profile, root.join("assets"), root.join("private"), 0, true).await?;
        Ok(Self {
            state: Arc::new(state),
            session: Session::Private,
        })
    }

    pub(super) fn private_command(&self, operation: Operation) -> Reply {
        let state = &self.state;
        match operation {
            Operation::Status(versions) => {
                let mut snapshot = json!(state.snapshot(versions));
                snapshot["configured"] = false.into();
                snapshot["private"] = json!(state.private_status());
                snapshot["groups"] = json!([]);
                snapshot["rules"] = json!([]);
                return Ok(snapshot);
            }
            Operation::PrivateSelect(selection) => state
                .select_private(&selection.mode, selection.protocol.as_deref())
                .map_err(|_| "此网关不支持该传输方式。")?,
            Operation::PrivateCompare(input) => {
                let transports = input.transports(false).ok_or("请选择有效的测试协议。")?;
                state
                    .compare_private(transports)
                    .map_err(|_| "已有协议测试正在进行。")?
            }
            Operation::PrivateCancel => state.cancel_private(),
            Operation::PrivateReset => state.reset_private_history(),
            _ => return Err("私人网关连接期间无法执行该操作。".into()),
        }
        .ok_or("私人网关不可用。")?;
        Ok(json!({}))
    }
}
