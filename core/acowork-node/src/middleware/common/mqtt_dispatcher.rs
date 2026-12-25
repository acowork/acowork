//! Process-wide MQTT publish seam (ADR-055 §6.2).
//!
//! Holds the daemon's SHARED client handle (not a snapshot of the client)
//! so replies and retained-snapshot republishes keep flowing through the
//! current connection after a soft-restart swaps the inner `AsyncClient`.
//!
//! Reusable middleware: it knows how to publish an envelope and nothing
//! about which capability asked. A publish with no dispatcher installed is
//! an error, never a silent drop — the caller must be able to tell that the
//! message did not leave.
//!
//! ## Ownership: the slot is a *current binding*, not a first-wins fact
//!
//! `install` REPLACES whatever is bound and `release` clears the binding
//! only when the caller still owns it (identity-compared on the shared
//! `Arc`). A `OnceLock::set` — the shape this module had — makes the
//! binding depend on *who asked first*: a second control plane in the same
//! process then publishes every reply through the first one's connection.
//! In production that is a node restarted in-process after a failure (or a
//! `enroll` followed by `start`); in tests it is every suite that boots
//! more than one plane. Both silently lose replies instead of reporting
//! them, which is exactly the lie `publish_raw` refuses to tell. The
//! `CONNECT`-scoped `Arc` is stable across soft restarts (only the inner
//! `AsyncClient` is swapped), so identity comparison stays meaningful.

use std::sync::{Arc, Mutex};
use acowork_core::mqtt_proto::{data_envelope, DataEnvelope, InstalledAgentInfo, NodeEvent};
use rumqttc::{AsyncClient, QoS};
use tokio::sync::Mutex as AsyncMutex;

static CLIENT: Mutex<Option<Arc<AsyncMutex<AsyncClient>>>> = Mutex::new(None);

/// Bind (or re-bind) the connection every reply publish goes through.
pub fn install(shared: Arc<AsyncMutex<AsyncClient>>) {
    if let Ok(mut slot) = CLIENT.lock() {
        *slot = Some(shared);
    }
}

/// Drop the binding installed by *this* owner.
///
/// Identity-compared, so a departing control plane (shutdown, one-shot
/// command returning) cannot clear the binding a newer plane installed in
/// the meantime. Clearing matters: while the slot holds a dead connection
/// every reply is published into nothing and reported as `Ok`.
pub fn release(shared: &Arc<AsyncMutex<AsyncClient>>) {
    if let Ok(mut slot) = CLIENT.lock() {
        let ours = slot.as_ref().is_some_and(|bound| Arc::ptr_eq(bound, shared));
        if ours {
            *slot = None;
        }
    }
}

/// The currently bound handle, cloned out of the slot.
fn current() -> Option<Arc<AsyncMutex<AsyncClient>>> {
    CLIENT.lock().ok().and_then(|slot| slot.as_ref().cloned())
}

pub async fn publish(topic: String, event: NodeEvent) -> Result<(), crate::model::error::NodeError> {
    let envelope = DataEnvelope {
        gateway_id: String::new(),
        epoch: String::new(),
        version: 1,
        payload: Some(data_envelope::Payload::NodeEvent(event)),
    };
    publish_envelope(topic, envelope, false).await
}

/// Publish a retained installed-agent inventory entry (ADR-055 §6.5).
pub async fn publish_installed_info(
    topic: String,
    info: InstalledAgentInfo,
) -> Result<(), crate::model::error::NodeError> {
    let envelope = DataEnvelope {
        gateway_id: String::new(),
        epoch: String::new(),
        version: 1,
        payload: Some(data_envelope::Payload::InstalledAgentInfo(info)),
    };
    publish_envelope(topic, envelope, true).await
}

/// Clear a retained installed-agent entry (uninstall) — an empty
/// retained payload removes the broker's retained message.
pub async fn clear_installed_info(topic: String) -> Result<(), crate::model::error::NodeError> {
    publish_raw(topic, Vec::new(), true).await
}

/// Clear the retained node-local LSP relay state (shutdown / leave)
/// — empty retained payloads remove the broker's retained messages.
pub async fn clear_lsps_state(node_id: &str) -> Result<(), crate::model::error::NodeError> {
    use acowork_core::node::{node_lsps_topic, node_sidecar_status_topic};
    publish_raw(node_lsps_topic(node_id), Vec::new(), true).await?;
    publish_raw(node_sidecar_status_topic(node_id, "lsp_relay"), Vec::new(), true).await
}

/// Publish an arbitrary retained envelope on the daemon's shared
/// MQTT client (the node HTTP services use it to republish a
/// snapshot after a local mutation — e.g. the ADR-075 D4 rename).
pub async fn publish_envelope(
    topic: String,
    envelope: DataEnvelope,
    retained: bool,
) -> Result<(), crate::model::error::NodeError> {
    let payload = prost::Message::encode_to_vec(&envelope);
    publish_raw(topic, payload, retained).await
}

async fn publish_raw(
    topic: String,
    payload: Vec<u8>,
    retained: bool,
) -> Result<(), crate::model::error::NodeError> {
    // Clone the handle out of the slot and release the lock before the
    // await: a `std` guard living across an await would block the writer
    // (261a8f77 lock-discipline class).
    match current() {
        Some(shared) => {
            let client = shared.lock().await.clone();
            client
                .publish(topic.clone(), QoS::AtLeastOnce, retained, payload)
                .await
                .map_err(|e| {
                    crate::model::error::NodeError::Mqtt(format!("Node publish '{topic}': {e}"))
                })
        }
        // A publish with no dispatcher is a message that did NOT leave
        // this process. Reporting it as `Ok` is how "the inventory was
        // refreshed" became a lie one layer above (the identity-refresh
        // route answered 200 while nothing was published, and the Runtime
        // then reported `Projected`). Callers that want to ignore it may
        // — but they cannot do so by accident any more.
        None => Err(crate::model::error::NodeError::Mqtt(format!(
            "node MQTT dispatcher is not installed — cannot publish '{topic}'"
        ))),
    }
}

/// The daemon's shared client handle, if the dispatcher is installed.
/// For the few publishes that need a client rather than an envelope.
pub fn shared_client() -> Option<Arc<AsyncMutex<AsyncClient>>> {
    current()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The slot is process-wide, so these tests own it serially and put
    /// back whatever they found — the same discipline the e2e suite uses
    /// for machine-level resources.
    static SLOT_LOCK: AsyncMutex<()> = AsyncMutex::const_new(());

    /// A client handle whose event loop is NEVER polled: nothing connects,
    /// publishes are queued. Returning the loop as well is what keeps the
    /// request channel open — dropping it makes every publish fail with
    /// "connection closed", which is a property of the harness, not of the
    /// dispatcher.
    fn fake_handle(client_id: &str) -> (Arc<AsyncMutex<AsyncClient>>, rumqttc::EventLoop) {
        let mut options = rumqttc::MqttOptions::new(client_id, "127.0.0.1", 1);
        options.set_keep_alive(std::time::Duration::from_secs(30));
        let (client, eventloop) = AsyncClient::new(options, 8);
        (Arc::new(AsyncMutex::new(client)), eventloop)
    }

    /// Take the slot for the duration of `body`, then restore it.
    async fn with_slot<F, Fut>(body: F)
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        let _serial = SLOT_LOCK.lock().await;
        let previous = current();
        body().await;
        match previous {
            Some(handle) => install(handle),
            None => {
                if let Some(bound) = current() {
                    release(&bound);
                }
            }
        }
    }

    /// A second control plane in the same process must be able to take the
    /// binding over. `OnceLock::set` (first-wins) kept the FIRST plane's
    /// connection bound forever: the ping e2e failed 4/5 in the full suite
    /// and passed alone, because the daemon's reply went to a connection a
    /// previous test had already dropped.
    #[tokio::test]
    async fn install_rebinds_the_slot_to_the_latest_owner() {
        with_slot(|| async {
            let (first, _first_loop) = fake_handle("node-first");
            let (second, _second_loop) = fake_handle("node-second");
            install(first.clone());
            install(second.clone());
            let bound = current().expect("a handle is bound");
            assert!(
                Arc::ptr_eq(&bound, &second),
                "the latest install wins, not the first"
            );
        })
        .await;
    }

    /// Release is owner-scoped: a plane that is tearing down must not clear
    /// the binding a newer plane just installed.
    #[tokio::test]
    async fn release_only_clears_the_callers_own_binding() {
        with_slot(|| async {
            let (mine, _my_loop) = fake_handle("node-mine");
            let (theirs, _their_loop) = fake_handle("node-theirs");

            install(mine.clone());
            release(&theirs);
            assert!(
                current().is_some_and(|bound| Arc::ptr_eq(&bound, &mine)),
                "a foreign release must leave the binding alone"
            );

            release(&mine);
            assert!(current().is_none(), "the owner's release clears the slot");
        })
        .await;
    }

    /// With nothing bound the publish is an error, never a silent success —
    /// that contract is what makes the ownership bug above findable.
    #[tokio::test]
    async fn publishing_without_a_binding_reports_an_error() {
        with_slot(|| async {
            if let Some(bound) = current() {
                release(&bound);
            }
            let error = publish_raw("acowork/nodes/x/events".to_string(), vec![1], false)
                .await
                .expect_err("an unbound dispatcher must fail the publish");
            assert!(
                error.to_string().contains("not installed"),
                "unexpected error: {error}"
            );
        })
        .await;
    }

    /// A bound handle queues the publish (rumqttc buffers while offline), so
    /// the reply path is usable before the broker answers CONNACK — the
    /// daemon installs it immediately after `connect` returns.
    #[tokio::test]
    async fn a_bound_handle_accepts_a_publish_before_the_broker_answers() {
        with_slot(|| async {
            let (handle, _eventloop) = fake_handle("node-bound");
            install(handle);
            publish_raw("acowork/nodes/x/events".to_string(), vec![1, 2, 3], false)
                .await
                .expect("a queued publish on a bound handle is accepted");
        })
        .await;
    }
}