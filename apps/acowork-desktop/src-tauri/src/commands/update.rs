//! Self-update: availability check and the one-click install (RELEASING.md §4).
//!
//! Both halves live on this side of the IPC boundary for two reasons. The check
//! verifies the release manifest against the Ed25519 key baked into
//! `tauri.conf.json` — the only trust anchor for "the bytes came from us" — and
//! a JS implementation would have to redo that check. The install has to stop
//! the local Gateway process tree first: the installer replaces the very nine
//! sidecars that tree holds open, and on Windows a locked file turns an upgrade
//! into a half-new installation directory.
//!
//! No `updater:default` capability is granted on purpose: the plugin's JS
//! surface stays unreachable from every webview, including the in-app browser's
//! child webviews (ADR-118).

use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_updater::UpdaterExt;

use crate::state::AppState;

#[derive(Serialize)]
pub struct UpdateInfo {
    pub current_version: String,
    pub version: String,
    pub notes: Option<String>,
}

/// Newer version available? `Ok(None)` covers "up to date"; `Err` is a failed
/// check (offline, endpoint unreachable) and is deliberately not distinguished
/// from "up to date" in the UI — checking for updates must never block or
/// nag the user.
#[tauri::command]
pub async fn check_update(app: AppHandle) -> Result<Option<UpdateInfo>, String> {
    let update = app
        .updater()
        .map_err(|e| e.to_string())?
        .check()
        .await
        .map_err(|e| e.to_string())?;
    Ok(update.map(|u| UpdateInfo {
        current_version: u.current_version,
        version: u.version,
        notes: u.body,
    }))
}

/// Download, verify, and install the pending update, then relaunch.
///
/// The whole local stack goes down before the installer runs, and the app comes
/// back up through its normal startup path (`spawn_gateway`), which is what
/// makes the new sidecar binaries take effect.
#[tauri::command]
pub async fn install_update(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let updater = app.updater().map_err(|e| e.to_string())?;
    // Re-check instead of caching the `Update` handle between two commands: an
    // extra HTTP request is cheaper than state that can go stale behind the UI.
    let Some(update) = updater.check().await.map_err(|e| e.to_string())? else {
        return Ok(());
    };

    crate::commands::gateway::stop_local_gateway(state).await?;
    // Ceiling: `stop_local_gateway` only has work when this Desktop spawned the
    // Gateway. A Gateway started outside the app (dev-only: a terminal
    // `acowork-gateway`) keeps its files locked and the installer fails loudly
    // with a file-in-use error — visible, no partial install, retry after
    // stopping it manually.
    #[cfg(target_os = "windows")]
    crate::process_stop::reap_sidecars();

    update
        .download_and_install(|_chunk, _total| {}, || {})
        .await
        .map_err(|e| e.to_string())?;

    // Diverges: the installer may already have replaced this executable.
    app.restart()
}