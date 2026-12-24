//! `acowork/agents/{id}/inbox` reporter.
//!
//! Single responsibility: keep one retained snapshot of this agent's most
//! recent session on the broker, so a chat-inbox row can show its title and
//! timestamp without asking the Gateway a question per bot.
//!
//! # Why a reporter and not an HTTP handler
//!
//! It is an MQTT publisher with a clock, the same shape as
//! [`super::workload_reporter`]. The Runtime is the only party that can see
//! its own sessions; the Gateway cannot read them (they live on the node's
//! disk, behind `run_gateway_fs_redline`).
//!
//! # Behaviour that is on purpose
//!
//! - **Publish on change only.** The snapshot is retained, so the broker
//!   already holds what the last publish said; re-sending an identical one
//!   every minute would wake every subscribed phone to patch a row with the
//!   value it already shows. A tick that reads the same answer is silence.
//!   The one exception is a reconnect: the embedded broker is in-memory, so a
//!   Gateway restart empties its retained store while this process keeps
//!   running — a publisher that only ever speaks on change would leave every
//!   inbox row blank until the next session. The bootstrap generation bump is
//!   what says "say it again".
//! - **No heartbeat.** An agent that stops reporting keeps its last snapshot,
//!   which is still a true statement about its newest session. Liveness is the
//!   `status` topic's job, not this one's.
//! - **A read that fails skips the round** — publishing a made-up "no session"
//!   would erase a real row from every phone's inbox.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;

use acowork_core::agent_inbox::BotInboxSnapshot;

use crate::adapter::mqtt::client::SharedRuntimeMqttClient;
use crate::middleware::domain::conversation::SessionScope;
use crate::service::SessionMetadataService;

/// How often the newest session is re-read. The snapshot is only published
/// when it changed, so this is a read cadence, not a traffic cadence.
const REPORT_INTERVAL: Duration = Duration::from_secs(60);

/// Spawn the reporter. Lives as long as the Runtime process; the handle is
/// dropped on purpose (the MQTT slot going `None` is what stops it from
/// publishing anything).
pub fn spawn_inbox_reporter(
    session_metadata: Arc<Mutex<Option<Arc<dyn SessionMetadataService>>>>,
    mqtt_client: Arc<Mutex<Option<SharedRuntimeMqttClient>>>,
) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(REPORT_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut published: Option<BotInboxSnapshot> = None;
        let mut published_on: u64 = 0;
        loop {
            tick.tick().await;
            let Some(snapshot) = read_latest(session_metadata.as_ref()).await else {
                continue;
            };
            // Take the client out of the slot and drop the slot lock before
            // awaiting the publish: a slow broker must not hold up whoever
            // else is reading the slot.
            let client = mqtt_client.lock().await.clone();
            let Some(client) = client else { continue };
            let runtime = client.lock().await;
            let generation = runtime.bootstrap_generation();
            // Silence only while both the answer and the connection are the
            // ones the last publish went out on. A new bootstrap means the
            // broker lost its retained store, so the same answer is news again.
            if published.as_ref() == Some(&snapshot) && generation == published_on {
                continue;
            }
            match runtime.publish_inbox(&snapshot).await {
                Ok(()) => {
                    published = Some(snapshot);
                    published_on = generation;
                }
                Err(e) => tracing::debug!(error = %e, "inbox publish failed"),
            }
        }
    });
}

/// This agent's newest session, as the snapshot the inbox row needs.
///
/// `page 1 / size 1` on the unfiltered listing: the service sorts by last
/// activity, so the newest session is the first row. `None` means the read
/// failed or there is no session yet — in both cases the round publishes
/// nothing.
async fn read_latest(
    session_metadata: &Mutex<Option<Arc<dyn SessionMetadataService>>>,
) -> Option<BotInboxSnapshot> {
    let svc = session_metadata.lock().await.clone()?;
    let listed = svc
        .list_sessions(1, 1, &SessionScope::Unfiltered, false, None)
        .await
        .ok()?;
    let row = listed.sessions.into_iter().next()?;
    Some(BotInboxSnapshot::new(
        row.session_id,
        row.title,
        Some(row.last_active_at),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_interval_is_short_enough_to_look_live_and_long_enough_to_be_free() {
        // A chat list that takes a minute to show a new session title is
        // fine; asking every few seconds is not — the round is a disk scan.
        assert!(REPORT_INTERVAL >= Duration::from_secs(30));
        assert!(REPORT_INTERVAL <= Duration::from_secs(120));
    }
}
