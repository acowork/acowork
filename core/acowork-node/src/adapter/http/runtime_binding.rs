//! Per-instance runtime binding (design 40 extension).
//!
//! `GET/PUT /agents/{id}/runtime-binding` — Node owns the work_dir file and
//! can probe the local Runtime loopback for busy. Cold switch orchestration
//! (stop → write → start) lives on the Gateway.

use axum::extract::{Path as AxumPath, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use acowork_core::{
    default_binding_from_package, effective_runtime_binding, load_runtime_binding,
    save_runtime_binding, RuntimeBinding,
};
use acowork_core::workspace::workspace_dir;
use std::path::Path;

use super::state::NodeHttpState;

pub fn router(state: NodeHttpState) -> Router {
    let identity = state.identity.clone();
    let router = Router::new()
        .route(
            "/agents/{id}/runtime-binding",
            get(get_binding).put(put_binding),
        )
        .with_state(state);
    crate::middleware::common::auth::guard(router, identity)
}

#[derive(Serialize)]
struct BindingResponse {
    /// Effective binding used at next spawn.
    effective: RuntimeBinding,
    /// Instance file override, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    instance: Option<RuntimeBinding>,
    /// Package `package_kind` / engines/ default.
    package_default: RuntimeBinding,
    /// True when the process is up and reports an in-flight turn.
    /// Fail-closed: inconclusive probe while running → busy.
    busy: bool,
    running: bool,
}

#[derive(Deserialize)]
struct PutBody {
    #[serde(flatten)]
    binding: RuntimeBinding,
}

/// Outcome of probing Runtime `/health` for in-flight turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BusyProbe {
    Idle,
    Busy,
    /// Transport / parse / schema failure — treat as busy when the process is up.
    Unknown,
}

fn error(status: StatusCode, message: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        Json(serde_json::json!({ "error": message })),
    )
        .into_response()
}

async fn get_binding(
    State(state): State<NodeHttpState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some(info) = state.node.installed_get(&id) else {
        return error(StatusCode::NOT_FOUND, &format!("Agent not found: {id}"));
    };
    let install = Path::new(&info.install_path);
    let work = workspace_dir(&info.install_path);
    let package_default = default_binding_from_package(install);
    let instance = load_runtime_binding(&work);
    let effective = effective_runtime_binding(install, &work);
    let running = state.node.is_running(&id);
    // Fail-closed: while running, Unknown → busy so cold-switch UI / Gateway refuse.
    let busy = if running {
        !matches!(probe_busy(&state, &id).await, BusyProbe::Idle)
    } else {
        false
    };
    Json(BindingResponse {
        effective,
        instance,
        package_default,
        busy,
        running,
    })
    .into_response()
}

async fn put_binding(
    State(state): State<NodeHttpState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<PutBody>,
) -> Response {
    let Some(info) = state.node.installed_get(&id) else {
        return error(StatusCode::NOT_FOUND, &format!("Agent not found: {id}"));
    };
    let running = state.node.is_running(&id);
    if running {
        match probe_busy(&state, &id).await {
            BusyProbe::Idle => {}
            BusyProbe::Busy => {
                return error(
                    StatusCode::CONFLICT,
                    "Agent has a session turn in progress; finish or cancel it before switching runtime",
                );
            }
            BusyProbe::Unknown => {
                return error(
                    StatusCode::CONFLICT,
                    "Could not confirm the agent is idle; finish or cancel turns, then retry",
                );
            }
        }
    }

    let work = workspace_dir(&info.install_path);
    if let Err(e) = save_runtime_binding(&work, &body.binding) {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Failed to save runtime binding: {e}"),
        );
    }

    let install = Path::new(&info.install_path);
    let package_default = default_binding_from_package(install);
    let instance = load_runtime_binding(&work);
    let effective = effective_runtime_binding(install, &work);
    Json(BindingResponse {
        effective,
        instance,
        package_default,
        busy: false,
        running,
    })
    .into_response()
}

async fn probe_busy(state: &NodeHttpState, instance_id: &str) -> BusyProbe {
    let Some(slot) = state.node.slot(instance_id) else {
        return BusyProbe::Unknown;
    };
    let url = format!("http://127.0.0.1:{}/health", slot.http_port);
    let Ok(resp) = reqwest::Client::new()
        .get(&url)
        .timeout(std::time::Duration::from_secs(2))
        .send()
        .await
    else {
        return BusyProbe::Unknown;
    };
    if !resp.status().is_success() {
        return BusyProbe::Unknown;
    }
    let Ok(body) = resp.json::<serde_json::Value>().await else {
        return BusyProbe::Unknown;
    };
    let busy_field = body.get("busy").and_then(|v| v.as_bool());
    let turns_field = body.get("turns_in_flight").and_then(|v| v.as_u64());
    match (busy_field, turns_field) {
        (None, None) => BusyProbe::Unknown,
        (Some(true), _) => BusyProbe::Busy,
        (_, Some(n)) if n > 0 => BusyProbe::Busy,
        _ => BusyProbe::Idle,
    }
}
