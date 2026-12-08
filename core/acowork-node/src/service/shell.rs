//! The node's shell session control surface (ADR-130 §5).
//!
//! Listing and ending sessions is a control operation and goes through
//! this trait. Opening one is not: a session is a WebSocket plus a PTY,
//! so the upgrade, the frame pump and the slot guard stay at the ws edge
//! (`crate::shell`), which is also where ADR-130 pins the PTY and frame
//! modules.
//!
//! A node started with `--no-shell` answers `Disabled` for every call —
//! the same answer for all of them, so a caller cannot probe which
//! sessions exist on a node that offers none.

use async_trait::async_trait;

use serde::Serialize;

/// The session lifecycle phase as the wire spells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionPhase {
    Spawning,
    Ready,
    Draining,
    Closed,
}

/// The session list entry — also the audit record (who opened what, when,
/// and how much traffic it carried; never *what* was typed).
#[derive(Debug, Clone, Serialize)]
pub struct SessionView {
    pub session_id: String,
    pub subject: Option<String>,
    pub started_at_ms: i64,
    pub last_activity_ms: i64,
    pub cols: u16,
    pub rows: u16,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub state: SessionPhase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellError {
    /// The node does not offer a shell (`--no-shell`).
    Disabled,
    /// No session with that id (including an unparseable id).
    NotFound,
}

#[async_trait]
pub trait ShellService: Send + Sync {
    /// Every live session, newest first.
    async fn list(&self) -> Result<Vec<SessionView>, ShellError>;

    /// End somebody else's session; returns the canonical session id so
    /// the reply echoes the id the table actually holds.
    async fn kill(&self, session_id: &str) -> Result<String, ShellError>;
}