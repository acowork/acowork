//! Intent delivery — the Gateway-side wake-then-deliver entry point.
//!
//! Tech-debt plan D1/D2 (`docs/plan/zh/intent-delivery-tech-debt-plan.md`):
//! the Gateway is the **only** Intent delivery entry. A raw MQTT publish
//! from a sender Runtime is silent-loss-prone (`clean_session=true` +
//! non-retained = dropped when nobody subscribes), so delivery is
//! centralised here:
//!
//! 1. resolve the target INSTANCE (ADR-073) against the install table;
//! 2. liveness = retained `AgentStatus` (`AgentRegistry::is_online`,
//!    ADR-085) — NOT the Node process table and NOT the spawn reply,
//!    because a spawn reply only proves the process exists, not that the
//!    Runtime has CONNECTed and subscribed the control filter (D2);
//! 3. offline → ask the hosting Node to start it, then wait (bounded by
//!    a deadline) for the status flip;
//! 4. publish the `Intent` ControlCommand to the target's control topic.
//!
//! Cron reuses the exact same function (D2: one cold-start path, one
//! test surface), so the pre-existing "spawn OK but not yet subscribed"
//! race is closed for scheduled triggers too.

use std::time::{Duration, Instant};

use acowork_core::mqtt_proto::{self, control_command::Command};

use crate::gateway::state::{GatewayState, SharedState};
use crate::intent::mailbox::{AcceptanceReceipt, IntentMailbox, MailboxEntry};
use crate::mqtt::GatewayMqttClient;
use crate::mqtt::agent_registry::SharedAgentRegistry;
use crate::mqtt::node_control::NodeControlClient;

/// Poll interval while waiting for the target's retained `AgentStatus`
/// to flip online after a spawn. 200 ms is well below the human-
/// perceptible cold-start window and cheap against a broker round-trip.
const ONLINE_POLL_INTERVAL: Duration = Duration::from_millis(200);

/// Delivery failures with the error-code vocabulary the sender sees
/// (design doc 27 §5.7; formal codes are frozen at the next protocol
/// revision).
#[derive(Debug, Clone)]
pub enum DeliveryError {
    /// The target instance id is not in the install table at all.
    TargetNotInstalled(String),
    /// The install record exists but its host node is unknown
    /// (`node_id == "local"` sentinel, ADR-077 §3.4) and the instance
    /// is offline — nothing to wake.
    NoHostingNode(String),
    /// A wake was required but the node control plane is unavailable.
    NoControlPlane,
    /// The hosting Node rejected the start command.
    SpawnFailed(String),
    /// The Runtime process was started but its retained AgentStatus did
    /// not flip online within the deadline — delivering now would be a
    /// silent drop (D2).
    WakeTimeout {
        instance_id: String,
        timeout: Duration,
    },
    /// The MQTT publish itself failed.
    PublishFailed(String),
    /// The Gateway MQTT publisher is not connected — nothing to
    /// publish through (same shape as cron's pre-existing guard).
    NoPublisher,
    /// The mailbox write failed — with persistence configured this means
    /// the delivery fact could not be recorded, so the send is refused
    /// rather than silently unrecorded (D3).
    MailboxFailed(String),
}

impl std::fmt::Display for DeliveryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeliveryError::TargetNotInstalled(t) => {
                write!(f, "target_not_found: no install record for instance '{t}'")
            }
            DeliveryError::NoHostingNode(t) => write!(
                f,
                "delivery_unavailable: instance '{t}' is offline and its hosting node is unknown"
            ),
            DeliveryError::NoControlPlane => {
                write!(f, "delivery_unavailable: node control plane not connected")
            }
            DeliveryError::SpawnFailed(e) => {
                write!(f, "delivery_unavailable: target start failed: {e}")
            }
            DeliveryError::WakeTimeout {
                instance_id,
                timeout,
            } => write!(
                f,
                "delivery_unavailable: instance '{instance_id}' did not come online within {}s",
                timeout.as_secs()
            ),
            DeliveryError::PublishFailed(e) => {
                write!(f, "delivery_unavailable: MQTT publish failed: {e}")
            }
            DeliveryError::NoPublisher => write!(
                f,
                "delivery_unavailable: Gateway MQTT publisher not connected"
            ),
            DeliveryError::MailboxFailed(e) => {
                write!(f, "delivery_unavailable: mailbox write failed: {e}")
            }
        }
    }
}

impl DeliveryError {
    /// Stable machine-readable code (design doc 27 §5.7 vocabulary).
    pub fn code(&self) -> &'static str {
        match self {
            DeliveryError::TargetNotInstalled(_) => "target_not_found",
            DeliveryError::NoHostingNode(_)
            | DeliveryError::NoControlPlane
            | DeliveryError::SpawnFailed(_)
            | DeliveryError::WakeTimeout { .. }
            | DeliveryError::PublishFailed(_)
            | DeliveryError::NoPublisher
            | DeliveryError::MailboxFailed(_) => "delivery_unavailable",
        }
    }
}

/// Dependencies of one delivery attempt, borrowed from whichever caller
/// owns them (cron loop, HTTP handler).
pub struct DeliveryContext<'a> {
    pub state: &'a SharedState,
    pub registry: &'a SharedAgentRegistry,
    pub node_control: Option<&'a NodeControlClient>,
    /// `None` in tests that only exercise resolution / wake paths —
    /// publish then returns `NoPublisher`.
    pub mqtt: Option<&'a GatewayMqttClient>,
    /// Delivery buffer (D3). `None` skips mailbox bookkeeping — only
    /// tests use that; every production path passes the Gateway store.
    pub mailbox: Option<&'a IntentMailbox>,
}

/// Late-bound MQTT / registry / node-control plane for
/// [`crate::service::IntentDeliveryService`].
///
/// Mailbox is read from [`GatewayState::intent_mailbox`] on each deliver —
/// it is already on shared gateway state and does not need a second slot.
#[derive(Clone)]
pub struct IntentDeliveryPlane {
    pub registry: SharedAgentRegistry,
    pub node_control: Option<NodeControlClient>,
    pub mqtt: Option<std::sync::Arc<GatewayMqttClient>>,
}

/// Production [`crate::service::IntentDeliveryService`] — shared gateway
/// state for the mailbox plus a late-bound delivery plane.
pub struct GatewayIntentDelivery {
    state: SharedState,
    plane: std::sync::Mutex<Option<IntentDeliveryPlane>>,
}

impl GatewayIntentDelivery {
    pub fn new(state: SharedState) -> Self {
        Self {
            state,
            plane: std::sync::Mutex::new(None),
        }
    }
}

#[async_trait::async_trait]
impl crate::service::IntentDeliveryService for GatewayIntentDelivery {
    fn attach_plane(&self, plane: IntentDeliveryPlane) {
        *self.plane.lock().unwrap_or_else(|e| e.into_inner()) = Some(plane);
    }

    async fn wake_and_deliver(
        &self,
        req: &DeliveryRequest,
        wake_deadline: Duration,
    ) -> Result<(), DeliveryError> {
        let (registry, node_control, mqtt) = {
            let guard = self.plane.lock().unwrap_or_else(|e| e.into_inner());
            let plane = guard.as_ref().ok_or(DeliveryError::NoPublisher)?;
            (
                plane.registry.clone(),
                plane.node_control.clone(),
                plane.mqtt.clone(),
            )
        };
        let mailbox = self.state.read().await.intent_mailbox.clone();
        let ctx = DeliveryContext {
            state: &self.state,
            registry: &registry,
            node_control: node_control.as_ref(),
            mqtt: mqtt.as_deref(),
            mailbox: mailbox.as_deref(),
        };
        // Free function — not the trait method (same name, different arity).
        self::wake_and_deliver(&ctx, req, wake_deadline).await
    }
}

/// What a delivery grants its receiver on the Chat side: the surface its turn
/// may write into, and the answerability fact that must go with it.
///
/// One value, not two fields, because the pair must never be configured apart:
/// a turn that writes a reference row into a Chat it was not granted is a
/// refused write, and a turn that is told a human is reachable on a surface it
/// does not have is a card that can never be parked. Both are the same defect
/// seen from either end — see the field on [`DeliveryRequest`].
#[derive(Debug, Clone, Default)]
pub struct ChatGrant {
    /// The Chat the receiver's turn is accountable to. `None` = no surface.
    pub surface: Option<String>,
    /// Answerability fact for the receiver's turn
    /// (`Intent::has_human_participant` on the wire).
    pub has_human: Option<bool>,
}

/// One Intent to deliver. `from_instance` must already be the trusted
/// sender identity (the Gateway stamps it — D4); client-claimed `from`
/// values are never copied here.
#[derive(Debug, Clone)]
pub struct DeliveryRequest {
    pub message_id: String,
    pub conversation_id: String,
    pub from_instance: String,
    pub from_session_id: String,
    pub target_instance: String,
    pub action: String,
    /// JSON-serialised params (wire `Intent.params_json`).
    pub params_json: String,
    /// Source chat session id (design 27 §4.2.3; empty until Phase 2). This is
    /// the **origin** of the conversation — where it came from, where the
    /// reply address points, and where the sweeper raises its alert. It is
    /// recorded in the mailbox as such. It is NOT an obligation on the
    /// receiver: the receiver's own surface is [`Self::chat_surface`], because
    /// the origin belongs to whoever was speaking there, and a peer request
    /// travels between two agents (design 27 §5.4.5 R2).
    pub source_chat_session_id: String,
    /// What this delivery grants its **receiver**: the Chat its turn may write
    /// into, and the answerability fact that goes with it. Built by
    /// [`crate::intent::policy::chat_grant`] from the server-side roster —
    /// the receiver's membership is the one fact the sender cannot forge.
    ///
    /// `ChatGrant::default()` (no surface) is the shape of a peer request
    /// forwarded out of a 1:1 Chat, and of a delivery with no Chat at all
    /// (cron). Withholding is not a degradation of the exchange: the answer
    /// still returns to the initiator over the mailbox, and the initiator
    /// reports it in its own Chat. It is what keeps that report the only
    /// Chat-side trace of an agent-to-agent conversation, instead of a
    /// reference row the responder is refused for writing — a refusal that
    /// used to land inside the responder's `open_round`, after its session
    /// existed and its round was open: a 0-message session with a round that
    /// never terminates, and `Unexpected error` on the human's screen for what
    /// is a routing fact (the 2026-11-07 defect: **every** Intent forwarded
    /// from a 1:1 Chat to an agent outside that Chat failed this way,
    /// permanently — a 1:1 Chat has exactly one agent participant by
    /// definition).
    pub chat_grant: ChatGrant,
    /// Source-side authorized repo (design 27 §4.2.3; validated at the
    /// HTTP entry before this request is built — PR-D).
    pub repo: String,
    /// Initiator's session-config suggestion (design 27 §4.5, serialized
    /// from a shape-checked JSON object; empty = none). The responder
    /// treats it as a suggestion within its allowed set (§13-6).
    pub session_config_json: String,
    /// ADR-076 §决策 4 (rev.): the human accounts with read-only awareness
    /// of the session this intent creates. The Gateway computes the seed
    /// (`deliver_intent`) from the sender's and target's owner + guests —
    /// an agent-to-agent intent has no human initiator, so without this the
    /// two agents' conversation would be a black box no one can inspect.
    /// Empty for a human-initiated delivery (the initiator already sees it).
    pub aware_users: Vec<String>,
    /// "request" (default) | "response" (design 27 §5.4.5 R2). A response
    /// is system-generated: the Gateway builds it at the responder's
    /// turn end and routes it to the initiator — `intent_send` never
    /// produces one.
    pub kind: String,
    /// For a response: the request `message_id` this answers (§4).
    pub in_reply_to: String,
    /// For a response: §7.1 outcome. Empty = completed.
    pub status: String,
    /// Design 27 §5.5.4 / plan 2b.3: whether the source Chat session has a
    /// human participant who can answer a card. The Gateway stamps this at
    /// delivery; `None` = undecidable (no session, legacy rows) → the
    /// Runtime keeps human-facing tools (fail open).
    pub has_human: Option<bool>,
    /// Chat attachment ids pinned to this user_message row.
    pub chat_attachment_ids: Vec<String>,
    /// The durable Chat row this delivery opens or answers (ADR-106 D3, rev.
    /// 2026-11-06). Declared by the producer that wrote the row — it is the only
    /// party that knows the coordinate; the receiving Runtime threads its round
    /// reference row and its cards under it instead of reconstructing it from
    /// `message_id` / `in_reply_to`. Empty = this delivery has no Chat row (an
    /// agent-to-agent request, a cron wake), and the turn is an *origin*.
    pub chat_row_id: String,
    /// One-step send, as the sender asked for it (wire field 18): `Some(true)`
    /// take effect now, `Some(false)` park it in the target's pending queue,
    /// `None` express no choice and let the target resolve it from the turn's
    /// origin.
    ///
    /// The Gateway forwards the declaration verbatim and does NOT decide it: the
    /// ceiling is the receiver's origin policy, and a Gateway that pre-resolved
    /// the flag would put the answerability rule in two places. A peer's
    /// `intent_send` never sets it (`intent_send` has no such tool parameter), so
    /// an agent cannot ask to abort the work a human is watching.
    pub interrupt: Option<bool>,
}

/// Wake-then-deliver one Intent, recording the delivery fact in the
/// mailbox (D1 + D2 + D3).
///
/// Ok(()) means the publish succeeded while the registry reported the
/// target online. The mailbox entry transitions
/// recorded → delivered; on failure the entry stays recorded-undelivered
/// so `GET /api/intents/{message_id}` can report the truth and the
/// caller can map the error to a delivery state.
pub async fn wake_and_deliver(
    ctx: &DeliveryContext<'_>,
    req: &DeliveryRequest,
    wake_deadline: Duration,
) -> Result<(), DeliveryError> {
    // 0. Record the intent before touching the network: a delivery that
    //    fails must still be observable (D3).
    if let Some(mb) = ctx.mailbox {
        mb.record(MailboxEntry {
            message_id: req.message_id.clone(),
            conversation_id: req.conversation_id.clone(),
            from_instance: req.from_instance.clone(),
            from_session_id: req.from_session_id.clone(),
            to_instance: req.target_instance.clone(),
            body: req.params_json.clone(),
            created_at: chrono::Utc::now().to_rfc3339(),
            delivered_at: String::new(),
            acceptance: AcceptanceReceipt::default(),
            result_ref: req.in_reply_to.clone(),
            kind: req.kind.clone(),
            status: req.status.clone(),
            source_chat_session_id: req.source_chat_session_id.clone(),
            answered_at: String::new(),
            last_activity_at: String::new(),
            has_human: req.has_human,
            // ADR-139 P0: reverse lookup for chat-append close — must survive
            // even when `message_id` is a panel composite or per-target uuid.
            chat_row_id: req.chat_row_id.clone(),
        })
        .map_err(|e| DeliveryError::MailboxFailed(e.to_string()))?;
    }

    let result = deliver_inner(ctx, req, wake_deadline).await;
    // A mailbox write failure after a successful publish must not
    // flip the delivery verdict — the message IS delivered.
    if result.is_ok()
        && let Some(mb) = ctx.mailbox
        && let Err(e) = mb.mark_delivered(&req.message_id)
    {
        tracing::warn!(error = %e, message_id = %req.message_id, "mailbox mark_delivered failed");
    }
    result
}

/// The wire payload for one delivery, as a pure function of the request.
///
/// Split out because the two Chat facts a delivery carries are the part that
/// must never be confused, and a test that reads them side by side should not
/// need a broker to do it:
///
/// - `source_chat_session_id` on the **envelope** is the surface the receiver's
///   turn was GRANTED — what the Runtime stamps as the new session's Chat
///   binding and what its reference rows and cards are written into;
/// - `source_chat_session_id` on the **mailbox entry** is the conversation's
///   ORIGIN — the reply address, the surface the initiator reports into, and
///   where the sweeper raises its alert.
///
/// They differ on exactly one shape, and it is the common one: a peer request
/// forwarded out of a 1:1 Chat. Granting the responder the origin there made
/// the responder's own turn perform a write the Chat store refuses
/// (non-participant), inside `open_round`, after its session existed — the
/// 2026-11-07 defect. Withholding is what keeps design 27 §5.4.5 R2's
/// "a peer request is a private channel between two agents" true on the wire.
fn intent_payload(req: &DeliveryRequest) -> acowork_core::mqtt_proto::Intent {
    acowork_core::mqtt_proto::Intent {
        from: req.from_instance.clone(),
        action: req.action.clone(),
        params_json: req.params_json.clone(),
        message_id: req.message_id.clone(),
        conversation_id: req.conversation_id.clone(),
        source_agent_session_id: req.from_session_id.clone(),
        source_chat_session_id: req.chat_grant.surface.clone().unwrap_or_default(),
        repo: req.repo.clone(),
        session_config_json: req.session_config_json.clone(),
        kind: req.kind.clone(),
        in_reply_to: req.in_reply_to.clone(),
        status: req.status.clone(),
        // The receiver's answerability fact travels with the surface it was
        // granted, never with the origin: this is what the Runtime's
        // availability gate reads to decide whether the turn may offer
        // `ask_user_question` at all. The origin's own human presence is a
        // different fact and it lives in the mailbox entry, so the initiator's
        // receipt turn can still ask the human after a responder's turn was
        // told there was no one to ask.
        has_human_participant: req.chat_grant.has_human,
        chat_attachment_ids: req.chat_attachment_ids.clone(),
        chat_row_id: req.chat_row_id.clone(),
        interrupt: req.interrupt,
        aware_users: req.aware_users.clone(),
    }
}

async fn deliver_inner(
    ctx: &DeliveryContext<'_>,
    req: &DeliveryRequest,
    wake_deadline: Duration,
) -> Result<(), DeliveryError> {
    // 1. Resolve the instance against the install table (ADR-073: the
    //    package agent_id never addresses a runtime on the wire).
    let (instance_id, package_id, node_id) = {
        let gw: tokio::sync::RwLockReadGuard<'_, GatewayState> = ctx.state.read().await;
        let inst = gw
            .resolve_installed_key(&req.target_instance)
            .ok_or_else(|| DeliveryError::TargetNotInstalled(req.target_instance.clone()))?;
        let info = gw
            .installed(&inst)
            .ok_or_else(|| DeliveryError::TargetNotInstalled(inst.clone()))?;
        (inst, info.agent_id.clone(), info.node_id.clone())
    };

    // 2. Liveness = retained AgentStatus (ADR-085). The registry key is
    //    the canonical instance id; `resolve_installed_key` may map an
    //    alias, so re-check online under the canonical id.
    let online = {
        let reg = ctx.registry.read().await;
        reg.is_online(&instance_id)
    };

    // 3. Offline → start on the hosting node, then wait for the flip.
    if !online {
        if node_id == "local" {
            // ADR-075 D6 / ADR-077 §3.4: "local" is the bookkeeping
            // sentinel for "host node not yet known" — there is no node
            // to ask for a start.
            return Err(DeliveryError::NoHostingNode(instance_id));
        }
        let node_control = ctx.node_control.ok_or(DeliveryError::NoControlPlane)?;
        let event = node_control
            .start_agent(&node_id, &instance_id, &package_id, false)
            .await
            .map_err(|e| DeliveryError::SpawnFailed(e.to_string()))?;
        NodeControlClient::check_reply(&instance_id, &event)
            .map_err(|e| DeliveryError::SpawnFailed(e.to_string()))?;

        wait_online(ctx.registry, &instance_id, wake_deadline).await?;
    }

    // 4. Publish. The control topic and the ControlCommand both carry
    //    the INSTANCE identity.
    let intent = intent_payload(req);
    let command = mqtt_proto::ControlCommand {
        instance_id: instance_id.clone(),
        command: Some(Command::Intent(intent)),
    };
    let mqtt = ctx.mqtt.ok_or(DeliveryError::NoPublisher)?;
    mqtt.publish_control_command(&instance_id, command)
        .await
        .map_err(|e| DeliveryError::PublishFailed(e.to_string()))?;

    tracing::info!(
        instance = %instance_id,
        action = %req.action,
        message_id = %req.message_id,
        "Intent delivered via wake-then-deliver"
    );
    Ok(())
}

/// Wait until the retained `AgentStatus` for `instance_id` flips online,
/// up to `deadline`. Exposed for tests: this is the D2 race window.
async fn wait_online(
    registry: &SharedAgentRegistry,
    instance_id: &str,
    deadline: Duration,
) -> Result<(), DeliveryError> {
    let start = Instant::now();
    loop {
        {
            let reg = registry.read().await;
            if reg.is_online(instance_id) {
                return Ok(());
            }
        }
        if start.elapsed() >= deadline {
            return Err(DeliveryError::WakeTimeout {
                instance_id: instance_id.to_string(),
                timeout: deadline,
            });
        }
        tokio::time::sleep(ONLINE_POLL_INTERVAL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::state::{AgentInfo, GatewayState};
    use crate::mqtt::agent_registry::AgentRegistry;
    use acowork_core::mqtt_proto::{AgentStatus, DataEnvelope, data_envelope};
    use prost::Message as _;
    use std::sync::Arc;

    const INST: &str = "22222222-2222-4222-8222-222222222222";

    fn agent_info(instance: &str, node: &str) -> AgentInfo {
        let manifest = acowork_core::AgentManifest::from_toml(
            "agent_id = \"com.test.target\"\nversion = \"1\"\nname = \"t\"\ndescription = \"t\"\nauthor = \"t\"\nruntime_version = \"0.1.0\"",
        )
        .expect("minimal test manifest");
        AgentInfo {
            instance_id: instance.into(),
            agent_id: "com.test.target".into(),
            version: "1".into(),
            name: "t".into(),
            install_path: String::new(),
            manifest,
            node_id: node.into(),
        }
    }

    fn status_envelope(instance: &str, online: bool) -> Vec<u8> {
        let env = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::AgentStatus(AgentStatus {
                instance_id: instance.into(),
                agent_id: "com.test.target".into(),
                node_id: "node-1".into(),
                online,
                ..Default::default()
            })),
        };
        env.encode_to_vec()
    }

    fn req(target: &str) -> DeliveryRequest {
        DeliveryRequest {
            aware_users: Vec::new(),
            message_id: "m-1".into(),
            conversation_id: String::new(),
            from_instance: "cron:test".into(),
            from_session_id: String::new(),
            target_instance: target.into(),
            action: "a".into(),
            params_json: "{}".into(),
            repo: String::new(),
            session_config_json: String::new(),
            source_chat_session_id: String::new(),
            chat_grant: ChatGrant::default(),
            kind: "request".into(),
            in_reply_to: String::new(),
            status: String::new(),
            has_human: None,
            chat_attachment_ids: Vec::new(),
            chat_row_id: String::new(),
            interrupt: None,
        }
    }

    #[tokio::test]
    async fn unknown_target_is_rejected_not_dropped() {
        let state: SharedState = Arc::new(tokio::sync::RwLock::new(GatewayState::new("/tmp")));
        let registry = crate::mqtt::agent_registry::new_shared_registry();
        // Resolution fails before the publisher is touched, so `mqtt:
        // None` is enough to exercise the error path.
        let mb = IntentMailbox::in_memory();
        let ctx = DeliveryContext {
            state: &state,
            registry: &registry,
            node_control: None,
            mqtt: None,
            mailbox: Some(&mb),
        };
        let err = wake_and_deliver(&ctx, &req("no-such-instance"), Duration::from_millis(50))
            .await
            .unwrap_err();
        assert_eq!(err.code(), "target_not_found");
        // D3: the failed attempt is still an observable fact.
        assert!(mb.get("m-1").is_some());
        assert!(!mb.get("m-1").unwrap().delivered());
    }

    #[tokio::test]
    async fn offline_local_sentinel_target_reports_no_hosting_node() {
        let mut gw = GatewayState::new("/tmp");
        gw.add_installed(agent_info(INST, "local"));
        let state: SharedState = Arc::new(tokio::sync::RwLock::new(gw));
        let registry = crate::mqtt::agent_registry::new_shared_registry();
        let ctx = DeliveryContext {
            state: &state,
            registry: &registry,
            node_control: None,
            mqtt: None,
            mailbox: None,
        };
        let err = wake_and_deliver(&ctx, &req(INST), Duration::from_millis(50))
            .await
            .unwrap_err();
        assert_eq!(err.code(), "delivery_unavailable");
        assert!(matches!(err, DeliveryError::NoHostingNode(_)));
    }

    #[tokio::test]
    async fn wait_online_flips_when_status_arrives() {
        // D2 core: spawn reply alone is NOT the online fact — the wait
        // must key on the retained AgentStatus flip.
        let registry = crate::mqtt::agent_registry::new_shared_registry();
        let reg2 = registry.clone();
        let topic = format!("acowork/agents/{INST}/status");
        let online = status_envelope(INST, true);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            reg2.write().await.update_from_mqtt(&topic, &online);
        });
        wait_online(&registry, INST, Duration::from_secs(2))
            .await
            .expect("status flip must satisfy the wait");
    }

    #[tokio::test]
    async fn wait_online_times_out_without_flip() {
        let registry: SharedAgentRegistry =
            Arc::new(tokio::sync::RwLock::new(AgentRegistry::new()));
        let err = wait_online(&registry, INST, Duration::from_millis(100))
            .await
            .unwrap_err();
        assert!(matches!(err, DeliveryError::WakeTimeout { .. }));
    }

    /// The 2026-11-07 defect, pinned at the wire. A peer request forwarded out
    /// of a 1:1 Chat grants the responder NO surface: the responder is not a
    /// participant of that Chat (a 1:1 Chat has exactly one agent), so the
    /// envelope must not name it — naming it made the responder's own turn
    /// write its reference row into a Chat that refuses the write, inside
    /// `open_round`, after its session already existed.
    #[test]
    fn a_withheld_surface_reaches_the_receiver_as_no_chat_at_all() {
        let mut r = req(INST);
        r.source_chat_session_id = "chat-nicholas-sse".into();
        r.chat_grant = ChatGrant {
            surface: None,
            has_human: Some(false),
        };
        let env = intent_payload(&r);
        assert_eq!(
            env.source_chat_session_id, "",
            "a responder that was granted no surface must not be handed the \
             initiator's Chat as if it had one"
        );
        assert_eq!(
            env.has_human_participant,
            Some(false),
            "no surface means no human reachable through it — a turn told \
             otherwise parks on a card it can never write"
        );
    }

    /// The other half: when the responder IS in the Chat (a group `@`, an
    /// ensured agent-agent pair), it keeps both the surface and the origin's
    /// answerability fact — nothing about the working case changes.
    #[test]
    fn a_granted_surface_travels_with_its_own_answerability_fact() {
        let mut r = req(INST);
        r.source_chat_session_id = "chat-project-group".into();
        r.has_human = Some(true);
        r.chat_grant = ChatGrant {
            surface: Some("chat-project-group".into()),
            has_human: Some(true),
        };
        let env = intent_payload(&r);
        assert_eq!(env.source_chat_session_id, "chat-project-group");
        assert_eq!(env.has_human_participant, Some(true));
    }

    /// The two Chat facts must not collapse into one another. The ORIGIN owns
    /// the mailbox entry — it is the reply address, the surface the initiator
    /// reports into, and where the sweeper alerts — while the receiver's
    /// envelope carries only what it was granted. Losing the origin would make
    /// the initiator's receipt turn silent in its own Chat; keeping it on the
    /// envelope is the defect above.
    #[tokio::test]
    async fn the_origin_stays_in_the_mailbox_when_the_surface_is_withheld() {
        let mut gw = GatewayState::new("/tmp");
        gw.add_installed(agent_info(INST, "node-1"));
        let state: SharedState = Arc::new(tokio::sync::RwLock::new(gw));
        let registry = crate::mqtt::agent_registry::new_shared_registry();
        let online = status_envelope(INST, true);
        registry
            .write()
            .await
            .update_from_mqtt(&format!("acowork/agents/{INST}/status"), &online);
        let mb = IntentMailbox::in_memory();
        let ctx = DeliveryContext {
            state: &state,
            registry: &registry,
            node_control: None,
            // Publish fails after the record — the assertion is about what the
            // record kept, and it must survive a delivery that never landed.
            mqtt: None,
            mailbox: Some(&mb),
        };
        let mut r = req(INST);
        r.source_chat_session_id = "chat-nicholas-sse".into();
        r.has_human = Some(true);
        r.chat_grant = ChatGrant {
            surface: None,
            has_human: Some(false),
        };
        let err = wake_and_deliver(&ctx, &r, Duration::from_millis(50))
            .await
            .unwrap_err();
        assert_eq!(err.code(), "delivery_unavailable");
        let entry = mb.get("m-1").expect("the delivery fact is recorded");
        assert_eq!(
            entry.source_chat_session_id, "chat-nicholas-sse",
            "the conversation's origin is not the responder's surface, but it \
             is still where the reply belongs"
        );
        assert_eq!(
            entry.has_human,
            Some(true),
            "the origin keeps its own human-presence fact: the initiator's \
             receipt turn reads it through the mailbox to ask the human"
        );
    }
}
