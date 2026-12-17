//! Intent response-deadline sweeper (design doc 27 §5.5.1 "Runtime 崩溃 /
//! 无任何事件" row, plan §10-1 / §13-12).
//!
//! A responder's answer is written back by the Runtime at turn end. If the
//! responder's Runtime crashes — or the turn ends without any event — that
//! write-back never happens, and because the initiator is push-only
//! (§7.1: no polling) the conversation would go silent forever. This loop
//! closes the hole: a delivered request with no answer past
//! `[intent] response_timeout_secs` gets a system-generated `failed`
//! receipt and a push.
//!
//! Semantics mirror `deliver_response` (the write-back entry):
//! - a **live** alert on the request's `source_chat_session_id`, anchored to
//!   the human row the delivery owed (`result_ref`), code [`NO_RESPONSE`] —
//!   in memory, not a transcript row (ADR-105 D5, revision 2026-11-06), so a
//!   timeout that a later retry resolved does not stay on screen as history;
//! - push to the initiator only when the initiator is an installed agent
//!   and the conversation is not a `task:` relay (§5.1 / §9-8);
//! - the push's id is deterministic (`fallback-{request_id}`), and the alert
//!   store keys on `(chat, row, target)`, so a retry after a partial failure
//!   replaces rather than duplicates.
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
use crate::intent::{chat_client, delivery, policy};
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
/// never writes a premature `failed` receipt.
const LIVENESS_GRACE: Duration = Duration::from_secs(60);

/// Fallback wording for the liveness short-circuit — the reason differs,
/// the shape of the row does not.
const LIVENESS_BODY: &str = "The responder's runtime is no longer running, so \
no answer will arrive for this request. This is a system fallback receipt \
(design 27 §5.5.1).";

/// The §7.1 fixed fallback wording. User-facing text, no internal detail.
const FALLBACK_BODY: &str = "No answer received before the response deadline — \
the responder's execution may have crashed or been lost. This is a system \
fallback receipt (design 27 §5.5.1).";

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
    // Without the control plane a push cannot land; the chat row alone
    // would still be worth writing, but the next tick (plane up) then
    // finds the request already answered — keep both-or-nothing by
    // skipping until the plane is back.
    if handles.mqtt.is_none() || handles.agent_registry.is_none() {
        return;
    }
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
            emit_fallback_receipt(handles, &mailbox, user_port, &req, FALLBACK_BODY).await;
            continue;
        }
        // Deadline not reached: only a responder that is demonstrably gone
        // justifies closing the request early.
        if responder_gone(handles, &req.to_instance).await {
            emit_fallback_receipt(handles, &mailbox, user_port, &req, LIVENESS_BODY).await;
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

async fn emit_fallback_receipt(
    handles: &SweeperHandles,
    mailbox: &crate::intent::mailbox::IntentMailbox,
    user_port: Option<u16>,
    req: &MailboxEntry,
    body: &str,
) {
    // Deterministic id → the chat store dedups a retry after a partial
    // failure (append ok, mark_answered failed) with no second receipt.
    let receipt_id = format!("fallback-{}", req.message_id);

    // 1. The live answer: an alert on the row this delivery owed its outcome to
    //    (ADR-105 D5, revision 2026-11-06). Nothing is appended — a timeout is
    //    news about the moment, and the row this used to write stayed in the
    //    transcript forever, telling a reader weeks later that a message had not
    //    been delivered even when a later retry had landed.
    //
    //    `result_ref` is the human's row (the delivery's `in_reply_to`), which is
    //    where the surface paints the receipt; `message_id` names the ENVELOPE
    //    and resolves to no row at all, so anchoring there centred the line and
    //    left it unable to say whose message it was about.
    let alert_row = if req.result_ref.is_empty() {
        req.message_id.as_str()
    } else {
        req.result_ref.as_str()
    };
    if !req.source_chat_session_id.is_empty() {
        let Some(port) = user_port else {
            tracing::debug!(request_id = %req.message_id, "fallback alert deferred: user service down");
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
            tracing::warn!(error = %e, request_id = %req.message_id, "fallback alert not recorded — retrying next tick");
            return;
        }
    }

    // 2. The push back to the initiator — same addressing as a real
    //    response, skipped for task relays (§9-8) and human initiators
    //    (§5.1: the chat row renders for them; nobody is woken).
    let initiator_is_agent = {
        let gw = handles.gateway_state.read().await;
        gw.resolve_installed_key(&req.from_instance).is_some()
    };
    if !acowork_core::intent::is_task_conversation(&req.conversation_id) && initiator_is_agent {
        let ctx = delivery::DeliveryContext {
            state: &handles.gateway_state,
            registry: handles
                .agent_registry
                .as_ref()
                .expect("checked in sweep_once"),
            node_control: handles.node_control.as_ref(),
            mqtt: Some(handles.mqtt.as_ref().expect("checked in sweep_once")),
            mailbox: Some(mailbox),
        };
        // ADR-076 §决策 4 (rev.): the receipt is a `kind=response` delivery —
        // like `deliver_response` it can open a fresh initiator session when
        // the original one has closed, so the seed belongs here too. No
        // originator: the mailbox entry does not carry one, the ACL union
        // alone keeps the invariant (never-empty for agent-to-agent).
        let ownership = handles.ownership.clone();
        let aware_users = policy::aware_users_seed(
            |id| ownership.as_ref().and_then(|p| p.get_agent(id)),
            &req.to_instance,
            &req.from_instance,
            None,
        );
        let dreq = delivery::DeliveryRequest {
            aware_users,
            message_id: receipt_id.clone(),
            conversation_id: req.conversation_id.clone(),
            from_instance: req.to_instance.clone(),
            from_session_id: req.from_session_id.clone(),
            target_instance: req.from_instance.clone(),
            action: "chat".to_string(),
            params_json: serde_json::json!({ "message": body }).to_string(),
            source_chat_session_id: req.source_chat_session_id.clone(),
            // The receipt re-enters the initiator's conversation, exactly as a
            // live response does: the surface it was granted is the surface the
            // request recorded, and the origin's human presence is the fact the
            // initiator's turn needs in order to ask.
            chat_grant: policy::chat_grant(&req.source_chat_session_id, true, req.has_human),
            repo: String::new(),
            session_config_json: String::new(),
            kind: "response".to_string(),
            in_reply_to: req.message_id.clone(),
            status: "failed".to_string(),
            has_human: req.has_human,
            chat_attachment_ids: Vec::new(),
            chat_row_id: String::new(),
            // A receipt is a peer's words arriving late, not a person at a live
            // surface: it never aborts the initiator's running turn.
            interrupt: None,
        };
        // A failed push does not undo the durable chat row; the initiator
        // can still read it via the Chat history surface.
        if let Err(e) = delivery::wake_and_deliver(
            &ctx,
            &dreq,
            acowork_core::timeout_config::constants::INTENT_DEFAULT,
        )
        .await
        {
            tracing::warn!(error = %e, request_id = %req.message_id, "fallback receipt push failed (chat row already written)");
        }
    }

    // 3. Close the request. After this the sweeper never revisits it.
    if let Err(e) = mailbox.mark_answered(&req.message_id) {
        // The deterministic receipt id makes the next tick's retry safe.
        tracing::warn!(error = %e, request_id = %req.message_id, "mark_answered failed — receipt retried next tick");
        return;
    }
    tracing::warn!(
        request_id = %req.message_id,
        initiator = %req.from_instance,
        responder = %req.to_instance,
        "intent response deadline / liveness fallback receipt emitted"
    );
}
