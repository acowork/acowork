//! Working-time ledger read (workbench `GET /sessions/working-stats`).
//!
//! The HTTP handler stays a protocol converter. The query itself — clamp the
//! timezone, open the agent's sqlite store, scan the ledger — lives here.

use acowork_sqlite::{WorkingStats, WorkingWindow};

#[derive(Debug)]
pub enum WorkingStatsError {
    /// Agent core or its sqlite store is not open yet.
    Unavailable,
    /// The ledger scan failed.
    Store,
}

#[derive(Debug)]
pub struct WorkingStatsReport {
    pub window: WorkingWindow,
    pub tz_offset_minutes: i32,
    pub now_ms: i64,
    pub stats: WorkingStats,
}

#[async_trait::async_trait]
pub trait WorkingStatsService: Send + Sync {
    async fn query(
        &self,
        agent_id: &str,
        window: WorkingWindow,
        tz_offset_minutes: i32,
    ) -> Result<WorkingStatsReport, WorkingStatsError>;
}
