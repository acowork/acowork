//! The node's shell control implementation (ADR-130 §5).
//!
//! Wraps the per-node session table. The table itself — slot ceiling,
//! state machine, guards — stays in `crate::shell`, whose PTY and frame
//! modules ADR-130 pins to that directory.

use async_trait::async_trait;
use uuid::Uuid;

use crate::service::shell::{SessionPhase, SessionView, ShellError, ShellService};
use crate::shell::{SharedShellRegistry, ShellSessionState};

pub struct NodeShellService {
    registry: SharedShellRegistry,
    enabled: bool,
}

impl NodeShellService {
    pub fn new(registry: SharedShellRegistry, enabled: bool) -> Self {
        Self { registry, enabled }
    }
}

fn phase(state: ShellSessionState) -> SessionPhase {
    match state {
        ShellSessionState::Spawning => SessionPhase::Spawning,
        ShellSessionState::Ready => SessionPhase::Ready,
        ShellSessionState::Draining => SessionPhase::Draining,
        ShellSessionState::Closed => SessionPhase::Closed,
    }
}

#[async_trait]
impl ShellService for NodeShellService {
    async fn list(&self) -> Result<Vec<SessionView>, ShellError> {
        if !self.enabled {
            return Err(ShellError::Disabled);
        }
        Ok(self
            .registry
            .sessions()
            .into_iter()
            .map(|v| SessionView {
                session_id: v.session_id,
                subject: v.subject,
                started_at_ms: v.started_at_ms,
                last_activity_ms: v.last_activity_ms,
                cols: v.cols,
                rows: v.rows,
                bytes_in: v.bytes_in,
                bytes_out: v.bytes_out,
                state: phase(v.state),
            })
            .collect())
    }

    async fn kill(&self, session_id: &str) -> Result<String, ShellError> {
        if !self.enabled {
            return Err(ShellError::Disabled);
        }
        // An unparseable id is indistinguishable from an absent one: the
        // caller learns nothing about which ids exist.
        let Ok(id) = Uuid::parse_str(session_id) else {
            return Err(ShellError::NotFound);
        };
        if self.registry.kill(id) {
            tracing::info!(target: "shell", session_id = %id, "shell: session killed from the session list");
            Ok(id.to_string())
        } else {
            Err(ShellError::NotFound)
        }
    }
}
