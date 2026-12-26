//! Platform shell for external-runtime: Host wheels + vendor glue seam.
//!
//! - **Platform (reuse Host):** workspace HTTP, session meta store, MQTT
//!   session event shapes.
//! - **Vendor glue:** `POST …/messages` → ACP turn → project into those
//!   MQTT shapes.

mod git;
mod publish;
mod session_shell;
mod uploads;
mod workspace;

pub use publish::SessionEventBus;
pub use session_shell::{SessionShell, SessionShellConfig};
pub use workspace::workspace_router;

use axum::Router;
use std::sync::Arc;

use crate::session::SessionSupervisor;

/// Build the platform HTTP surface (workspaces + git + sessions + uploads) mounted at `/`.
pub fn platform_router(
    shell: Arc<SessionShell>,
    supervisor: Arc<SessionSupervisor>,
    bus: Option<Arc<SessionEventBus>>,
    profile_id: String,
    work_dir: std::path::PathBuf,
) -> Router {
    let ws = workspace_router(shell.workspace_query.clone(), shell.workspace_mutation.clone());
    let git = git::git_router(shell.git_query.clone());
    let up = uploads::uploads_router(&work_dir, shell.workspace_mutation.clone());
    let sessions = session_shell::session_router(shell, supervisor, bus, profile_id, work_dir);
    Router::new().merge(ws).merge(git).merge(up).merge(sessions)
}
