//! The steady-state daemon loop and its teardown.
//!
//! S3: moved out of `control/mod.rs` unchanged. `run` (in `plane`) owns
//! connect + bootstrap; this module owns what happens after the broker
//! has accepted the session, and what must happen before it is dropped.


use acowork_core::mqtt_proto::{data_envelope, DataEnvelope};
use acowork_core::node::{node_info_topic, node_ready_topic, node_status_topic};
use rumqttc::QoS;

use crate::middleware::common::mqtt_dispatcher as dispatcher;
use crate::adapter::mqtt::presence::reassert_presence;
use super::NodeControlPlane;
use crate::middleware::domain::node_control::advertise::refresh_live_advertise_host;
use crate::model::error::NodeError;
use crate::model::identity::{EnrollmentState, NodeIdentity};
use crate::model::node_info::build_node_info;
use crate::middleware::common::process_ops::kill_agent_process;
use super::{INFO_HEARTBEAT_INTERVAL, PRESENCE_FIRST_DELAY, PRESENCE_REASSERT_INTERVAL};

impl NodeControlPlane {
    /// Main loop: info heartbeat + presence re-assert + sleep/wake
    /// recovery + graceful shutdown. HTTP server responsiveness is
    /// monitored out-of-band by `spawn_http_watchdog` (separate OS thread
    /// — see the 2026-08 incident comment there).
    pub(super) async fn run_loop(mut self) -> Result<(), NodeError> {
        let mut heartbeat = tokio::time::interval(INFO_HEARTBEAT_INTERVAL);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        // ADR-113: `status=online` / `NodeReady` are replayable state, not
        // ConnAck-only events. `interval_at` gives a quick first re-assert
        // after connect (cold-start race) then a low steady-state cost.
        let mut presence = tokio::time::interval_at(
            tokio::time::Instant::now() + PRESENCE_FIRST_DELAY,
            PRESENCE_REASSERT_INTERVAL,
        );
        presence.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        // ADR-065 Step 1: sleep/wake recovery runs as an independent task
        // using the shared `run_power_probe_loop` (2 s interval, same as
        // Desktop / Runtime). System sleep freezes the whole process; after
        // wake the MQTT connection is stale (the broker timed it out while
        // we slept) and the poll task can stall until its watchdog fires
        // (2026-08 incident: 5 sleep/wake cycles, each stalling MQTT + relay
        // heartbeats for the full sleep duration). Force a fresh client +
        // EventLoop immediately instead.
        let client = self.client.clone();
        tokio::spawn(async move {
            acowork_mqtt_session::power::run_power_probe_loop(
                move || client.force_reconnect(),
                acowork_mqtt_session::power::POWER_PROBE_INTERVAL,
                "node",
            )
            .await;
        });

        loop {
            tokio::select! {
                _ = presence.tick() => {
                    // Only re-assert while actually connected. While the
                    // link is down the ConnAck handler owns the initial
                    // publish; a queued `online` must never overwrite a
                    // graceful `offline` published during shutdown.
                    // Bind the bool, not the guard: an `RwLock` read guard
                    // living across the awaited publish would stall the
                    // identity/state writers (261a8f77 lock-discipline).
                    let (connected, boot_epoch) = {
                        let st = std::sync::Arc::clone(&self.state);
                        (st.snapshot().connected, st.boot_epoch())
                    };
                    // `snapshot().connected` is boot-scoped (cleared only at
                    // shutdown), so it cannot tell an outage from a session:
                    // ask the session. Two publishes every 5 s with nobody
                    // draining them fill rumqttc's 50-slot request channel in
                    // ~2 minutes, and the publishers then park on it — the
                    // daemon loop with them.
                    if connected && self.client.is_connected() {
                        reassert_presence(&self.client, &self.identity.node_id, boot_epoch)
                            .await;
                    }
                }
                _ = heartbeat.tick() => {
                    // ADR-075 D4: converge a display-name rename performed
                    // while the daemon keeps running — identity.json is
                    // the source of truth; `node_id` never changes.
                    if let Ok(Some(disk)) =
                        NodeIdentity::load_for(&self.config.home, &self.config.identity_key())
                        && disk.node_name != self.identity.node_name
                    {
                        tracing::info!(
                            old = %self.identity.node_name,
                            new = %disk.node_name,
                            "Node display name updated from identity.json"
                        );
                        self.identity.node_name = disk.node_name;
                    }
                    // §6.3.3: refresh the live host on every heartbeat so
                    // a network change converges within one interval.
                    let live_host =
                        refresh_live_advertise_host(&self.state, &self.config);
                    let agent_count = self.state.agent_count() as u32;
                    let info = build_node_info(
                        &self.identity,
                        &self.config,
                        &live_host,
                        agent_count,
                    );
                    let envelope = DataEnvelope {
                        gateway_id: String::new(),
                        epoch: String::new(),
                        version: 1,
                        payload: Some(data_envelope::Payload::NodeInfo(info)),
                    };
                    let topic = node_info_topic(&self.identity.node_id);
                    // Same rule as the presence re-assert: the ConnAck
                    // bootstrap republishes the retained `info`, so a
                    // heartbeat published into a down session is only a
                    // slot in a queue nobody drains.
                    if self.client.is_connected()
                        && let Err(e) = self
                            .client
                            .publish_envelope(&topic, &envelope, QoS::AtLeastOnce, true)
                            .await
                    {
                        tracing::warn!(error = %e, "Info heartbeat publish failed");
                    }
                }
                _ = tokio::signal::ctrl_c() => {
                    tracing::info!("Shutdown signal received — going offline");
                    self.shutdown().await;
                    return Ok(());
                }
            }
        }
    }

    /// Graceful shutdown: terminate all hosted Runtime processes
    /// (ADR-055 §6.10 — the ADR-018 cleanup migrated into the Node),
    /// publish retained status=offline (the LWT covers the crash path),
    /// refresh the snapshot, persist identity.
    pub(super) async fn shutdown(&mut self) {
        // ADR-130: end every interactive shell first. Each session sends
        // `exit{reason:"node_shutdown"}` and kills its PTY on its own task;
        // the wait is bounded (SHUTDOWN_GRACE) because a stuck PTY must not
        // delay the node's exit. A SIGKILLed node cannot run this at all —
        // there the PTY master fd closing is what reclaims the children
        // (ADR-130 R9: a `nohup`ed grandchild survives, same as for the
        // Runtime processes this path already terminates).
        self.shell.shutdown_all();
        let deadline = tokio::time::Instant::now() + crate::shell::limits::SHUTDOWN_GRACE;
        while !self.shell.is_empty() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        if !self.shell.is_empty() {
            tracing::warn!(
                remaining = self.shell.len(),
                "shell sessions still unwinding at node shutdown"
            );
        }

        // Terminate every tracked Runtime before we go offline. SIGTERM
        // lets each Runtime perform its own graceful exit (idle-sleep
        // bookkeeping, LWT); the broker emits their retained "offline"
        // on disconnect.
        let pids: Vec<u32> = self
            .state.running_slots()
            .iter()
            .map(|s| s.pid)
            .collect();
        for pid in pids {
            if let Err(e) = kill_agent_process(pid).await {
                tracing::warn!(
                    pid,
                    error = %e,
                    "Failed to terminate Runtime during node shutdown"
                );
            }
        }
        // Clear the unit table so the persisted snapshot does not
        // record running agents that we just terminated.
        self.state.units().clear();

        // ADR-055 §6.7: terminate the node-local LSP relay sidecar and
        // clear its retained state (the relay would otherwise linger
        // until its parent-health watchdog notices the node /health is
        // gone).
        let lsp_pid = self
            .state.lsp_relay_process()
            .as_ref()
            .map(|p| p.pid);
        if let Some(pid) = lsp_pid
            && pid != 0
        {
            let _ = crate::middleware::domain::sidecar::lsp_relay::kill_lsp_relay(pid).await;
        }
        {
            let s = std::sync::Arc::clone(&self.state);
            s.set_lsp_relay_process(None);
        }
        let _ = dispatcher::clear_lsps_state(&self.identity.node_id).await;

        let status_topic = node_status_topic(&self.identity.node_id);
        if let Err(e) = self
            .client
            .publish_text(&status_topic, "offline", QoS::AtLeastOnce, true)
            .await
        {
            tracing::warn!(error = %e, "Failed to publish status=offline on shutdown");
        }
        // ADR-059 §7.2: clear the retained NodeReady snapshot so the
        // Gateway (and any other consumer) stops treating this node as
        // control-plane-ready. Empty retained payload = deleted message.
        let ready_topic = node_ready_topic(&self.identity.node_id);
        if let Err(e) = self
            .client
            .publish_raw(&ready_topic, Vec::new(), QoS::AtLeastOnce, true)
            .await
        {
            tracing::warn!(error = %e, "Failed to clear retained NodeReady on shutdown");
        }
        {
            let s = std::sync::Arc::clone(&self.state);
            s.set_connected(false, None);
            s.save_snapshot(&self.config.home);
        }
        if self.identity.enrollment == EnrollmentState::Enrolled {
            // ADR-075 D4: a rename may have landed since the last heartbeat
            // (identity.json is the source of truth) — re-read the display
            // name so shutdown cannot clobber it.
            if let Ok(Some(disk)) =
                NodeIdentity::load_for(&self.config.home, &self.config.identity_key())
            {
                self.identity.node_name = disk.node_name;
            }
            let _ = self.identity.save(&self.config.home);
        }
    }
}
