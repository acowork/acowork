//! `acowork/agents/{id}/workload` periodic reporter.
//!
//! Single responsibility: every 60 s, read this agent's own ledger and publish
//! one retained usage snapshot (`tokens`, `worked_ms`) so the Gateway can
//! serve the Dashboard's 「Bot workload」 ranking from a cache. Before this the
//! Desktop asked every agent one by one — 300 agents meant 600 HTTP requests
//! to draw one card.
//!
//! # Why here and not in the HTTP adapter
//!
//! It is an MQTT publisher with a clock, not an HTTP handler. The HTTP server
//! only *wires* it (it happens to be where the three handles are assembled).
//!
//! # Behaviour that is on purpose
//!
//! - A number that cannot be read skips the whole round: the ranking must not
//!   see a fake `0` (a missing ledger is not "no usage").
//! - "This week" is cut on this machine's local calendar — the Runtime runs on
//!   the user's machine, so its timezone IS the week boundary the card shows.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;

use crate::adapter::mqtt::client::SharedRuntimeMqttClient;
use crate::service::{SessionMetadataService, WorkingStatsService};

/// How often the snapshot goes out. The Gateway keeps the last one it heard;
/// `GET /api/dashboard/bot-workload` reads that cache.
const REPORT_INTERVAL: Duration = Duration::from_secs(60);

/// Spawn the reporter. The task lives as long as the Runtime process; its
/// handle is dropped on purpose (there is nothing to cancel it from — the
/// writer side of the MQTT slot is what goes away at shutdown, and a round
/// with `None` in the slot simply publishes nothing).
pub fn spawn_workload_reporter(
    agent_id: String,
    working_stats: Arc<dyn WorkingStatsService>,
    session_metadata: Arc<Mutex<Option<Arc<dyn SessionMetadataService>>>>,
    mqtt_client: Arc<Mutex<Option<SharedRuntimeMqttClient>>>,
) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(REPORT_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let Some((tokens, worked_ms)) =
                read_snapshot(&agent_id, working_stats.as_ref(), session_metadata.as_ref()).await
            else {
                continue;
            };
            // Take the client out of the slot and release the slot lock before
            // awaiting the publish: a slow broker must not hold up whoever else
            // is reading the slot.
            let client = mqtt_client.lock().await.clone();
            let Some(client) = client else { continue };
            let runtime = client.lock().await;
            if let Err(e) = runtime.publish_workload(tokens, worked_ms).await {
                tracing::debug!(agent_id = %agent_id, error = %e, "workload publish failed");
            }
        }
    });
}

/// Read the two numbers, or `None` when either is unavailable.
async fn read_snapshot(
    agent_id: &str,
    working_stats: &dyn WorkingStatsService,
    session_metadata: &Mutex<Option<Arc<dyn SessionMetadataService>>>,
) -> Option<(u64, u64)> {
    let tz_offset_minutes = chrono::Local::now().offset().local_minus_utc() / 60;
    let report = working_stats
        .query(agent_id, acowork_sqlite::WorkingWindow::Week, tz_offset_minutes)
        .await
        .ok()?;
    let worked_ms = report.stats.total_ms.max(0) as u64;

    // The slot is a late-bind handle: clone the service out and drop the guard
    // before awaiting the query.
    let svc = session_metadata.lock().await.clone()?;
    let stats = svc.token_stats().await.ok()?;
    // Same measure as the panel: input + output.
    let tokens = stats
        .items
        .iter()
        .map(|i| i.total_input + i.total_output)
        .sum::<u64>();
    Some((tokens, worked_ms))
}
