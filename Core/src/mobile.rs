//! In-process Android control. The VPN owner serializes startup and offline
//! edits. Live traffic uses State directly, independently of profile writes.
use crate::{
    config::Mode,
    state::{State, Versions},
    subscription::Edit,
};
use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};
use tokio::sync::Mutex;

mod flow;
mod private;
mod profile;
pub use private::{Pairing, PeerChecked};
pub use profile::subscription_address;
#[cfg(test)]
mod tests;

use profile::Document;

type Reply = Result<Value, String>;

pub struct Engine {
    pub(crate) state: Arc<State>,
    session: Session,
}

enum Session {
    Private,
    Subscriptions {
        document: Mutex<Document>,
        subscriptions: Value,
    },
}

impl Engine {
    pub async fn start(root: &Path) -> Result<Self> {
        let document = Document::load(root)?.ok_or_else(|| anyhow::anyhow!("尚未导入配置。"))?;
        let subscriptions = document.subscriptions()?;
        let state = Arc::new(
            State::with_selections(
                document.compile().map_err(anyhow::Error::msg)?,
                root.join("assets"),
                profile::cache(root)?,
                0,
                true,
                &document.pins,
            )
            .await?,
        );
        state.start_background();
        Ok(Self {
            state,
            session: Session::Subscriptions {
                document: Mutex::new(document),
                subscriptions,
            },
        })
    }

    async fn live(&self, root: &Path, operation: Operation) -> Reply {
        let state = &self.state;
        match operation {
            Operation::NetworkChanged => {
                state.set_egress(None).map_err(|_| "无法切换底层网络。")?;
                return Ok(json!({}));
            }
            Operation::Connections => return Ok(state.stats.connections()),
            Operation::Close { id } => {
                if !state.stats.close(id) {
                    return Err("该连接已结束。".into());
                }
                return Ok(json!({}));
            }
            _ => {}
        }
        let Session::Subscriptions {
            document,
            subscriptions,
        } = &self.session
        else {
            return self.private_command(operation);
        };
        match operation {
            Operation::Status(versions) => {
                let document = document.lock().await;
                let mut snapshot = json!(state.snapshot(versions));
                snapshot["configured"] = true.into();
                snapshot["ruleProviders"] =
                    json!(state.profile().remote_rules().collect::<Vec<_>>());
                snapshot["subscriptions"] = subscriptions.clone();
                snapshot["remembered"] = document.remembered();
                return Ok(snapshot);
            }
            Operation::Mode { mode } => state.set_mode(mode),
            Operation::Select {
                group,
                name,
                node_id,
                remember,
            } => {
                document
                    .lock()
                    .await
                    .select(root, state, group, name, node_id, remember)
                    .await?;
            }
            Operation::ClearPins => {
                let mut document = document.lock().await;
                document.clear_pins(root).await?;
                state.clear_bindings();
            }
            Operation::Refresh { provider } => state
                .refresh_provider(&provider)
                .await
                .map_err(|_| profile::REFRESH_FAILED)?,
            Operation::RefreshRules { provider } => state
                .refresh_rules(&provider, false)
                .await
                .map_err(|_| "规则集更新失败，请检查规则来源和网络。")?,
            Operation::Probe {
                group,
                name,
                node_id,
            } => {
                let delay = state
                    .probe_node(&group, &name, node_id)
                    .await
                    .map_err(|_| "无法测试该节点。")?;
                return Ok(json!({ "delay": delay }));
            }
            Operation::StartProbe { group } => {
                return state
                    .start_job(&group)
                    .ok_or_else(|| "未找到可测试的策略组。".into());
            }
            Operation::ProbeStatus { id, cancel } => {
                return state
                    .job(id, cancel)
                    .ok_or_else(|| "未找到测速任务。".into());
            }
            Operation::Download {
                group,
                name,
                node_id,
            } => {
                let mbps = state
                    .download(&group, &name, node_id)
                    .await
                    .map_err(|_| "下载测速失败，请检查节点状态。")?;
                return Ok(json!({ "mbps": mbps }));
            }
            Operation::PrivateSelect(_)
            | Operation::PrivateCompare(_)
            | Operation::PrivateReset
            | Operation::PrivateCancel => return Err("请先连接私人网关。".into()),
            _ => return Err("请先断开 VPN 再修改配置。".into()),
        }
        Ok(json!({}))
    }
}

#[derive(Deserialize)]
#[serde(
    tag = "op",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Operation {
    Status(Versions),
    NetworkChanged,
    PrivateSelect(crate::control::PrivateSelection),
    PrivateCompare(crate::control::PrivateComparison),
    PrivateCancel,
    PrivateReset,
    Preview,
    Import,
    Delete,
    Add {
        address: String,
        minutes: u64,
    },
    Edit {
        provider: String,
        #[serde(default)]
        address: String,
        minutes: u64,
    },
    Remove {
        provider: String,
    },
    Policy {
        policy: String,
    },
    Refresh {
        provider: String,
    },
    Mode {
        mode: Mode,
    },
    Select {
        group: String,
        name: Option<String>,
        node_id: Option<u64>,
        #[serde(default)]
        remember: bool,
    },
    ClearPins,
    Probe {
        group: String,
        name: String,
        node_id: Option<u64>,
    },
    StartProbe {
        group: String,
    },
    ProbeStatus {
        id: u64,
        #[serde(default)]
        cancel: bool,
    },
    Download {
        group: String,
        name: String,
        node_id: u64,
    },
    Connections,
    Close {
        id: u64,
    },
    RefreshRules {
        provider: String,
    },
}

async fn dispatch(root: &Path, engine: Option<&Engine>, request: &str, data: &[u8]) -> Reply {
    let operation = serde_json::from_str(request).map_err(|_| "无效的操作或参数。")?;
    if matches!(operation, Operation::Preview)
        && !engine.is_some_and(|e| matches!(e.session, Session::Private))
    {
        return profile::inspect(root, data, false).await;
    }
    if let Some(engine) = engine {
        return engine.live(root, operation).await;
    }
    match operation {
        Operation::Status(_) => return profile::status(root).await,
        Operation::Import => return profile::inspect(root, data, true).await,
        Operation::Delete => profile::delete(root)?,
        Operation::Add { address, minutes } => {
            profile::edit(root, Edit::Add(minutes), None, &address).await?;
        }
        Operation::Edit {
            provider,
            address,
            minutes,
        } => {
            profile::edit(root, Edit::Set(minutes), Some(&provider), &address).await?;
        }
        Operation::Remove { provider } => {
            profile::edit(root, Edit::Remove(provider), None, "").await?
        }
        Operation::Policy { policy } => {
            profile::edit(root, Edit::AutoPolicy(policy), None, "").await?
        }
        Operation::Refresh { provider } => profile::refresh(root, &provider).await?,
        Operation::ClearPins => {
            if let Some(mut document) = Document::load(root).map_err(|_| profile::READ_FAILED)? {
                document.clear_pins(root).await?;
            }
        }
        _ => return Err("请先连接 VPN。".into()),
    }
    Ok(json!({}))
}

pub async fn command(root: &Path, engine: Option<&Engine>, request: &str, data: &[u8]) -> String {
    dispatch(root, engine, request, data)
        .await
        .unwrap_or_else(|error| json!({ "error": error }))
        .to_string()
}
