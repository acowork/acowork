//! Update status API.
//!
//! `GET /api/updates` — one answer for the whole deployment behind this
//! Gateway: what version the release channel publishes (the target), what this
//! Gateway host runs, and what every registered Node Agent runs.
//!
//! ## Why the Gateway answers this and nobody else does
//!
//! The version-check capability belongs to the component that owns the
//! binaries, and the Desktop only displays the result:
//!
//! - A Gateway *is* a machine's core runtime — it supervises embed / pm / doc /
//!   user / memory and, in local mode, spawns the Node. It knows its own build
//!   version exactly.
//! - A Node Agent on a machine with no Gateway has no one to ask: it must check
//!   itself (see `acowork_core::update` for the shared ordering). Its verdict
//!   reaches this endpoint through the retained `NodeInfo` snapshot it already
//!   publishes — `node_version` has been on the wire since ADR-055, so nothing
//!   new crosses MQTT for this feature.
//! - The Desktop shell is *not* in this payload, and should not be: it is not
//!   built from this workspace, so this Gateway cannot know what it runs. The
//!   shell asks the Tauri updater instead (`commands/update.rs`), which is also
//!   the only component able to install a new shell — one authority per unit.
//!   This endpoint's machine verdict applies to the service rows that ship
//!   inside the same bundle.
//!
//! ## Why the supervised services are not rows here
//!
//! Embed / pm / doc / user / memory are built from this workspace, so they
//! carry the Gateway's own version — and they are respawned from disk by the
//! supervisor, so a mismatched copy cannot survive a restart. Emitting five
//! copies of one number would recreate exactly the placeholder the Desktop's
//! panel had (`servicesApi.ts` labelled every service row with the *Gateway's*
//! version), while inviting per-service upgrade buttons that ADR-055's
//! single-build model cannot honour.

use axum::{
    extract::{Extension, State},
    http::StatusCode,
    response::IntoResponse,
    routing::get,
    Json, Router,
};
use serde::Serialize;
use serde_json::json;

use crate::http::auth_middleware::AuthContext;

use crate::http::routes::AppState;

/// This Gateway host — the machine-level update unit.
#[derive(Debug, Serialize)]
pub struct MachineUpdate {
    /// Build version of the core runtime on this host (`CARGO_PKG_VERSION`).
    pub version: String,
    /// Whether `target` is strictly newer than `version`.
    pub update_available: bool,
}

/// One Node Agent. `os` / `arch` are what the client needs to pick the right
/// download for a node that is not this machine.
#[derive(Debug, Serialize)]
pub struct NodeUpdate {
    pub node_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    pub online: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    /// `node_version` from the node's retained `NodeInfo`; absent until it has
    /// published one (a node seen only through its status topic).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// `false` for a node that never published a version — unknown is not
    /// outdated, and offering an upgrade to a node that is already current is
    /// how a fleet upgrades in a loop.
    pub update_available: bool,
}

/// `GET /api/updates` response.
#[derive(Debug, Serialize)]
pub struct UpdatesResponse {
    /// Version the release channel currently publishes. Empty = unknown.
    pub target: String,
    pub channel: String,
    /// Whether `target` carries a pre-release tag (`0.2.0-rc1`).
    pub target_prerelease: bool,
    pub gateway: MachineUpdate,
    pub nodes: Vec<NodeUpdate>,
    /// RFC 3339 UTC timestamp of this snapshot.
    pub checked_at: String,
}

/// The single comparison rule shared by every row (and by the unit test).
///
/// `target` is the *candidate*: `is_newer(candidate, current)`. An empty or
/// unparseable target/current answers `false` — see `acowork_core::update`.
fn outdated(current: &str, target: &str) -> bool {
    acowork_core::update::is_newer(target, current)
}

/// The release channel's target version: `[update].target_version` when the
/// operator pinned one, otherwise what the release channel publishes
/// (`startup::self_update::channel_target`). Empty = unknown.
async fn target_version(state: &AppState) -> String {
    let configured = {
        let gw = state.gateway_state.read().await;
        gw.config
            .as_ref()
            .map(|c| c.update.target_version.trim().to_string())
            .unwrap_or_default()
    };
    if !configured.is_empty() {
        return configured;
    }
    // The lock above is released before this await: the channel lookup does
    // network I/O and must not be held under the gateway state.
    crate::startup::self_update::channel_target().await
}

/// `GET /api/updates` — who is behind the release channel.
pub async fn get_updates(State(state): State<AppState>) -> Json<UpdatesResponse> {
    // The gateway lock is released before anything awaits: the channel lookup
    // below does network I/O, and the node registry carries its own lock.
    let channel = {
        let gw = state.gateway_state.read().await;
        gw.config
            .as_ref()
            .map(|c| c.update.channel.clone())
            .unwrap_or_else(|| "stable".to_string())
    };
    let target = target_version(&state).await;

    let version = env!("CARGO_PKG_VERSION").to_string();
    let gateway = MachineUpdate {
        update_available: outdated(&version, &target),
        version,
    };

    let nodes = match state.node_topology.as_ref() {
        Some(topology) => topology
            .list_nodes()
            .await
            .into_iter()
            .map(|n| {
                let info = n.info;
                let version = info
                    .as_ref()
                    .map(|i| i.node_version.clone())
                    .filter(|v| !v.is_empty());
                NodeUpdate {
                    update_available: version
                        .as_deref()
                        .is_some_and(|v| outdated(v, &target)),
                    node_id: n.node_id,
                    node_name: n.node_name,
                    hostname: info.as_ref().map(|i| i.hostname.clone()),
                    online: n.online,
                    os: info.as_ref().map(|i| i.os.clone()),
                    arch: info.as_ref().map(|i| i.arch.clone()),
                    version,
                }
            })
            .collect(),
        None => Vec::new(),
    };

    Json(UpdatesResponse {
        target_prerelease: acowork_core::update::is_prerelease(&target),
        target,
        channel,
        gateway,
        nodes,
        checked_at: chrono::Utc::now().to_rfc3339(),
    })
}

/// `POST /api/updates/apply` — upgrade this Gateway host to the release
/// channel's target version (RELEASING.md §4).
///
/// The admin-only write gate covers this route (`admin_gate`), because
/// replacing the binaries on a deployment's gateway host is not something a
/// plain account may ask for. The bundle's signature is still the thing that
/// decides whether anything is unpacked.
///
/// It only ACCEPTS the work: download, verify and unpack run as a job the
/// caller follows with `GET /api/updates/apply-job`. Doing all of that inside
/// the request is what left the Desktop able to say nothing but "Updating…"
/// for the whole 80 MB — and unable to tell a slow download from a dead one.
///
/// Nothing restarts here: the caller (the Desktop settings panel, or the
/// operator) restarts the process once the job says `done`. On a host with no
/// supervisor an exit would be an outage, not an upgrade.
pub async fn apply_update(State(state): State<AppState>) -> axum::response::Response {
    let target = target_version(&state).await;
    let current = env!("CARGO_PKG_VERSION").to_string();
    if !outdated(&current, &target) {
        // Already current (or the target is unknown): nothing to install, and
        // saying so is not an error the panel should render red.
        return (
            StatusCode::OK,
            Json(json!({ "status": "current", "version": current })),
        )
            .into_response();
    }

    // One apply at a time: `spawn_apply` hands back the job already in flight
    // instead of starting a second 80 MB download.
    let job = crate::startup::self_update::spawn_apply(&target, None);
    (
        StatusCode::ACCEPTED,
        Json(json!({ "status": "applying", "job": job })),
    )
        .into_response()
}

/// `GET /api/updates/apply-job` — the host apply this Gateway is running, or
/// the last one it ran. `{ "job": null }` before any attempt.
///
/// Polled (about once a second) while a row is applying; the record is
/// process-global in `startup::self_update`, so a panel that closes and
/// reopens picks the same job back up instead of losing it.
pub async fn get_apply_job() -> Json<serde_json::Value> {
    Json(json!({ "job": crate::startup::self_update::current_job() }))
}

/// `POST /api/updates/nodes/{node_id}/apply` — upgrade one Node Agent to the
/// release channel's target version.
///
/// Dispatched over the MQTT control plane (`self_update`), like every other
/// node-scoped mutation: the Gateway never touches a node's files. The node
/// verifies the bundle's signature itself and keeps running until it is
/// restarted — the response says so rather than pretending the upgrade is live.
/// The Desktop restarts this machine's node right after a successful apply
/// (`updatesStore`); a node on another host is restarted by whoever runs it.
///
/// Authorized by that node's manage list (ADR-087 D4) — the same rule as
/// renaming it or installing an agent onto it. Whoever can see the node and
/// open its settings is exactly whoever may upgrade it.
pub async fn apply_node_update(
    State(state): State<AppState>,
    axum::extract::Path(node_id): axum::extract::Path<String>,
    auth: Option<Extension<AuthContext>>,
) -> axum::response::Response {
    if let Err(deny) = crate::http::permission::check_node_manage(
        &state,
        auth.as_ref().map(|e| &e.0),
        &node_id,
    ) {
        return deny.into_response();
    }
    let target = target_version(&state).await;
    if target.is_empty() {
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "status": "unknown_target",
                "error": "no target version: the release channel could not be read and [update].target_version is empty",
            })),
        )
            .into_response();
    }
    let Some(control) = state.node_control.clone() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "status": "failed", "error": "node control plane unavailable (MQTT disabled)" })),
        )
            .into_response();
    };

    // Empty base URL: the node uses the published release host. A mirror is
    // still reachable through `ACOWORK_UPDATE_BASE_URL` on the node itself.
    match control.self_update_node(&node_id, &target, "").await {
        Ok(event) if event.status == "ok" => (
            StatusCode::OK,
            Json(json!({
                "status": "applied",
                "node_id": node_id,
                "version": target,
                "message": event.message,
                "restart_required": true,
            })),
        )
            .into_response(),
        Ok(event) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "status": "failed",
                "node_id": node_id,
                "error": event.message,
            })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "status": "failed", "node_id": node_id, "error": e.to_string() })),
        )
            .into_response(),
    }
}

/// Route definitions for the update-status API.
pub fn update_routes() -> Router<AppState> {
    Router::new()
        .route("/api/updates", get(get_updates))
        .route("/api/updates/apply", axum::routing::post(apply_update))
        .route("/api/updates/apply-job", get(get_apply_job))
        .route(
            "/api/updates/nodes/{node_id}/apply",
            axum::routing::post(apply_node_update),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_behind_the_target_is_flagged() {
        assert!(outdated("0.1.1", "0.2.0"));
        assert!(outdated("0.9.0", "0.10.0")); // the string-order bug
        assert!(!outdated("0.2.0", "0.2.0"));
        assert!(!outdated("0.2.0", "0.1.1"));
    }

    #[test]
    fn an_unknown_target_flags_nothing() {
        // No `[update].target_version` yet (the default): every row says
        // "current" instead of guessing. A node that never published a
        // version is likewise never "outdated".
        assert!(!outdated("0.1.1", ""));
        assert!(acowork_core::update::parse("").is_none());
        assert!(!outdated("unknown", "0.2.0"));
    }
}