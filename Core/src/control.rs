use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, Request, State as Extract},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, patch, put},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    config::Mode,
    state::{State, Versions},
};

pub fn router(state: Arc<State>, secret: Option<String>) -> Router {
    let private_socket = secret.is_none();
    let mut router = Router::new()
        .route("/status", get(status))
        .route("/updates", get(updates))
        .route("/version", get(version))
        .route("/mode", patch(mode))
        .route("/groups/{group}/selection", put(select).delete(automatic))
        .route("/groups/{group}/probe", put(probe_group).post(start_job))
        .route("/probes/{id}", get(job).delete(cancel_job))
        .route("/groups/{group}/nodes/{node}/probe", put(probe))
        .route("/subscriptions/{provider}", put(refresh))
        .layer(DefaultBodyLimit::max(4096));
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

async fn status(Extract(state): Extract<Arc<State>>) -> Json<crate::state::Snapshot> {
    Json(state.snapshot(Versions::default()))
}

async fn updates(
    Extract(state): Extract<Arc<State>>,
    Query(versions): Query<Versions>,
) -> Json<crate::state::Snapshot> {
    Json(state.snapshot(versions))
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
    outcome(
        runtime.reload(request.payload.as_bytes()),
        StatusCode::BAD_REQUEST,
    )
}

async fn rules(Extract(runtime): Extract<Arc<State>>) -> Json<Value> {
    let profile = runtime.profile();
    let rules: Vec<_> = profile
        .profile
        .rules
        .iter()
        .zip(&profile.rules)
        .enumerate()
        .map(|(index, (source, rule))| rule_description(index, source, &rule.target))
        .collect();
    Json(json!({"rules":rules}))
}

fn rule_description(index: usize, source: &str, target: &str) -> Value {
    let (kind, rest) = source.split_once(',').unwrap_or((source, ""));
    let tail = rest.strip_suffix(",no-resolve").unwrap_or(rest);
    let payload = tail
        .strip_suffix(target)
        .and_then(|value| value.strip_suffix(','))
        .unwrap_or_default();
    json!({"index": index, "type": kind, "payload": payload, "proxy": target})
}

async fn group(Extract(runtime): Extract<Arc<State>>, Path(name): Path<String>) -> Response {
    optional(runtime.group_info(&name))
}

async fn provider(Extract(runtime): Extract<Arc<State>>, Path(name): Path<String>) -> Response {
    optional(runtime.provider_info(&name))
}

fn optional(value: Option<Value>) -> Response {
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

async fn connections(Extract(runtime): Extract<Arc<State>>) -> Json<Value> {
    Json(runtime.stats.connections())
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
