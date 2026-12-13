//! Thin [`WorkingStatsService`] over the agent's private sqlite store.

use acowork_sqlite::{SqliteWorkingTimeStore, WorkingWindow};

use crate::middleware::domain::agent::level_config::SharedAgentCore;
use crate::service::working_stats::{
    WorkingStatsError, WorkingStatsReport, WorkingStatsService,
};

pub struct RuntimeWorkingStatsService {
    agent_core: SharedAgentCore,
}

impl RuntimeWorkingStatsService {
    pub fn new(agent_core: SharedAgentCore) -> Self {
        Self { agent_core }
    }
}

#[async_trait::async_trait]
impl WorkingStatsService for RuntimeWorkingStatsService {
    async fn query(
        &self,
        agent_id: &str,
        window: WorkingWindow,
        tz_offset_minutes: i32,
    ) -> Result<WorkingStatsReport, WorkingStatsError> {
        let core = self
            .agent_core
            .read()
            .ok()
            .and_then(|guard| guard.clone())
            .ok_or(WorkingStatsError::Unavailable)?;
        let store = core
            .sqlite_store()
            .ok_or(WorkingStatsError::Unavailable)?;
        let tz = tz_offset_minutes.clamp(-12 * 60, 14 * 60);
        let now_ms = chrono::Utc::now().timestamp_millis();
        let since_ms = window.since_ms(now_ms, tz);
        let stats = SqliteWorkingTimeStore::new(store)
            .stats(agent_id, since_ms, now_ms, tz)
            .map_err(|_| WorkingStatsError::Store)?;
        Ok(WorkingStatsReport {
            window,
            tz_offset_minutes: tz,
            now_ms,
            stats,
        })
    }
}
