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

use axum::{extract::State, routing::get, Json, Router};
use serde::Serialize;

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

/// `GET /api/updates` — who is behind the release channel.
pub async fn get_updates(State(state): State<AppState>) -> Json<UpdatesResponse> {
    // In-memory reads only: no network, and the gateway lock is released
    // before the (independently locked) node registry is touched.
    let (target, channel) = {
        let gw = state.gateway_state.read().await;
        let update = gw.config.as_ref().map(|c| c.update.clone());
        match update {
            Some(u) => (u.target_version.trim().to_string(), u.channel),
            None => (String::new(), "stable".to_string()),
        }
    };

    let version = env!("CARGO_PKG_VERSION").to_string();
    let gateway = MachineUpdate {
        update_available: outdated(&version, &target),
        version,
    };

    let nodes = match state.node_registry.as_ref() {
        Some(registry) => {
            let registry = registry.read().await;
            registry
                .list_nodes()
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
                .collect()
        }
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

/// Route definitions for the update-status API.
pub fn update_routes() -> Router<AppState> {
    Router::new().route("/api/updates", get(get_updates))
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