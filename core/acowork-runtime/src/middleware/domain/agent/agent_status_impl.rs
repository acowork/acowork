//! [`AgentStatusService`].

use std::path::Path;

use crate::middleware::domain::agent::session_state::SharedLatestSession;
use crate::service::agent_status::{AgentStatusReport, AgentStatusService};

pub struct RuntimeAgentStatusService;

impl AgentStatusService for RuntimeAgentStatusService {
    fn snapshot(
        &self,
        agent_id: &str,
        matches: bool,
        work_dir: &Path,
        latest: &SharedLatestSession,
        embed_dim: u64,
    ) -> AgentStatusReport {
        let latest_session = latest.read().ok().and_then(|g| g.clone());
        AgentStatusReport {
            agent_id: agent_id.to_string(),
            matches,
            work_dir: work_dir.to_path_buf(),
            pid: std::process::id(),
            latest_session,
            embed_dim,
        }
    }
}
