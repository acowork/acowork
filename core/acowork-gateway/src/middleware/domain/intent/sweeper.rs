//! Intent response-deadline sweeper (design doc 27 §5.5.1 "Runtime 崩溃 /
//! 无任何事件" row, plan §10-1 / §13-12).
//!
//! A responder's answer is written back by the Runtime at turn end. If the
//! responder's Runtime crashes — or the turn ends without any event — that
//! write-back never happens, and because the initiator is push-only
//! (§7.1: no polling) the conversation would go silent forever. This loop
//! closes the hole: a delivered request with no answer past
//! `[intent] response_timeout_secs` is closed with a status-bit alert
//! only (ADR-139 P0 — no chat row, no agent push).
//!
//! Semantics (ADR-139 P0 / ADR-105 D5):
//! - a **live** alert on the request's `source_chat_session_id`, anchored to
//!   the human row the delivery owed (`result_ref`), code [`NO_RESPONSE`] —
//!   in memory, not a transcript row, so a timeout that a later retry
//!   resolved does not stay on screen as history;
//! - **no** chat row and **no** agent push: a timeout is a delivery state
//!   bit / UI hint, never an LLM-visible message (ADR-139 D4 — putting
//!   state in a message made Fact 2's false receipts wake whole turns);
//! - the alert store keys on `(chat, row, target)`, so a retry after a
//!   partial failure replaces rather than duplicates.
//!
//! [`NO_RESPONSE`]: acowork_core::intent::chat_alert_codes::NO_RESPONSE
//!
//! Two triggers, one pass: the deadline (`[intent] response_timeout_secs`,
//! default 3600s), and a responder-liveness short-circuit — a request
//! whose responder Runtime is *known* offline is closed after a 60s grace
//! instead of waiting out the deadline, because a dead Runtime cannot
//! write back and the Chat surface would sit on a dead round for an hour.

use std::sync::Arc;
use std::time::Duration;

use crate::intent::mailbox::MailboxEntry;
use crate::intent::chat_client;
use crate::mqtt::agent_registry::SharedAgentRegistry;
use crate::mqtt::client::GatewayMqttClient;
use crate::mqtt::node_control::NodeControlClient;
use crate::service::OwnershipPolicyService;
use crate::startup::state::SharedState;

/// How often stale requests are looked for. Cheap (one pass over the
/// mailbox) and five orders of magnitude below the default deadline.
const SWEEP_INTERVAL: Duration = Duration::from_secs(300);

/// Grace window before a *provably* dead responder is written off. Short
/// enough that a crash does not leave the Chat surface hanging, long
/// enough that a retained-status blip (restart, brief broker disconnect)
/// never closes a live request early.
const LIVENESS_GRACE: Duration = Duration::from_secs(60);

/// Dependencies the sweeper needs — deliberately **not** the HTTP `AppState`
/// bag (domain must not import adapter).
#[derive(Clone)]
pub struct SweeperHandles {
    pub gateway_state: SharedState,
    pub agent_registry: Option<SharedAgentRegistry>,
    pub node_control: Option<NodeControlClient>,
    pub mqtt: Option<Arc<GatewayMqttClient>>,
    pub ownership: Option<Arc<dyn OwnershipPolicyService>>,
}

/// Start the loop. Called once from Gateway HTTP boot with the same
/// control-plane handles delivery uses.
pub fn spawn(handles: SweeperHandles) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(SWEEP_INTERVAL).await;
            sweep_once(&handles).await;
        }
    });
}

async fn sweep_once(handles: &SweeperHandles) {
    let (mailbox, timeout_secs, user_port) = {
        let gw = handles.gateway_state.read().await;
        let Some(mb) = gw.intent_mailbox.clone() else {
            return;
        };
        let timeout = gw
            .config
            .as_ref()
            .map(|c| c.intent.response_timeout_secs)
            .unwrap_or(3600);
        let port = gw.user_process.as_ref().filter(|p| p.ready).map(|p| p.port);
        (mb, timeout, port)
    };
    // ADR-139 P0: timeout closes with a status-bit alert only — no agent
    // push — so a missing MQTT plane must not block the close. Liveness
    // short-circuit still needs the registry when present.
    let _ = handles.mqtt;
    let _ = handles.node_control;
    let _ = handles.ownership;
    // RFC3339 cutoff: same UTC clock and format as every mailbox stamp,
    // so the lexicographic compare in `stale_unanswered` is chronological.
    let deadline_cutoff =
        (chrono::Utc::now() - chrono::Duration::seconds(timeout_secs as i64)).to_rfc3339();
    // A larger cutoff matches more entries, so the scan uses the more
    // recent of the two windows; this also keeps the short-circuit honest
    // when `response_timeout_secs` is configured below the grace window.
    let scan_cutoff = deadline_cutoff
        .as_str()
        .max(liveness_grace_cutoff().as_str())
        .to_string();
    for req in mailbox.stale_unanswered(&scan_cutoff) {
        let past_deadline = req.deadline_clock() < deadline_cutoff.as_str();
        if past_deadline {
            close_timed_out(&mailbox, user_port, &req, "deadline").await;
            continue;
        }
        // Deadline not reached: only a responder that is demonstrably gone
        // justifies closing the request early.
        if responder_gone(handles, &req.to_instance).await {
            close_timed_out(&mailbox, user_port, &req, "liveness").await;
        }
    }
}

/// RFC3339 stamp of the liveness grace window — see [`LIVENESS_GRACE`].
fn liveness_grace_cutoff() -> String {
    (chrono::Utc::now() - chrono::Duration::seconds(LIVENESS_GRACE.as_secs() as i64)).to_rfc3339()
}

/// Whether the responder can still produce a write-back for itself.
///
/// Deliberately conservative: `true` only when the registry has *seen* the
/// instance go offline (an LWT or an explicit `AgentStatus{online=false}`)
/// or the install is gone. A missing registry entry means the retained
/// status has simply not been observed yet — e.g. right after a Gateway
/// restart, before the broker replays it — and guessing there would write
/// a false `failed` receipt into a live conversation.
async fn responder_gone(handles: &SweeperHandles, target_instance: &str) -> bool {
    let Some(registry) = handles.agent_registry.as_ref() else {
        return false;
    };
    let canonical = {
        let gw = handles.gateway_state.read().await;
        gw.resolve_installed_key(target_instance)
    };
    let Some(instance_id) = canonical else {
        // Uninstalled since delivery — nothing can answer this request.
        return true;
    };
    let reg = registry.read().await;
    reg.instance(&instance_id).is_some_and(|s| !s.online)
}

/// Close a timed-out request: status-bit alert only, no chat row, no agent push
/// (ADR-139 P0 / D4).
async fn close_timed_out(
    mailbox: &crate::intent::mailbox::IntentMailbox,
    user_port: Option<u16>,
    req: &MailboxEntry,
    reason: &str,
) {
    // Alert on the row this delivery owed its outcome to (ADR-105 D5).
    // `result_ref` / `chat_row_id` is the human's row; `message_id` may be a
    // panel composite that resolves to no transcript row.
    let alert_row = if !req.chat_row_id.is_empty() {
        req.chat_row_id.as_str()
    } else if !req.result_ref.is_empty() {
        req.result_ref.as_str()
    } else {
        req.message_id.as_str()
    };
    if !req.source_chat_session_id.is_empty() {
        let Some(port) = user_port else {
            tracing::debug!(request_id = %req.message_id, "timeout alert deferred: user service down");
            return;
        };
        if let Err(e) = chat_client::record_delivery_alert(
            port,
            &req.source_chat_session_id,
            alert_row,
            &req.to_instance,
            acowork_core::intent::chat_alert_codes::NO_RESPONSE,
        )
        .await
        {
            tracing::warn!(error = %e, request_id = %req.message_id, "timeout alert not recorded — retrying next tick");
            return;
        }
    }

    if let Err(e) = mailbox.mark_answered(&req.message_id) {
        tracing::warn!(error = %e, request_id = %req.message_id, "mark_answered failed — timeout close retried next tick");
        return;
    }
    // Do not revive the Fact 2 canary phrase (the old "fallback receipt"
    // log). A timeout is a status-bit close only.
    tracing::warn!(
        request_id = %req.message_id,
        initiator = %req.from_instance,
        responder = %req.to_instance,
        reason = %reason,
        "intent response deadline / liveness timeout closed (status bit only)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intent::mailbox::IntentMailbox;

    /// Timeout closes are status bits — this file must not grow back an
    /// agent-push fallback body or the old canary log phrase.
    #[test]
    fn timeout_close_has_no_fallback_receipt_push() {
        let src = include_str!("sweeper.rs");
        // Strip this tests module so the needle strings in asserts below
        // do not false-positive against the pin itself.
        let prod = src.split("#[cfg(test)]").next().unwrap_or(src);
        assert!(
            !prod.contains("fallback receipt emitted"),
            "do not revive the canary log phrase"
        );
        assert!(
            !prod.contains("const FALLBACK_BODY"),
            "do not revive an agent-push fallback body constant"
        );
        assert!(
            !prod.contains("fn emit_fallback_receipt"),
            "do not revive the agent-push fallback path"
        );
        assert!(
            !prod.contains("wake_and_deliver"),
            "timeout must not push an agent turn"
        );
    }

    /// Behavioral pin: with no source chat session, close stamps answered
    /// and never needs MQTT / delivery (status bit only).
    #[tokio::test]
    async fn close_timed_out_marks_answered_without_source_chat() {
        let mb = IntentMailbox::in_memory();
        let e = MailboxEntry {
            message_id: "m-timeout".into(),
            conversation_id: "c1".into(),
            from_instance: "human".into(),
            from_session_id: String::new(),
            to_instance: "agent-a".into(),
            body: "{}".into(),
            created_at: "2020-01-01T00:00:00Z".into(),
            delivered_at: "2020-01-01T00:00:00Z".into(),
            acceptance: Default::default(),
            result_ref: "row-1".into(),
            kind: "request".into(),
            status: String::new(),
            // Empty source chat → alert path skipped; close is status-bit only.
            source_chat_session_id: String::new(),
            answered_at: String::new(),
            last_activity_at: "2020-01-01T00:00:00Z".into(),
            has_human: None,
            chat_row_id: "row-1".into(),
        };
        mb.record(e.clone()).unwrap();

        close_timed_out(&mb, None, &e, "deadline").await;
        assert!(
            mb.get("m-timeout").unwrap().answered(),
            "timeout close must stamp answered without a chat/MQTT push"
        );
    }
}
