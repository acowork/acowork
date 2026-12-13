//! `GET /agents/{id}/status` snapshot.

use std::path::PathBuf;

use crate::middleware::domain::agent::session_state::SharedLatestSession;

#[derive(Debug)]
pub struct AgentStatusReport {
    pub agent_id: String,
    pub matches: bool,
    pub work_dir: PathBuf,
    pub pid: u32,
    pub latest_session: Option<(String, Option<String>)>,
    pub embed_dim: u64,
}

pub trait AgentStatusService: Send + Sync {
    fn snapshot(
        &self,
        agent_id: &str,
        matches: bool,
        work_dir: &std::path::Path,
        latest: &SharedLatestSession,
        embed_dim: u64,
    ) -> AgentStatusReport;
}

/// Alias so callers can name the slot without importing the session module.
pub type LatestSessionSlot = SharedLatestSession;
