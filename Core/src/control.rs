use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, Request, State as Extract, rejection::JsonRejection},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, patch, put},
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

use crate::{
    config::{CompiledProfile, Mode, rule_parts},
    private_transport::Transport,
    state::{State, Versions},
};

pub fn router(state: Arc<State>, secret: Option<String>) -> Router {
    let private_socket = secret.is_none();
    let mut router = Router::new()
        .route("/status", get(status))
        .route("/updates", get(updates))
        .route("/version", get(version))
        .route("/mode", patch(mode))
        .route(
            "/private/transports",
            get(private_status).put(select_private),
        )
        .route(
            "/private/transports/compare",
            axum::routing::post(compare_private).delete(cancel_private),
        )
        .route(
            "/private/transports/history",
            axum::routing::delete(reset_private),
        )
        .route(
            "/groups/{group}/selection",
            put(select).patch(bind_selection).delete(automatic),
        )
        .route("/groups/{group}/probe", put(probe_group).post(start_job))
        .route("/probes/{id}", get(job).delete(cancel_job))
        .route("/groups/{group}/nodes/{node}/probe", put(probe))
        .route(
            "/groups/{group}/nodes/{node}/download",
            axum::routing::post(download),
        )
        .route("/subscriptions/{provider}", put(refresh))
        .layer(DefaultBodyLimit::max(4096))
        .route(
            "/selections/restore",
            put(restore_selections).layer(DefaultBodyLimit::max(64 * 1024)),
        );
    if private_socket {
        router = router.merge(compatibility());
    }
    if !private_socket {
        router = router.route("/egress", put(set_egress).delete(reset_egress));
    }
    let router = router.with_state(state);
    if let Some(secret) = secret {
        router.layer(middleware::from_fn_with_state(Arc::new(secret), authorize))
    } else {
        router
    }
}

async fn set_egress(
    Extract(state): Extract<Arc<State>>,
    Json(network): Json<crate::egress::PhysicalNetwork>,
) -> Response {
    outcome(state.set_egress(Some(network)), StatusCode::BAD_REQUEST)
}

async fn reset_egress(Extract(state): Extract<Arc<State>>) -> Response {
    outcome(state.set_egress(None), StatusCode::INTERNAL_SERVER_ERROR)
}

async fn authorize(
    Extract(secret): Extract<Arc<String>>,
    request: Request,
    next: Next,
) -> Response {
    let submitted = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    if submitted != Some(secret.as_str()) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    next.run(request).await
}

fn snapshot_json(value: impl Serialize) -> Response {
    match serde_json::to_vec(&value) {
        Ok(bytes) => ([(header::CONTENT_TYPE, "application/json")], bytes).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn status(Extract(state): Extract<Arc<State>>) -> Response {
    snapshot_json(state.snapshot(Versions::default()))
}

async fn private_status(Extract(state): Extract<Arc<State>>) -> Response {
    optional(state.private_status())
}

fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrivateSelection {
    pub(crate) mode: String,
    #[serde(default, deserialize_with = "present")]
    pub(crate) protocol: Option<String>,
}

async fn select_private(
    Extract(state): Extract<Arc<State>>,
    input: Result<Json<PrivateSelection>, JsonRejection>,
) -> Response {
    let Ok(Json(selection)) = input else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match state.select_private(&selection.mode, selection.protocol.as_deref()) {
        Ok(status) => optional(status),
        Err(_) => StatusCode::BAD_REQUEST.into_response(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrivateComparison {
    #[serde(default, deserialize_with = "present")]
    protocols: Option<Vec<String>>,
}

impl PrivateComparison {
    pub(crate) fn transports(self, wireguard: bool) -> Option<Vec<Transport>> {
        let enabled = |transport: &Transport| wireguard || *transport != Transport::WireGuard;
        let Some(ids) = self.protocols else {
            return Some(Transport::ALL.iter().copied().filter(enabled).collect());
        };
        if ids.is_empty() || ids.len() > Transport::ALL.len() {
            return None;
        }
        let mut transports = Vec::with_capacity(ids.len());
        for id in ids {
            let transport = Transport::parse(&id)?;
            if !enabled(&transport) || transports.contains(&transport) {
                return None;
            }
            transports.push(transport);
        }
        Some(transports)
    }
}

async fn compare_private(
    Extract(state): Extract<Arc<State>>,
    input: Result<Json<PrivateComparison>, JsonRejection>,
) -> Response {
    let Some(transports) = input
        .ok()
        .and_then(|Json(data)| data.transports(state.private_wireguard()))
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match state.compare_private(transports) {
        Ok(status) => optional(status),
        Err(_) => StatusCode::CONFLICT.into_response(),
    }
}

async fn reset_private(Extract(state): Extract<Arc<State>>) -> Response {
    optional(state.reset_private_history())
}

async fn cancel_private(Extract(state): Extract<Arc<State>>) -> Response {
    optional(state.cancel_private())
}

async fn updates(
    Extract(state): Extract<Arc<State>>,
    Query(versions): Query<Versions>,
) -> Response {
    snapshot_json(state.snapshot(versions))
}

async fn version() -> Json<Value> {
    Json(json!({"version": env!("CARGO_PKG_VERSION")}))
}

#[derive(Deserialize)]
struct ModeUpdate {
    mode: Mode,
}

async fn mode(Extract(state): Extract<Arc<State>>, Json(change): Json<ModeUpdate>) -> StatusCode {
    state.set_mode(change.mode);
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
struct Selection {
    name: String,
}

async fn select(
    Extract(state): Extract<Arc<State>>,
    Path(group): Path<String>,
    Json(selection): Json<Selection>,
) -> Response {
    outcome(
        state.select(&group, Some(selection.name)),
        StatusCode::BAD_REQUEST,
    )
}

async fn automatic(Extract(state): Extract<Arc<State>>, Path(group): Path<String>) -> Response {
    outcome(state.select(&group, None), StatusCode::BAD_REQUEST)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    identity: String,
    remember: bool,
}

async fn bind_selection(
    Extract(state): Extract<Arc<State>>,
    Path(group): Path<String>,
    Json(binding): Json<Binding>,
) -> Response {
    outcome(
        state.bind_selection(&group, binding.identity, binding.remember),
        StatusCode::BAD_REQUEST,
    )
}

async fn restore_selections(
    Extract(state): Extract<Arc<State>>,
    Json(choices): Json<std::collections::BTreeMap<String, crate::state::SavedSelection>>,
) -> Response {
    outcome(state.restore_selections(choices), StatusCode::BAD_REQUEST)
}

async fn probe_group(Extract(state): Extract<Arc<State>>, Path(group): Path<String>) -> Response {
    outcome(state.probe_group(&group).await, StatusCode::NOT_FOUND)
}

async fn start_job(Extract(state): Extract<Arc<State>>, Path(group): Path<String>) -> Response {
    optional(state.start_job(&group))
}

async fn job(Extract(state): Extract<Arc<State>>, Path(id): Path<u64>) -> Response {
    optional(state.job(id, false))
}

async fn cancel_job(Extract(state): Extract<Arc<State>>, Path(id): Path<u64>) -> Response {
    optional(state.job(id, true))
}

async fn probe(
    Extract(state): Extract<Arc<State>>,
    Path((group, node)): Path<(String, String)>,
) -> Response {
    match state.probe(&group, &node).await {
        Ok(delay) => Json(json!({"delay": delay})).into_response(),
        Err(_) => StatusCode::BAD_REQUEST.into_response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Download {
    node_id: u64,
}

async fn download(
    Extract(state): Extract<Arc<State>>,
    Path((group, node)): Path<(String, String)>,
    Json(request): Json<Download>,
) -> Response {
    match state.download(&group, &node, request.node_id).await {
        Ok(mbps) => Json(json!({"mbps": mbps})).into_response(),
        Err(_) => StatusCode::BAD_GATEWAY.into_response(),
    }
}

async fn refresh(Extract(state): Extract<Arc<State>>, Path(provider): Path<String>) -> Response {
    outcome(
        state.refresh_provider(&provider).await,
        StatusCode::BAD_GATEWAY,
    )
}

fn outcome(result: anyhow::Result<()>, error: StatusCode) -> Response {
    if result.is_ok() {
        StatusCode::NO_CONTENT.into_response()
    } else {
        error.into_response()
    }
}

fn compatibility() -> Router<Arc<State>> {
    Router::new()
        .route("/configs", get(config).patch(mode).put(reload))
        .route("/rules", get(rules))
        .route("/proxies/{group}", get(group).put(select).delete(automatic))
        .route("/providers/proxies/{provider}", get(provider).put(refresh))
        .route("/providers/rules/{provider}", put(refresh_rules))
        .route(
            "/providers/proxies/{provider}/healthcheck",
            get(provider_probe),
        )
        .route(
            "/providers/proxies/{provider}/{node}/healthcheck",
            get(provider_node_probe),
        )
        .route("/connections", get(connections))
        .route("/connections/{id}", axum::routing::delete(close_connection))
        .layer(DefaultBodyLimit::max(
            crate::config::MAX_PROFILE + 1024 * 1024,
        ))
}

async fn config(Extract(state): Extract<Arc<State>>) -> Json<Value> {
    Json(json!({"mode":state.current_mode(),"mixed-port":state.mixed_port}))
}

#[derive(Deserialize)]
struct Reload {
    payload: String,
}

async fn reload(Extract(runtime): Extract<Arc<State>>, Json(request): Json<Reload>) -> Response {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let Ok(permit) = SLOTS.try_acquire() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        runtime.reload(request.payload.as_bytes())
    })
    .await;
    match result {
        Ok(result) => outcome(result, StatusCode::BAD_REQUEST),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn refresh_rules(
    Extract(runtime): Extract<Arc<State>>,
    Path(name): Path<String>,
) -> Response {
    if !runtime.profile().remote_rules().any(|n| *n == name) {
        return StatusCode::NOT_FOUND.into_response();
    }
    outcome(
        runtime.refresh_rules(&name, false).await,
        StatusCode::BAD_GATEWAY,
    )
}

#[derive(Serialize)]
struct RuleList {
    #[serde(serialize_with = "describe_rules")]
    rules: Arc<CompiledProfile>,
}

fn describe_rules<S: serde::Serializer>(
    profile: &CompiledProfile,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct Description<'a> {
        index: usize,
        r#type: &'a str,
        payload: &'a str,
        proxy: &'a str,
    }
    serializer.collect_seq(
        profile
            .profile
            .rules
            .iter()
            .enumerate()
            .map(|(index, source)| {
                let proxy = profile.rules.target(index);
                let (kind, payload) = rule_parts(source, proxy);
                Description {
                    index,
                    r#type: kind,
                    payload,
                    proxy,
                }
            }),
    )
}

async fn rules(Extract(runtime): Extract<Arc<State>>) -> Response {
    snapshot_json(RuleList {
        rules: runtime.profile(),
    })
}

async fn group(Extract(runtime): Extract<Arc<State>>, Path(name): Path<String>) -> Response {
    optional(runtime.group_info(&name))
}

async fn provider(Extract(runtime): Extract<Arc<State>>, Path(name): Path<String>) -> Response {
    optional(runtime.provider_info(&name))
}

fn optional(value: Option<impl Serialize>) -> Response {
    value.map_or_else(
        || StatusCode::NOT_FOUND.into_response(),
        |value| Json(value).into_response(),
    )
}

async fn provider_probe(
    Extract(runtime): Extract<Arc<State>>,
    Path(name): Path<String>,
) -> Response {
    outcome(
        runtime.probe_provider(&name, None).await.map(|_| ()),
        StatusCode::NOT_FOUND,
    )
}

async fn provider_node_probe(
    Extract(runtime): Extract<Arc<State>>,
    Path((provider, node)): Path<(String, String)>,
) -> Response {
    if !runtime
        .profile()
        .profile
        .proxy_providers
        .contains_key(&provider)
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    match runtime.probe_provider(&provider, Some(&node)).await {
        Ok(delay) => Json(json!({"delay":delay.unwrap_or(0)})).into_response(),
        Err(_) => StatusCode::BAD_REQUEST.into_response(),
    }
}

async fn connections(Extract(runtime): Extract<Arc<State>>) -> Response {
    snapshot_json(runtime.stats.connection_snapshot())
}

async fn close_connection(
    Extract(runtime): Extract<Arc<State>>,
    Path(id): Path<u64>,
) -> StatusCode {
    if runtime.stats.close(id) {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::NOT_FOUND
    }
}

#[cfg(test)]
mod private_tests {
    use super::*;

    #[test]
    fn comparisons_only_include_configured_wireguard() {
        let all = PrivateComparison { protocols: None }
            .transports(false)
            .unwrap();
        assert_eq!(all.len(), 21);
        assert!(!all.contains(&Transport::WireGuard));
        let pair = || PrivateComparison {
            protocols: Some(vec!["h2".into(), "wireguard".into()]),
        };
        assert!(pair().transports(false).is_none());
        assert_eq!(
            pair().transports(true).unwrap(),
            [Transport::H2, Transport::WireGuard]
        );
    }

    #[test]
    fn explicit_invalid_filters_never_expand_to_an_all_transport_comparison() {
        let parse = |value: Value| {
            serde_json::from_value::<PrivateComparison>(value)
                .ok()
                .and_then(|query| query.transports(true))
        };
        assert_eq!(parse(json!({})).unwrap(), Transport::ALL);
        assert_eq!(
            parse(json!({"protocols":["http1","h2"]})).unwrap(),
            [Transport::H1, Transport::H2]
        );
        for invalid in [
            json!({"protocols":[]}),
            json!({"protocols":null}),
            json!({"protocols":["unknown"]}),
            json!({"protocols":["h2","h2"]}),
            json!({"protocol":"h2"}),
            json!({"host":"untrusted.test"}),
        ] {
            assert!(parse(invalid).is_none());
        }
    }
}
