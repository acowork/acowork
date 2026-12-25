//! ConversationSession lifecycle, config/state change events, and usage.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use tokio::sync::mpsc;
use tokio::sync::oneshot;

use acowork_core::protocol::{ContextUsageSection, ModelCostInfo};
use acowork_core::providers::traits::UsageInfo;
use acowork_core::session_meta::{
    model_usage_key, ModelUsageEntry, SessionMeta, SessionPerf, SessionTokens, SessionToolPolicy,
    SessionVisibility, TitleSource,
};

use crate::middleware::domain::agent::session_state::TodoItem;
use crate::model::error::Result;

use super::entry::{
    seed_record_tracker, AppendedRow, CompactionEventMeta, ConversationEntry, RecordIdentity,
    RecordTracker, CONVERSATION_FORMAT_VERSION, ENTRY_KIND_COMPACTION, META_KEY_INTERNAL,
};
use super::log_index::{calibrate_open, log_index_for, reset_log_index};
use super::meta::{prune_excess_sessions, read_session_meta, write_session_meta};
use super::writer::{ConversationWriter, WriterCommand};

/// Initial configuration for creating a new `ConversationSession`.
///
/// Replaces a long positional parameter list with named fields, making call
/// sites self-documenting and trivial to extend.
pub struct SessionConfig {
    pub agent_id: String,
    pub workspace_id: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
}

/// Manages a single conversation session's JSONL file.
///
/// `ConversationSession` is `Send + Sync` so it can be held by `AgentLoop`
/// in async contexts.
pub struct ConversationSession {
    session_id: String,
    agent_id: String,
    created_at: String,
    /// Currently persisted title, for deduplicating title writes and
    /// serving the `title()` getter without disk I/O.
    ///
    /// Two writers own this one string, and they are not symmetric:
    /// [`Self::set_generated_title`] (the Runtime's automatic title call)
    /// must never replace what [`Self::set_user_title`] (a human rename)
    /// wrote. [`Self::title_source`] is the fact that keeps them apart, and
    /// it is persisted, so the rule survives a restart.
    current_title: std::sync::Mutex<Option<String>>,
    /// Who authored [`Self::current_title`], mirrored from
    /// `SessionMeta::title_source`. `None` = absent on disk = generated
    /// (every row written before that column existed was auto-titled).
    ///
    /// This is the gate the automatic title path asks before writing: a
    /// session a human renamed is closed to it forever, not just until the
    /// next turn's checkpoint.
    title_source: std::sync::Mutex<Option<TitleSource>>,
    /// Per-session workspace selection, persisted in meta file.
    /// `None` or `"__agent_home__"` means the agent's home directory.
    /// Wrapped in Mutex for interior mutability so that both file persistence
    /// and in-memory state are updated atomically on the API side.
    workspace_id: std::sync::Mutex<Option<String>>,
    /// Per-session model selection (ADR-012).
    model: std::sync::Mutex<Option<String>>,
    /// Per-session provider selection (ADR-012).
    provider: std::sync::Mutex<Option<String>>,
    /// Per-session account selection (multi-account, ADR-012): which of the
    /// provider's accounts (API keys) this session uses. Persisted in the meta
    /// file; `None` = provider's first account.
    account_id: std::sync::Mutex<Option<String>>,
    /// Per-session reasoning effort override, persisted in meta file.
    reasoning_effort: std::sync::Mutex<Option<String>>,
    /// Per-session temperature override, persisted in meta file.
    temperature: std::sync::Mutex<Option<f32>>,
    /// Per-session context window override (ADR-074), persisted in meta
    /// file. `None` = no override (inherit the per-agent chain).
    context_window: std::sync::Mutex<Option<u64>>,
    /// Per-session shell approval threshold override, persisted in the meta
    /// file. `None` = no override (inherit the agent-level threshold).
    shell_approval_threshold: std::sync::Mutex<Option<String>>,
    /// ADR-076 §决策 4: owner of this session, mirrored from
    /// `SessionMeta.initiator`. Immutable after creation — the only writer
    /// is [`Self::set_initiator`], called by the creation path once.
    initiator: std::sync::Mutex<Option<String>>,
    /// ADR-076 §决策 4: read visibility, mirrored from
    /// `SessionMeta.visibility`. `None` = public (the default).
    visibility: std::sync::Mutex<Option<SessionVisibility>>,
    /// Design 27 §8.2: Chat session binding, mirrored from
    /// `SessionMeta.chat_session_id`. Stamped with `Members` visibility
    /// when a session is created from a `chat:` routing key.
    chat_session_id: std::sync::Mutex<Option<String>>,
    /// ADR-076 §决策 4 (rev.): human accounts with read-only awareness of
    /// this session, mirrored from `SessionMeta.aware_users`. Written once
    /// by the creation path (the Gateway-resolved seed carried on the
    /// Intent wire); never re-assigned. Empty for human-origin sessions.
    aware_users: std::sync::Mutex<Vec<String>>,
    /// Plan D2: human accounts that may **steer** this session — append turns
    /// and re-point the run at a usable model without owning it, mirrored from
    /// `SessionMeta.interveners`.
    ///
    /// A separate slot from `aware_users` although both are seeded from the
    /// same Gateway roster today: the two are different *tiers*, not different
    /// memberships, and collapsing them would let a future aware-but-read-only
    /// grant silently buy write access. Written once, like the awareness list.
    interveners: std::sync::Mutex<Vec<String>>,
    /// ADR-060: todo snapshot mirror (Block C source).
    ///
    /// The single persistence owner is [`ConversationSession`] — the
    /// runtime-side `SessionState.todos` mirrors into this via
    /// [`Self::set_todos`]; no double-writer.
    todos: std::sync::Mutex<Option<Vec<TodoItem>>>,
    /// Per-session tool narrowing, mirrored from `SessionMeta.tool_policy`.
    ///
    /// `None` = inherit the agent-level tool configuration. Owned by
    /// [`Self::set_tool_policy`] (the single persistence writer), and read by
    /// the session-open path and the tool-policy endpoint to compose the
    /// session's effective tool set. Must live here and not only in the
    /// store: [`Self::write_meta`] persists the whole row from memory, so a
    /// field the in-memory struct does not carry would be erased by the
    /// next unrelated meta write.
    tool_policy: std::sync::Mutex<Option<SessionToolPolicy>>,
    /// ADR-027: snapshot + cumulative token counts (raw Provider values).
    /// `None` means no LLM call has been recorded yet.
    tokens: std::sync::Mutex<Option<SessionTokens>>,
    /// Per-model usage breakdown, attributed per LLM call by provider/model.
    /// Mirrors `SessionMeta.model_usage`; folded by
    /// [`Self::apply_model_usage`] alongside [`Self::apply_llm_usage`]
    /// (same zero-skip gate, so Σ detail entries == the `tokens` totals).
    /// The store diffs the persisted map against the previous row inside the
    /// upsert transaction to maintain the agent-level `token_stats` table.
    /// `None` = no attributed call yet.
    model_usage: std::sync::Mutex<Option<std::collections::BTreeMap<String, ModelUsageEntry>>>,
    /// Per-session lifetime LLM-call counter, mirrored from
    /// `SessionMeta.llm_call_counter`. The single mutation owner is
    /// [`Self::bump_llm_call_counter`] (mirroring `accumulate_llm_usage`
    /// for tokens); `None` means no LLM call has been recorded yet.
    llm_call_counter: std::sync::Mutex<Option<u32>>,
    /// Session-level LLM speed / responsiveness accumulators, mirrored from
    /// `SessionMeta.perf`. The single mutation owner is
    /// [`Self::record_llm_round`] (via [`Self::apply_llm_perf`]); `None`
    /// means no call has produced a measurement yet.
    perf: std::sync::Mutex<Option<SessionPerf>>,
    /// Last calibrated session chars/token ratio, mirrored from
    /// `SessionMeta.model_ratio`. Written by [`Self::set_model_ratio`]
    /// after each reliable usage calibration.
    model_ratio: std::sync::Mutex<Option<f64>>,
    /// Running message count, incremented on every `append_message`.
    message_count: AtomicU64,
    /// The record (block) each appended row belongs to, folded in append order
    /// — the live half of [`RecordIdentity`].
    ///
    /// Append order IS log order: the writer is the log's only appender and
    /// consumes this session's channel FIFO (ADR-092), so a row's identity is
    /// decided here, synchronously, and the row reaches the file in the same
    /// sequence. Seeded from the log tail on `resume` so a run interrupted by a
    /// restart keeps its identity.
    ///
    /// `Arc`-shared across clones, like `active_round`: two clones that append
    /// must fold their rows into ONE tracker, or each would decide separately
    /// where a block begins. (A per-clone snapshot would be worse than useless
    /// here — it would silently hand out the id of a run the other clone
    /// closed.)
    records: Arc<Mutex<RecordTracker>>,
    /// Last time the meta file was written from `append_message`.
    /// Guards against excessive I/O from rapid `append_message` calls.
    last_meta_write: std::sync::Mutex<Instant>,
    sender: mpsc::UnboundedSender<WriterCommand>,
    /// Path to the JSONL file (for session-level distillation on close).
    session_file_path: PathBuf,
    /// Path to the conversations directory (for meta file writes).
    conversations_dir: PathBuf,
    /// ADR-106 D4: path of this session's round side table (`{sid}.jsonl.rounds`).
    rounds_path: PathBuf,
    /// ADR-106 D2: the round new writes are stamped with.
    ///
    /// Set by [`Self::begin_round`] at the turn boundary, cleared by
    /// [`Self::end_round`]. `None` between turns — entries written outside a turn
    /// (session-init rows, injected todo rounds, compaction markers) carry no
    /// stamp and therefore belong to no round, which is exactly what D2 requires.
    round_stamp: std::sync::Mutex<Option<String>>,
    /// ADR-106 D4: the writer's live view of the round being appended. Shared
    /// handle — the writer owns the coordinates, readers only observe them.
    active_round: Arc<Mutex<crate::middleware::domain::conversation::rounds::ActiveRound>>,
    /// Channel for emitting config-change notifications.
    ///
    /// Config mutators send a `ConfigChange` snapshot through this channel
    /// after `write_meta()`. The relay publishes immediately (no throttle)
    /// to the retained `sessions/{sid}/config` MQTT topic.
    config_change_tx: mpsc::UnboundedSender<ConfigChange>,
    /// Channel for emitting state-change notifications.
    ///
    /// State mutators (message_count, tokens) and `emit_session_state()`
    /// send a `StateChange` snapshot through this channel. The relay
    /// coalesces behind a 3 s cooldown and publishes to the retained
    /// `sessions/{sid}/state` MQTT topic.
    state_change_tx: mpsc::UnboundedSender<StateChange>,
    /// ADR-047: monotonic config version counter.
    ///
    /// Incremented every time `apply_config()` mutates a config field.
    /// `SessionTask` polls this at turn boundaries to detect config
    /// changes that occurred during the previous inference turn and
    /// applies deferred LLM-side effects.
    config_version: AtomicU64,
    /// Cached runtime-only fields sourced from `SessionRuntimeSnapshot`
    /// via `update_runtime_state_cache()`. `ConversationSession` does not
    /// own `SessionRuntimeSnapshot` (it lives on `SessionState`), so
    /// these are cached here whenever `emit_session_state()` runs.
    /// `build_session_state_snapshot()` reads them to produce a complete
    /// `SessionState` proto.
    last_status: std::sync::Mutex<String>,
    last_ratio: std::sync::Mutex<f64>,
    last_context_usage: std::sync::Mutex<String>,
    /// Inbound intents routed into this session while it was busy, kept as the
    /// source of truth for the execution pending-queue projection (ADR-099,
    /// design 27 §5.5.5). Recorded by the routing path on enqueue and cleared
    /// by `SessionTask` when the intent is dequeued to start a turn; projected
    /// into the retained `SessionState` snapshot by
    /// [`Self::build_session_state_snapshot`]. Empty for an idle session.
    pending_intents: std::sync::Mutex<Vec<crate::middleware::domain::agent::session_state::PendingIntent>>,
    /// ADR-126: agent-wide shell job registry — projected into
    /// `SessionState.background_shell_jobs` for the Desktop Pending Jobs strip.
    shell_jobs: std::sync::Mutex<Option<std::sync::Arc<crate::middleware::domain::tools::shell_jobs::ShellJobManager>>>,
    /// ADR-067: per-section byte sizes from the most recent LLM call.
    ///
    /// Cached as the typed `Vec<ContextUsageSection>` directly — no JSON
    /// round-trip — so [`Self::last_context_usage_sections`] can hand the
    /// list straight to `emit_session_state` for merging into the
    /// persisted-token-derived `ContextUsageInfo`. `None` until the first
    /// LLM call populates it via [`Self::cache_context_usage_sections`].
    last_context_usage_sections: std::sync::Mutex<Option<Vec<ContextUsageSection>>>,
    /// ADR-024: absolute byte offset of the most recent compaction marker
    /// in the JSONL. Shared with `ConversationWriter` (the writer updates
    /// it synchronously on every compaction write via
    /// `WriterCommand::AppendCompactionEntry`). `build_meta` reads it for
    /// persistence to `meta.json`. On `resume()` this is initialized from
    /// `meta.last_compaction_offset` so the next restore can use O(1)
    /// offset skip instead of falling back to the O(N) rposition scan.
    last_compaction_offset: Arc<std::sync::Mutex<Option<u64>>>,
    /// `true` only on the instance that owns this session's meta row.
    ///
    /// [`Clone`] hands out read-only snapshots — the config/state relays keep
    /// one alive purely so the notification channels do not close early. A
    /// snapshot's state is frozen at clone time, so letting [`Drop`] persist
    /// from it would overwrite the row with that stale snapshot (no title, no
    /// message count, no tokens) the moment the relay exits, which is *after*
    /// the owning instance's own drop write. Only the owner persists.
    meta_owner: bool,
}

impl std::fmt::Debug for ConversationSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConversationSession")
            .field("session_id", &self.session_id)
            .field("agent_id", &self.agent_id)
            .field("config_version", &self.config_version)
            .finish()
    }
}

/// Config-change notification carrying the full proto snapshot.
///
/// ADR-043: replaces the config portion of the deleted `MetaChangeKind`.
/// Always published immediately by the relay (no throttle) - config
/// changes are low-frequency user actions.
#[derive(Debug, Clone)]
pub struct ConfigChange {
    /// The snapshot built by the mutator on the ORIGINAL ConversationSession.
    pub snapshot: acowork_core::mqtt_proto::SessionConfig,
}

/// State-change notification carrying the full proto snapshot.
///
/// ADR-043: replaces the runtime portion of the deleted `MetaChangeKind`
/// and the deleted `ChunkEvent::SessionStateChanged`. Coalesced by the
/// relay behind a 3 s cooldown - state changes are high-frequency
/// telemetry (message_count, tokens, status).
#[derive(Debug, Clone)]
pub struct StateChange {
    /// The snapshot built by the mutator on the ORIGINAL ConversationSession.
    pub snapshot: acowork_core::mqtt_proto::SessionState,
}

/// Per-call attribution for the per-model usage detail (`SessionMeta.model_usage`).
///
/// Folded into the in-memory detail map by [`ConversationSession::apply_model_usage`]
/// on every persisting usage call; `SqliteSessionMetaStore` then diffs the
/// persisted map against the row's previous value inside the upsert
/// transaction to maintain the agent-level `token_stats` aggregate.
/// Missing segments fold to `"unknown"` via [`model_usage_key`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ModelUsageAttribution<'a> {
    /// Provider id this call went to (`None` → `"unknown"`).
    pub provider_id: Option<&'a str>,
    /// Model id that served this call (`None` → `"unknown"`).
    pub model_id: Option<&'a str>,
    /// Estimated cost of this call in USD (`None` = price unknown —
    /// folds as "no cost known", never as free).
    pub cost_delta: Option<f64>,
}

/// Estimate one LLM call's cost from the model's price table and raw usage.
///
/// Cache tokens are deliberately NOT billed: `ModelCostInfo` only carries
/// input/output per-million prices (no cache unit prices exist), so cache
/// read/write contribute nothing to the estimate. Returns `None` when any
/// price is missing — "宁可 miss 也不估计".
pub fn estimate_call_cost(cost: Option<&ModelCostInfo>, usage: &UsageInfo) -> Option<f64> {
    let cost = cost?;
    let input = cost.input_per_million?;
    let output = cost.output_per_million?;
    // Mirror the ADR-027 zero-skip gate from `apply_llm_usage`: a provider
    // fallback reporting `prompt_tokens == 0` did not bill input either.
    let billed_input = if usage.prompt_tokens > 0 {
        usage.prompt_tokens
    } else {
        0
    };
    Some(
        billed_input as f64 / 1_000_000.0 * input
            + usage.completion_tokens as f64 / 1_000_000.0 * output,
    )
}

/// Minimum interval between meta file writes triggered by `append_message`.
///
/// Metadata-only mutations (title, model, provider, workspace) always write
/// immediately.  Only the high-frequency `append_message` path respects this
/// cooldown, capping meta write I/O regardless of conversation speed.
const META_WRITE_COOLDOWN_MS: u64 = 3000;

impl ConversationSession {
    /// Build a complete `SessionMeta` from the current in-memory state.
    /// Package-visible so `conversation::tests` can assert meta fields after
    /// the session module split (same crate, used to be same-module private).
    pub(crate) fn build_meta(&self) -> SessionMeta {
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let tokens = self.tokens.lock().ok().and_then(|t| t.clone());
        let llm_call_counter = self.llm_call_counter.lock().ok().and_then(|c| *c);
        // ADR-024: read the absolute byte offset of the most recent
        // compaction marker from the shared Arc. The writer updates this
        // synchronously via `WriterCommand::AppendCompactionEntry`, so the
        // value is fresh as long as compaction writes are awaited
        // (see `append_compaction_event`).
        let last_compaction_offset = self.last_compaction_offset.lock().ok().and_then(|g| *g);
        SessionMeta {
            interveners: self
                .interveners
                .lock()
                .ok()
                .map(|i| i.clone())
                .unwrap_or_default(),
            version: CONVERSATION_FORMAT_VERSION,
            session_id: self.session_id.clone(),
            agent_id: self.agent_id.clone(),
            created_at: self.created_at.clone(),
            initiator: self.initiator.lock().ok().and_then(|u| u.clone()),
            visibility: self.visibility.lock().ok().and_then(|v| *v),
            chat_session_id: self.chat_session_id.lock().ok().and_then(|c| c.clone()),
            aware_users: self
                .aware_users
                .lock()
                .ok()
                .map(|a| a.clone())
                .unwrap_or_default(),
            title: self.current_title.lock().ok().and_then(|t| t.clone()),
            workspace_id: self.workspace_id.lock().ok().and_then(|w| w.clone()),
            model: self.model.lock().ok().and_then(|m| m.clone()),
            provider: self.provider.lock().ok().and_then(|p| p.clone()),
            account_id: self.account_id.lock().ok().and_then(|a| a.clone()),
            reasoning_effort: self.reasoning_effort.lock().ok().and_then(|r| r.clone()),
            temperature: self.temperature.lock().ok().and_then(|t| *t),
            context_window: self.context_window.lock().ok().and_then(|c| *c),
            shell_approval_threshold: self
                .shell_approval_threshold
                .lock()
                .ok()
                .and_then(|t| t.clone()),
            todos: self.todos.lock().ok().and_then(|t| t.clone()),
            tool_policy: self
                .tool_policy
                .lock()
                .ok()
                .and_then(|p| p.clone())
                .filter(|p| !p.is_empty()),
            message_count: self.message_count.load(Ordering::Relaxed),
            last_active_at: now,
            tokens,
            model_usage: self
                .model_usage
                .lock()
                .ok()
                .and_then(|m| m.clone())
                .filter(|m| !m.is_empty()),
            llm_call_counter,
            perf: self.perf.lock().ok().and_then(|p| p.clone()),
            model_ratio: self.model_ratio.lock().ok().and_then(|r| *r),
            last_compaction_offset,
            corrupted: false,
            title_source: self.title_source.lock().ok().and_then(|s| *s),
        }
    }

    /// Build a `SessionConfig` proto snapshot from the current in-memory state.
    ///
    /// ADR-043: carries only user-configurable fields (title, provider,
    /// model, reasoning_effort, temperature, workspace_id). Runtime
    /// telemetry is in `build_session_state_snapshot()`.
    ///
    /// Differs from the disk-side `SessionMeta` (built by `build_meta`) by:
    /// - flattening `Option<String>` to `""` for empty values
    /// - flattening `Option<f32>` (temperature) to `f32::NAN` for the
    ///   "no override" sentinel (prost encodes `float` without an Option;
    ///   NaN lets the client distinguish "missing" from "0.0")
    /// - dropping disk-only fields (version, created_at, last_compaction_offset,
    ///   corrupted)
    pub fn build_session_config_snapshot(
        &self,
        llm_availability: acowork_core::mqtt_proto::LlmAvailability,
    ) -> acowork_core::mqtt_proto::SessionConfig {
        let full = self.build_meta();
        acowork_core::mqtt_proto::SessionConfig {
            agent_id: full.agent_id,
            session_id: full.session_id,
            title: full.title.unwrap_or_default(),
            provider_id: full.provider.unwrap_or_default(),
            model_id: full.model.unwrap_or_default(),
            reasoning_effort: full.reasoning_effort.unwrap_or_default(),
            temperature: full.temperature.unwrap_or(f32::NAN),
            workspace_id: full.workspace_id.unwrap_or_default(),
            llm_availability: llm_availability as i32,
            context_window: full.context_window,
            account_id: full.account_id.unwrap_or_default(),
            // ponytail: `shell_approval_threshold` is deliberately absent — the
            // MQTT `SessionConfig` message has no such field, and the only
            // consumer so far (the composer `+` menu) reads the HTTP snapshot.
            // Ceiling: an MQTT subscriber cannot see the per-session approval
            // override. Upgrade path: add the field to the proto, then
            // `shell_approval_threshold: full.shell_approval_threshold.unwrap_or_default()`.
        }
    }

    /// Build a `SessionState` proto snapshot from the current in-memory state.
    ///
    /// ADR-043: carries only runtime telemetry (status, message_count,
    /// tokens, ratio, context_usage, updated_at). The runtime-only fields
    /// (status, ratio, context_usage) are read from the cached
    /// values updated by `update_runtime_state_cache()`.
    pub fn build_session_state_snapshot(&self) -> acowork_core::mqtt_proto::SessionState {
        let full = self.build_meta();
        let tokens = full.tokens.clone();
        let status = self
            .last_status
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();
        let ratio = self
            .last_ratio
            .lock()
            .map(|r| *r)
            .unwrap_or(crate::middleware::domain::token::counter::DEFAULT_RATIO);
        let context_usage = self
            .last_context_usage
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();
        acowork_core::mqtt_proto::SessionState {
            agent_id: full.agent_id,
            session_id: full.session_id,
            status,
            message_count: full.message_count,
            input_tokens: tokens.as_ref().map(|t| t.last_input).unwrap_or(0),
            output_tokens: tokens.as_ref().map(|t| t.last_output).unwrap_or(0),
            total_input_tokens: tokens.as_ref().map(|t| t.total_input).unwrap_or(0),
            total_output_tokens: tokens.as_ref().map(|t| t.total_output).unwrap_or(0),
            ratio,
            context_usage,
            updated_at: full.last_active_at,
            pending_intents: self
                .pending_intents()
                .into_iter()
                .map(|p| acowork_core::mqtt_proto::PendingIntent {
                    message_id: p.message_id,
                    from: p.from,
                    preview: p.preview,
                    from_chat: p.from_chat,
                })
                .collect(),
            background_shell_jobs: self
                .shell_jobs
                .lock()
                .ok()
                .and_then(|g| {
                    g.as_ref()
                        .map(|mgr| mgr.list_running_proto(self.session_id()))
                })
                .unwrap_or_default(),
        }
    }

    /// ADR-126: bind the agent shell-job registry and push SessionState when
    /// background jobs start/end (Desktop Pending Jobs strip).
    pub fn attach_shell_jobs(
        &self,
        jobs: std::sync::Arc<crate::middleware::domain::tools::shell_jobs::ShellJobManager>,
    ) {
        if let Ok(mut guard) = self.shell_jobs.lock() {
            *guard = Some(std::sync::Arc::clone(&jobs));
        }
        let sid = self.session_id().to_string();
        let conv = self.clone();
        jobs.register_session_ui(&sid, move || {
            conv.notify_state_change();
        });
    }

    /// Snapshot the current pending-intent queue (ADR-099, design 27 §5.5.5).
    pub fn pending_intents(&self) -> Vec<crate::middleware::domain::agent::session_state::PendingIntent> {
        self.pending_intents
            .lock()
            .ok()
            .map(|v| v.clone())
            .unwrap_or_default()
    }

    /// Record an intent routed into this session while it was busy. Dedups on
    /// `message_id` so a redelivered trigger never shows twice. Does not push
    /// the state change — the caller pairs it with
    /// [`Self::notify_state_change`] once.
    pub fn push_pending_intent(&self, intent: crate::middleware::domain::agent::session_state::PendingIntent) {
        if let Ok(mut q) = self.pending_intents.lock()
            && !q.iter().any(|p| p.message_id == intent.message_id)
        {
            q.push(intent);
        }
    }

    /// Drop a pending-intent row once the session dequeues it to start a turn.
    /// Removes by `message_id`; a no-op when the id is not queued (e.g. the
    /// intent reached an idle session and was never recorded).
    pub fn remove_pending_intent(&self, message_id: &str) {
        if let Ok(mut q) = self.pending_intents.lock() {
            let before = q.len();
            q.retain(|p| p.message_id != message_id);
            // Only worth a push if a row actually left the queue.
            if q.len() != before {
                drop(q);
                self.notify_state_change();
            }
        }
    }

    /// Cache runtime-only fields from `SessionRuntimeSnapshot`.
    ///
    /// Called by `AgentLoopSession::emit_session_state()` after it updates
    /// the `SessionRuntimeSnapshot`. This allows `build_session_state_snapshot()`
    /// to produce a complete `SessionState` proto without needing the caller
    /// to pass in the runtime fields.
    pub fn update_runtime_state_cache(&self, status: &str, ratio: f64, context_usage: &str) {
        if let Ok(mut s) = self.last_status.lock() {
            *s = status.to_string();
        }
        if let Ok(mut r) = self.last_ratio.lock() {
            *r = ratio;
        }
        if let Ok(mut c) = self.last_context_usage.lock() {
            *c = context_usage.to_string();
        }
    }

    /// Cache per-section byte sizes from the most recent LLM call.
    ///
    /// ADR-067: called by `process_llm_response_usage` right after it
    /// computes `sections`, so the sections survive into the retained
    /// `session_state` snapshot. [`Self::update_runtime_state_cache`] is
    /// called by `emit_session_state` with a persisted-token-derived
    /// `ContextUsageInfo` that has no `ContextBuilder` and therefore no
    /// `sections` — that path re-merges the sections cached here.
    ///
    /// Stores the typed `Vec<ContextUsageSection>` directly so callers can
    /// recover the sections without paying the JSON serialize/deserialize
    /// round-trip on every LLM call.
    pub fn cache_context_usage_sections(&self, sections: Vec<ContextUsageSection>) {
        if let Ok(mut c) = self.last_context_usage_sections.lock() {
            *c = Some(sections);
        }
    }

    /// Read the most recently cached per-section byte sizes.
    ///
    /// ADR-067: used by `emit_session_state` to merge sections into the
    /// persisted-token-derived `ContextUsageInfo`. Returns `None` until
    /// the first LLM call has populated the cache.
    pub fn last_context_usage_sections(&self) -> Option<Vec<ContextUsageSection>> {
        self.last_context_usage_sections
            .lock()
            .ok()
            .and_then(|s| s.clone())
    }

    /// Notify the config relay of a config field change.
    ///
    /// Builds a `SessionConfig` snapshot and sends it through
    /// `config_change_tx`. Called by config mutators after `write_meta()`.
    pub fn notify_config_change(&self) {
        let _ = self.config_change_tx.send(ConfigChange {
            snapshot: self.build_session_config_snapshot(
                acowork_core::mqtt_proto::LlmAvailability::Unspecified,
            ),
        });
    }

    /// Notify the state relay of a runtime state change.
    ///
    /// Builds a `SessionState` snapshot and sends it through
    /// `state_change_tx`. Called by state mutators (message_count, tokens)
    /// and by `emit_session_state()` (status, ratio, context_usage).
    pub fn notify_state_change(&self) {
        let _ = self.state_change_tx.send(StateChange {
            snapshot: self.build_session_state_snapshot(),
        });
    }

    /// Write the current in-memory state to the per-session meta file.
    ///
    /// Also updates `last_meta_write` timestamp for cooldown tracking.
    ///
    /// # Deleted-session guard
    ///
    /// If the session's JSONL file no longer exists, the session has been
    /// deleted (or pruned) and the meta file must NOT be re-created. Without
    /// this guard, a detached tail-distillation task holding the last
    /// `Arc<ConversationSession>` would re-write the meta file *after*
    /// `SessionManager::delete_session` removed it, leaving an orphaned meta
    /// entry that the next startup scan treats as the "latest" session —
    /// which then fails to resume because its JSONL is gone.
    /// Package-visible for `conversation::tests` (see [`Self::build_meta`]).
    pub(crate) fn write_meta(&self) {
        if !self.session_file_path.exists() {
            return;
        }
        let meta = self.build_meta();
        if let Err(e) = write_session_meta(&self.conversations_dir, &meta) {
            tracing::warn!(
                session_id = %self.session_id,
                error = %e,
                "Failed to write session meta file"
            );
        }
        if let Ok(mut last) = self.last_meta_write.lock() {
            *last = Instant::now();
        }
    }

    /// Create a new session with optional initial metadata.
    ///
    /// Creates a pure JSONL file (no metadata header — see ADR-024) and
    /// writes the initial session metadata through the active meta store
    /// (ADR-082 §4 step 3: SQLite).
    ///
    /// Returns `(session, meta_change_rx)` where `meta_change_rx` is the
    /// receiver side of the meta-change notification channel — the caller
    /// (typically the session_task) consumes it to forward
    /// `ChunkEvent::SessionMetaChanged` events to MQTT. If the caller does
    /// not need meta-change notifications, drop the receiver.
    pub fn new(
        work_dir: &Path,
        session_id: &str,
        config: SessionConfig,
        max_sessions: usize,
        committed_lines: Arc<AtomicUsize>,
    ) -> Result<(
        Self,
        mpsc::UnboundedReceiver<ConfigChange>,
        mpsc::UnboundedReceiver<StateChange>,
    )> {
        let conversations_dir = work_dir.join("conversations");
        std::fs::create_dir_all(&conversations_dir)?;

        let file_path = conversations_dir.join(format!("{}.jsonl", session_id));
        let file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(&file_path)?;

        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

        // ADR-024: shared `last_compaction_offset` between writer and
        // session. Brand-new session starts with `None` — no compaction
        // has occurred yet.
        let last_compaction_offset = Arc::new(std::sync::Mutex::new(None));

        // The truncate above emptied the file; drop any stale index a
        // previous holder of this path (e.g. an older session with the same
        // id) registered.
        reset_log_index(&file_path);
        let log = log_index_for(&file_path);

        // ADR-106 D4: a brand-new session starts a brand-new round index too — the
        // truncate above invalidated every coordinate a previous holder of this
        // path may have recorded, and a stale side table would project the wrong
        // lines.
        let rounds_path = crate::middleware::domain::conversation::rounds::rounds_path(&conversations_dir, session_id);
        let _ = std::fs::remove_file(&rounds_path);
        let active_round = Arc::new(Mutex::new(crate::middleware::domain::conversation::rounds::ActiveRound::default()));

        // ADR-024: no JSONL header — file starts at line 0.
        let (tx, rx) = mpsc::unbounded_channel::<WriterCommand>();
        let writer = ConversationWriter::new(
            file,
            rx,
            last_compaction_offset.clone(),
            committed_lines,
            file_path.clone(),
            log,
            rounds_path.clone(),
            Arc::clone(&active_round),
        );
        std::thread::spawn(move || writer.run());

        // Meta-change notification channel. The receiver is consumed by the
        // session_task's relay task (see `session_task.rs::spawn_meta_relay`).
        // We create it here so callers of `ConversationSession::new` can
        // extract it before handing ownership to the session_task.
        // Config + state change notification channels (ADR-043).
        // The receivers are consumed by the session_task's relay tasks
        // (see `subsystems.rs::spawn_config_change_relay` and
        // `spawn_state_change_relay`). We create them here so callers of
        // `ConversationSession::new` can extract them before handing
        // ownership to the session_task.
        let (config_tx, config_rx) = mpsc::unbounded_channel::<ConfigChange>();
        let (state_tx, state_rx) = mpsc::unbounded_channel::<StateChange>();

        let session = Self {
            session_id: session_id.to_string(),
            agent_id: config.agent_id,
            created_at: now.clone(),
            current_title: std::sync::Mutex::new(None),
            // A brand-new session has no title and no author yet; the
            // automatic path claims it on the first turn.
            title_source: std::sync::Mutex::new(None),
            workspace_id: std::sync::Mutex::new(config.workspace_id),
            model: std::sync::Mutex::new(config.model),
            provider: std::sync::Mutex::new(config.provider),
            account_id: std::sync::Mutex::new(None),
            reasoning_effort: std::sync::Mutex::new(None),
            temperature: std::sync::Mutex::new(None),
            context_window: std::sync::Mutex::new(None),
            shell_approval_threshold: std::sync::Mutex::new(None),
            todos: std::sync::Mutex::new(None),
            tool_policy: std::sync::Mutex::new(None),
            initiator: std::sync::Mutex::new(None),
            visibility: std::sync::Mutex::new(None),
            chat_session_id: std::sync::Mutex::new(None),
            aware_users: std::sync::Mutex::new(Vec::new()),
            interveners: std::sync::Mutex::new(Vec::new()),
            tokens: std::sync::Mutex::new(None),
            model_usage: std::sync::Mutex::new(None),
            llm_call_counter: std::sync::Mutex::new(None),
            perf: std::sync::Mutex::new(None),
            model_ratio: std::sync::Mutex::new(None),
            message_count: AtomicU64::new(0),
            records: Arc::new(Mutex::new(RecordTracker::new())),
            last_meta_write: std::sync::Mutex::new(Instant::now()),
            sender: tx,
            session_file_path: file_path,
            conversations_dir: conversations_dir.clone(),
            rounds_path,
            round_stamp: std::sync::Mutex::new(None),
            active_round,
            config_change_tx: config_tx,
            state_change_tx: state_tx,
            config_version: AtomicU64::new(0),
            last_status: std::sync::Mutex::new(String::new()),
            last_ratio: std::sync::Mutex::new(crate::middleware::domain::token::counter::DEFAULT_RATIO),
            last_context_usage: std::sync::Mutex::new(String::new()),
            pending_intents: std::sync::Mutex::new(Vec::new()),
            shell_jobs: std::sync::Mutex::new(None),
            last_context_usage_sections: std::sync::Mutex::new(None),
            last_compaction_offset,
            meta_owner: true,
        };

        // ADR-082 §4 step 3: write the initial meta row through the
        // active store (SQLite). Replaces the legacy per-session JSON file.
        session.write_meta();

        // Enforce max-sessions limit: prune the oldest sessions if the
        // limit now exceeds the configured threshold.
        if max_sessions > 0 {
            prune_excess_sessions(&conversations_dir, max_sessions);
        }

        Ok((session, config_rx, state_rx))
    }

    /// Resume an existing session.
    ///
    /// Opens the existing JSONL file in append mode, reads metadata from the
    /// active meta store (ADR-082 §4 step 3: SQLite), and starts the
    /// background writer thread.
    ///
    /// Returns `(session, meta_change_rx)` — see [`Self::new`] for the
    /// semantics of the meta-change receiver.
    pub fn resume(
        work_dir: &Path,
        session_id: &str,
        committed_lines: Arc<AtomicUsize>,
    ) -> Result<(
        Self,
        mpsc::UnboundedReceiver<ConfigChange>,
        mpsc::UnboundedReceiver<StateChange>,
    )> {
        let conversations_dir = work_dir.join("conversations");
        let file_path = conversations_dir.join(format!("{}.jsonl", session_id));

        // §9 open calibration: the one allowed full pass per session per
        // process — reconciles the log index, strips a legacy v1 header
        // line, and truncates an unterminated tail left by a crash. It
        // runs BEFORE the writer takes the file handle because on Windows
        // the header-strip rename cannot replace a file with open handles.
        //
        // Initialize committed_lines to the actual number of existing lines
        // in the JSONL file. Without this, the counter stays at 0 (the
        // value passed by callers like `SessionManager::open`), which causes
        // the delivery cursor (ADR-025) to be reset to {0, 0} during
        // full-load — and the first incremental poll re-delivers all
        // historical messages.
        // A calibration failure is a hard open error, not a silent 0: swallowing
        // it would (a) skip the crash-tail repair, letting the next append glue
        // onto a torn line, and (b) reset the ADR-025 delivery cursor to {0, 0},
        // redelivering all history on the first incremental poll. `resume`
        // already returns `Result`, so fail the open rather than mis-initialize.
        let existing_lines = calibrate_open(&file_path)?;
        committed_lines.store(existing_lines, Ordering::Relaxed);

        // ADR-106 D4: bring the round side table in line with the transcript we just
        // calibrated — rebuild it once if it is absent, and close any round a crash
        // left open. Runs while the log index is warm (the calibration above built
        // it) and before the writer starts appending, so a rebuilt coordinate can
        // never be stale by the time the first new entry lands.
        let rounds_path = crate::middleware::domain::conversation::rounds::rounds_path(&conversations_dir, session_id);
        crate::middleware::domain::conversation::rounds::repair_on_open(&rounds_path, &file_path);

        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&file_path)?;

        // ADR-024: read metadata from per-session meta file.
        let meta = read_session_meta(&conversations_dir, session_id).map_err(|e| {
            std::io::Error::new(e.kind(), format!("Failed to read session meta: {}", e))
        })?;

        // ADR-024: restore the absolute byte offset of the most recent
        // compaction marker from meta, so the next restore (or any code
        // path that reads `build_meta()` immediately) sees the persisted
        // value instead of starting from `None`.
        let last_compaction_offset = Arc::new(std::sync::Mutex::new(meta.last_compaction_offset));

        let active_round = Arc::new(Mutex::new(crate::middleware::domain::conversation::rounds::ActiveRound::default()));

        let (tx, rx) = mpsc::unbounded_channel::<WriterCommand>();
        let writer = ConversationWriter::new(
            file,
            rx,
            last_compaction_offset.clone(),
            committed_lines,
            file_path.clone(),
            log_index_for(&file_path),
            rounds_path.clone(),
            Arc::clone(&active_round),
        );
        std::thread::spawn(move || writer.run());

        let (config_tx, config_rx) = mpsc::unbounded_channel::<ConfigChange>();
        let (state_tx, state_rx) = mpsc::unbounded_channel::<StateChange>();

        // Seed the live record tracker from the log's tail: a session that
        // resumes with an explore run still open must report THAT run's
        // identity for the rows it appends next, or the surface would open a
        // second block for a run it already has.
        let records = seed_record_tracker(&file_path);

        Ok((
            Self {
                session_id: session_id.to_string(),
                agent_id: meta.agent_id,
                created_at: meta.created_at,
                current_title: std::sync::Mutex::new(meta.title.clone()),
                // Seed the author from disk: a session a human renamed keeps
                // that fact across the restart, so the automatic title call
                // cannot claim it back.
                title_source: std::sync::Mutex::new(meta.title_source),
                workspace_id: std::sync::Mutex::new(meta.workspace_id),
                model: std::sync::Mutex::new(meta.model),
                provider: std::sync::Mutex::new(meta.provider),
                account_id: std::sync::Mutex::new(meta.account_id),
                reasoning_effort: std::sync::Mutex::new(meta.reasoning_effort),
                temperature: std::sync::Mutex::new(meta.temperature),
                context_window: std::sync::Mutex::new(meta.context_window),
                shell_approval_threshold: std::sync::Mutex::new(
                    meta.shell_approval_threshold,
                ),
                todos: std::sync::Mutex::new(meta.todos),
                tool_policy: std::sync::Mutex::new(meta.tool_policy.clone()),
                initiator: std::sync::Mutex::new(meta.initiator),
                visibility: std::sync::Mutex::new(meta.visibility),
                chat_session_id: std::sync::Mutex::new(meta.chat_session_id.clone()),
                aware_users: std::sync::Mutex::new(meta.aware_users.clone()),
                interveners: std::sync::Mutex::new(meta.interveners.clone()),
                tokens: std::sync::Mutex::new(meta.tokens.clone()),
                model_usage: std::sync::Mutex::new(meta.model_usage.clone()),
                llm_call_counter: std::sync::Mutex::new(meta.llm_call_counter),
                perf: std::sync::Mutex::new(meta.perf.clone()),
                model_ratio: std::sync::Mutex::new(meta.model_ratio),
                message_count: AtomicU64::new(meta.message_count),
                records: Arc::new(Mutex::new(records)),
                last_meta_write: std::sync::Mutex::new(Instant::now()),
                sender: tx,
                session_file_path: file_path,
                conversations_dir,
                rounds_path,
                round_stamp: std::sync::Mutex::new(None),
                active_round,
                config_change_tx: config_tx,
                state_change_tx: state_tx,
                config_version: AtomicU64::new(0),
                last_status: std::sync::Mutex::new(String::new()),
                last_ratio: std::sync::Mutex::new(crate::middleware::domain::token::counter::DEFAULT_RATIO),
                last_context_usage: std::sync::Mutex::new(String::new()),
                pending_intents: std::sync::Mutex::new(Vec::new()),
                shell_jobs: std::sync::Mutex::new(None),
                last_context_usage_sections: std::sync::Mutex::new(None),
                last_compaction_offset,
                meta_owner: true,
            },
            config_rx,
            state_rx,
        ))
    }

    /// Append a message to the conversation.
    ///
    /// This is non-blocking: the message is sent via channel to the
    /// background writer thread.
    pub fn append_message(&self, role: &str, content: &str, metadata: Option<serde_json::Value>) {
        self.append_message_with_id(role, content, metadata, None);
    }

    /// Append an *internal* runtime message (e.g. the output-budget nudge).
    ///
    /// Stored in JSONL with `metadata.internal = true` so readers recognize it
    /// via [`ConversationEntry::is_internal`]. It is deliberately **not**
    /// broadcast over MQTT (only [`SessionCore::flush_streaming_line`] emits
    /// `ChunkEvent::RecordComplete`), so the live UI never sees it.
    pub fn append_internal_message(&self, role: &str, content: &str) {
        let mut meta = serde_json::Map::new();
        meta.insert(META_KEY_INTERNAL.to_string(), serde_json::Value::Bool(true));
        self.append_message(role, content, Some(serde_json::Value::Object(meta)));
    }

    /// Fold one row into the live record tracker and report its block identity.
    ///
    /// **The rule this function exists to keep:** every row that reaches the log
    /// goes through here, in append order, BEFORE it is handed to the writer.
    /// The tracker is an in-memory copy of a fact the log owns, and it stays
    /// honest only because both appending paths — [`Self::append_message_with_id`]
    /// and [`Self::append_compaction`] — call this, and because `WriterCommand`
    /// has no truncate/rewrite variant (the log is append-only). A new append
    /// path that skips this call would let the live stream disagree with the
    /// page projection about where a block ends, which is the defect class this
    /// whole mechanism removes. Route it through here instead.
    fn observe_record(&self, entry: &ConversationEntry) -> AppendedRow {
        let identity = match self.records.lock() {
            Ok(mut t) => t.observe(entry),
            // A poisoned tracker must not fail an append (the row is still
            // going to the log): degrade to "this row is its own closed record",
            // which is the page projection's value for a barrier row.
            Err(_) => RecordIdentity {
                block_id: entry.id.clone(),
                open: false,
            },
        };
        AppendedRow {
            identity,
            ts: entry.ts.clone(),
        }
    }

    /// Append a message with an explicit ID.
    ///
    /// When `id` is `Some`, the entry is stored with that ID instead of
    /// generating a new UUID. This is used for user messages where the
    /// frontend generates a deterministic ID (`msg-{uuid}`) and sends it
    /// via `message_id` — the backend stores it as-is so the frontend
    /// can deduplicate by ID when polling session messages.
    ///
    /// Returns the row's [`AppendedRow`]: its block identity and its own `ts` —
    /// the source of truth for where the row sits and which block it belongs to,
    /// so a live `record_complete` can carry both and a surface never has to
    /// reconstruct either from array positions or from its own clock. Callers
    /// that do not publish live (internal rows, user rows) may ignore it.
    pub fn append_message_with_id(
        &self,
        role: &str,
        content: &str,
        metadata: Option<serde_json::Value>,
        id: Option<String>,
    ) -> AppendedRow {
        let metadata = self.stamp_active_round(metadata);
        let entry = ConversationEntry {
            id: id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            ts: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            role: role.to_string(),
            content: content.to_string(),
            metadata,
            kind: None,
        };
        let record = self.observe_record(&entry);
        if let Err(e) = self.sender.send(WriterCommand::AppendEntry(entry)) {
            tracing::error!("Failed to send message to conversation writer: {}", e);
        }
        // Update message count and write meta so the frontend sees the latest
        // active-at timestamp without a directory scan.
        self.message_count.fetch_add(1, Ordering::Relaxed);
        // ADR-024: throttle meta writes on the high-frequency append path.
        // ADR-043: Always send a state change notification even when the meta
        // file write is skipped, so the relay always has the latest in-memory
        // snapshot. This ensures that a workspace_id / reasoning_effort /
        // temperature change made during streaming (via update_workspace_id /
        // update_reasoning_effort / update_temperature) is reflected in the
        // next MQTT publish even if the caller's write_meta() reset the
        // cooldown timer, without having to wait for the cooldown to fully
        // elapse.
        if let Ok(last) = self.last_meta_write.lock()
            && last.elapsed().as_millis() < META_WRITE_COOLDOWN_MS as u128
        {
            // Meta file write skipped (cooldown active), but still notify
            // the relay with the latest in-memory snapshot.
            self.notify_state_change();
            return record;
        }
        self.write_meta();
        // Hot field — the relay task coalesces these behind a 3 s cooldown
        // (same cadence as the meta write itself, so we never publish more
        // often than we persist).
        self.notify_state_change();
        record
    }

    // ── ADR-106 D2/D4: round boundaries ─────────────────────────────────────

    /// Stamp the entry currently being written with the active round, if any.
    ///
    /// This is the single funnel that gives a round its identity in the log: D2
    /// forbids inferring a round from message ordering, so membership is explicit
    /// metadata on the entry itself. Written only while a turn is active — rows
    /// produced outside a turn (session-init rows, injected todo rounds, compaction
    /// markers) carry no stamp and therefore belong to no round.
    fn stamp_active_round(
        &self,
        metadata: Option<serde_json::Value>,
    ) -> Option<serde_json::Value> {
        let round_id = match self.round_stamp.lock() {
            Ok(guard) => match guard.as_ref() {
                Some(id) => id.clone(),
                None => return metadata,
            },
            Err(_) => return metadata,
        };
        let mut meta = match metadata {
            Some(serde_json::Value::Object(map)) => map,
            // A round id is an object member; a non-object metadata payload cannot
            // carry one without changing shape for existing readers. Dropping the
            // stamp only costs that entry its round membership, which is the
            // degrade-don't-break behaviour the side table is specified for.
            Some(other) => {
                tracing::debug!(
                    round_id = %round_id,
                    metadata = %other,
                    "rounds index: non-object metadata, entry left unstamped"
                );
                return Some(other);
            }
            None => serde_json::Map::new(),
        };
        meta.insert(
            crate::middleware::domain::conversation::rounds::META_KEY_ROUND_ID.to_string(),
            serde_json::Value::String(round_id),
        );
        Some(serde_json::Value::Object(meta))
    }

    /// Open a round (or continue the one already open).
    ///
    /// Calling this with the id the writer already holds is the continuation case
    /// (D2): the round keeps its recorded user coordinate, so the answering turn's
    /// reply lands in the same block instead of opening a second one. Any other id
    /// arms a new round; the writer closes the round it was tracking when the first
    /// newly-stamped entry arrives, which is what keeps a pre-empted round from
    /// looking open forever.
    pub fn begin_round(&self, round_id: &str) {
        if round_id.is_empty() {
            return;
        }
        if let Ok(mut stamp) = self.round_stamp.lock() {
            *stamp = Some(round_id.to_string());
        }
    }

    /// Record a round in the side table before anything can reference it (ADR-106
    /// D3/D4).
    ///
    /// Must be called **before** the Chat's `execution_round` row for this round is
    /// written: that row is what makes the block visible, and the block's read is
    /// triggered by it, so index-then-reference is the only order in which a reader
    /// can never see a round the projection cannot answer. A read of an announced but
    /// empty round says `pending` (D9), which the surface re-reads — the alternative,
    /// `not found`, is cached as the block's permanent content (D5) and reported a
    /// finished run as "no longer available".
    ///
    /// Blocking on the writer's reply is deliberate: "visible only if answerable" is a
    /// durability claim about the line, not about the enqueue. The cost is one fold of
    /// a small side table plus one append per turn.
    pub fn announce_round(&self, round_id: &str) {
        if round_id.is_empty() {
            return;
        }
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel::<()>(0);
        if let Err(e) = self.sender.send(WriterCommand::AnnounceRound {
            round_id: round_id.to_string(),
            done: done_tx,
        }) {
            tracing::warn!(
                round_id = %round_id,
                error = %e,
                "rounds index: writer gone, round not announced (block may read as a hole until the first row lands)"
            );
            return;
        }
        // The writer always replies, even when the append fails, so this cannot
        // deadlock. Blocking a std channel from an async task is safe (the same
        // handshake `append_compaction_event` uses).
        if done_rx.recv().is_err() {
            tracing::warn!(
                round_id = %round_id,
                "rounds index: writer dropped its announce reply"
            );
        }
    }

    /// Close the active round with its outcome.
    ///
    /// Terminal: the snapshot is enqueued behind every entry the round produced
    /// (writer channel FIFO), and the stamp is released so later rows are unstamped.
    /// `card` is the card the round is parked on, when it ended by waiting.
    pub fn end_round(&self, status: &str, card: Option<serde_json::Value>) {
        self.publish_round(status, card, true);
    }

    /// Publish the round's current state without closing it.
    ///
    /// Used when a turn ends in `waiting`: the round stays open (its answer continues
    /// it), but the card it is blocked on has to be visible to the chat now — a
    /// blocked round whose card never renders is the failure ADR-100 was written
    /// about. Non-terminal records are exactly what the projection cache must NOT
    /// hold (D5), which is why `terminal` is explicit here.
    ///
    /// The stamp is released like [`Self::end_round`]: rows written outside a turn
    /// must never move a round's coordinates. A continuation re-arms it via
    /// [`Self::begin_round`].
    pub fn snapshot_round(&self, status: &str, card: Option<serde_json::Value>) {
        self.publish_round(status, card, false);
    }

    /// Publish the round's state and KEEP the round open.
    ///
    /// Unlike [`Self::snapshot_round`] this does not consume the stamp: the fact
    /// being published (ADR-106 D8 — the card a turn is blocking on, or the fact
    /// that its interaction was resolved) happens *inside* a live turn, and every
    /// row the turn still produces belongs to the same round. Taking the stamp
    /// here would un-stamp them and the writer would refuse the snapshot as one
    /// "for a round it does not hold".
    ///
    /// Non-terminal by construction, so the projection never caches it (D5) and a
    /// reader always folds the live state. Pass `Some(Value::Null)` as the card to
    /// say there is nothing pending anymore.
    ///
    /// Returns the round the snapshot was written for, so the caller can ring the
    /// doorbell for exactly that round. `None` means no round was armed and nothing
    /// was written — there is then nothing for a reader to re-read either. The
    /// round comes back from the STAMP, not from [`Self::active_round_id`]: the
    /// stamp is armed synchronously by `begin_round`, while the writer's tracking
    /// only learns the round when it processes that round's first row, which a
    /// card opening early in a turn can precede.
    pub fn note_round_state(
        &self,
        status: &str,
        card: Option<serde_json::Value>,
    ) -> Option<String> {
        let guard = self.round_stamp.lock().ok()?;
        let round_id = guard.as_ref()?.clone();
        self.enqueue_round_snapshot(round_id.clone(), status, card, false);
        Some(round_id)
    }

    /// The round the session is currently on, if a turn is active.
    ///
    /// Read from the writer's own tracking rather than from the stamp, so it
    /// survives the turn loop being rebuilt: a continuation asks "which round am I
    /// answering?" and must get the round whose coordinates the writer holds.
    pub fn active_round_id(&self) -> Option<String> {
        let guard = self.active_round.lock().ok()?;
        guard.round_id().map(|s| s.to_string())
    }

    /// Path of the session's round side table (ADR-106 D4).
    ///
    /// The canonical transcript is [`Self::session_path`]; the side table sits next to
    /// it and is what the projection endpoint reads.
    pub fn rounds_index_path(&self) -> &Path {
        &self.rounds_path
    }

    /// Take the stamp and enqueue the round snapshot it names.
    fn publish_round(&self, status: &str, card: Option<serde_json::Value>, terminal: bool) {
        let round_id = match self.round_stamp.lock() {
            Ok(mut guard) => match guard.take() {
                Some(id) => id,
                None => return,
            },
            Err(_) => return,
        };
        self.enqueue_round_snapshot(round_id, status, card, terminal);
    }

    /// Hand a finished snapshot to the round side table's single writer.
    fn enqueue_round_snapshot(
        &self,
        round_id: String,
        status: &str,
        card: Option<serde_json::Value>,
        terminal: bool,
    ) {
        if let Err(e) = self.sender.send(WriterCommand::RoundSnapshot {
            round_id: round_id.clone(),
            terminal,
            status: Some(status.to_string()),
            card,
        }) {
            tracing::warn!(
                round_id = %round_id,
                error = %e,
                "rounds index: writer gone, round outcome not recorded"
            );
        }
    }

    /// Append a compaction event to the JSONL.
    ///
    /// Used by [`AgentLoop::compact_history_if_needed`] after a successful
    /// LLM-driven compaction to mark the boundary between compacted and
    /// surviving messages. The session restorer uses the most recent such
    /// event to determine the replay window.
    ///
    /// Synchronous: blocks until the writer has seeked, written the entry,
    /// and updated the shared `last_compaction_offset` Arc. Compaction is
    /// rare (only at 80%+ context pressure), so the blocking cost is
    /// negligible, but the guarantee is required so the very next
    /// `write_meta()` reads a fresh `last_compaction_offset` instead of
    /// racing the writer thread (which would otherwise persist `None` and
    /// force the next restore to fall back to the O(N) rposition scan).
    ///
    /// The entry's `role` is set to `"system"` so legacy v1 readers (and any
    /// frontend that ignores `kind`) treat it as a benign system note.
    pub fn append_compaction_event(&self, summary: &str, meta: CompactionEventMeta) {
        self.write_compaction_entry(summary, meta, /*update_restore_anchor=*/ true);
    }

    /// Tool-fold fallback marker: same UI `kind="compaction"` row, but the
    /// restore anchor stays on the prior LLM summary (or full history).
    /// Folded tool ids live in `meta.folded_tool_ids` so the restorer can
    /// re-apply placeholders without discarding the conversation.
    pub fn append_tool_fold_compaction_event(&self, meta: CompactionEventMeta) {
        self.write_compaction_entry("", meta, /*update_restore_anchor=*/ false);
    }

    fn write_compaction_entry(
        &self,
        summary: &str,
        meta: CompactionEventMeta,
        update_restore_anchor: bool,
    ) {
        let metadata_value = serde_json::to_value(&meta).ok();
        let entry = ConversationEntry {
            id: uuid::Uuid::new_v4().to_string(),
            ts: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            role: "system".to_string(),
            content: summary.to_string(),
            metadata: metadata_value,
            kind: Some(ENTRY_KIND_COMPACTION.to_string()),
        };
        // A compaction row is a Barrier in the reader's transcript, so it must
        // close the open run in the live tracker too — this row reaches the log
        // through its own writer command, not `append_message_with_id`, and the
        // live stream and the page must agree about where a block ends.
        drop(self.observe_record(&entry));
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel::<()>(0);
        if let Err(e) = self.sender.send(WriterCommand::AppendCompactionEntry {
            entry,
            done: done_tx,
            update_restore_anchor,
        }) {
            tracing::error!(
                "Failed to send compaction event to conversation writer: {}",
                e
            );
            return;
        }
        // Block until the writer has flushed the entry (+ updated the shared
        // `last_compaction_offset` when `update_restore_anchor`). The writer
        // always sends on `done` (even on write failure) so this cannot
        // deadlock under normal conditions. A std `sync_channel(0)` `recv`
        // is safe to block on from any context — including inside an async
        // tokio task — unlike `tokio::sync::oneshot::blocking_recv` which
        // panics when invoked from within a tokio runtime.
        match done_rx.recv() {
            Ok(()) => {}
            Err(e) => tracing::error!(
                "Compaction writer dropped its done channel before reply: {}",
                e
            ),
        }

        // ADR-024 / ADR-060 v2 §5.4: persist meta.json **now** so the next
        // restore sees a fresh `last_compaction_offset` when the LLM path
        // moved it. Tool-fold still writes meta (harmless) so other fields
        // stay current. Compaction is rare; the extra write is negligible.
        self.write_meta();
    }

    /// ADR-060 v2 §5.4: synchronous flush — block until all previously
    /// enqueued `AppendEntry` commands (including any `tool_call` /
    /// `tool_result` rows appended via `append_message_with_id`) have been
    /// physically written to the JSONL file.
    ///
    /// The compact-and-inject path calls this AFTER
    /// `append_compaction_event` to guarantee the synthetic rows
    /// appended for the injected todo_write round are durable on disk
    /// before `compact_history_if_needed` returns. Without it, a process
    /// restart immediately after compaction would race the writer thread
    /// and the restorer would lose the round (it lands before the
    /// compaction marker in the JSONL).
    pub async fn flush_pending(&self) -> Result<()> {
        let (tx, rx) = oneshot::channel::<()>();
        if let Err(e) = self.sender.send(WriterCommand::Flush { done: tx }) {
            return Err(crate::model::error::RuntimeError::Io(std::io::Error::other(
                format!("flush send failed: {e}"),
            )));
        }
        let _ = rx.await;
        Ok(())
    }

    /// Synchronous FIFO barrier: block until the writer has processed every
    /// command enqueued before this call, so any `RoundSnapshot` handed to it is
    /// durable on the round side table when this returns.
    ///
    /// The round doorbell (`publish_round_state`) is synchronous and rides the
    /// chunk channel, which the writer cannot order against; it calls this before
    /// ringing so the Chat is never told to re-read a round record that has not
    /// landed. Safe to block on from any context (async task or not) — see
    /// [`WriterCommand::SyncBarrier`].
    pub fn flush_now(&self) {
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel::<()>(0);
        if self
            .sender
            .send(WriterCommand::SyncBarrier { done: done_tx })
            .is_err()
        {
            // Writer gone: there is no thread left to drain, and the interval
            // backstop is the only remaining path. Saying so is cheaper than
            // pretending the barrier held.
            tracing::debug!("rounds index: writer gone, sync barrier skipped");
            return;
        }
        // Ignore a recv error: it only fires if the writer dropped `done`
        // without replying (panicked mid-command); the doorbell is still worth
        // ringing in that case.
        let _ = done_rx.recv();
    }

    /// Return the session ID.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Return the agent ID.
    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    /// Return the current persisted session title, if any.
    pub fn title(&self) -> Option<String> {
        self.current_title.lock().ok().and_then(|t| t.clone())
    }

    /// Return the path to the JSONL session file.
    ///
    /// Used by session-level episode distillation on close.
    pub fn session_path(&self) -> &Path {
        &self.session_file_path
    }

    /// Return the conversations directory this session belongs to.
    ///
    /// It is the key to every Runtime-side sidecar store (session meta,
    /// conversation index, working-time ledger): they all live in the one
    /// `private.sqlite` under it (ADR-082 §4).
    pub fn conversations_dir(&self) -> &Path {
        &self.conversations_dir
    }

    /// Close the session.
    ///
    /// Sends a Shutdown command to the writer thread and waits for
    /// it to flush and finish.
    pub async fn close(&self) -> Result<()> {
        let (tx, rx) = oneshot::channel::<()>();
        if let Err(e) = self.sender.send(WriterCommand::Shutdown(tx)) {
            tracing::error!("Failed to send shutdown to conversation writer: {}", e);
            return Err(crate::model::error::RuntimeError::Io(std::io::Error::other(
                format!("shutdown send failed: {}", e),
            )));
        }
        let _ = rx.await;
        Ok(())
    }

    /// Who authored the current title — `User` once a human renamed the
    /// session, `Generated` otherwise (including "no title yet").
    ///
    /// Reads the in-memory mirror of `SessionMeta::title_source`; the
    /// absent case resolves to `Generated` exactly like the on-disk default
    /// (`SessionMeta::effective_title_source`), so both sides of a restart
    /// answer the same question the same way.
    pub fn title_source(&self) -> TitleSource {
        self.title_source
            .lock()
            .ok()
            .and_then(|s| *s)
            .unwrap_or(TitleSource::Generated)
    }

    /// Write `title` / `title_source` into memory only.
    ///
    /// Returns `true` when the in-memory state actually changed, so callers
    /// that batch several fields (e.g. [`Self::apply_config`]) can persist
    /// once at the end. Never touches disk and never notifies by itself.
    fn store_title(&self, title: &str, source: TitleSource) -> bool {
        let truncated = crate::middleware::domain::prompt::truncate_title_for_display(title);
        let mut changed = false;
        if let Ok(mut current) = self.current_title.lock()
            && current.as_deref() != Some(truncated.as_str())
        {
            *current = Some(truncated);
            changed = true;
        }
        if let Ok(mut slot) = self.title_source.lock()
            && *slot != Some(source)
        {
            *slot = Some(source);
            changed = true;
        }
        changed
    }

    /// Split of the two title writers, persistence side.
    fn persist_title_write(&self) {
        // ADR-024: write the whole meta row instead of rewrite_metadata +
        // update_index_entry, then let the relays push the new config.
        self.write_meta();
        self.notify_config_change();
    }

    /// Persist a title produced by the **automatic** title-generation call.
    ///
    /// Two refusals, both deliberate, and both are what keeps a human rename
    /// from being undone by the next turn:
    ///
    /// * a title already exists — the automatic path titles a session once,
    ///   from its first user turn, and never re-titles it;
    /// * the title is [`TitleSource::User`] — a human renamed the session, so
    ///   the automatic path is closed to it for good (this is the durable
    ///   half: the author is on disk, not inferred from ordering).
    ///
    /// Returns `true` only when the title was written. A `false` here is
    /// normal, not an error: the caller just drops the candidate.
    pub fn set_generated_title(&self, title: &str) -> bool {
        if self.title().is_some() || self.title_source() == TitleSource::User {
            return false;
        }
        if !self.store_title(title, TitleSource::Generated) {
            return false;
        }
        self.persist_title_write();
        tracing::info!(session_id = %self.session_id, "Session title generated");
        true
    }

    /// Persist a title a **human** typed (rename, or `PUT …/config {title}`).
    ///
    /// Always wins over an existing title, whatever its author — that is the
    /// whole point of a rename — and stamps the author as `User` so the
    /// automatic path cannot reclaim the field later.
    ///
    /// Returns `true` if anything was written (title or author changed).
    pub fn set_user_title(&self, title: &str) -> bool {
        if !self.store_title(title, TitleSource::User) {
            return false;
        }
        self.persist_title_write();
        tracing::info!(session_id = %self.session_id, title = %title, "Session title renamed by user");
        true
    }

    /// Persist the per-session workspace selection to the meta file.
    ///
    /// The authoritative workspace_id is stored in [`SessionCore`];
    /// this method only persists to disk.
    pub fn update_workspace_id(&self, workspace_id: &str) {
        // Update in-memory state FIRST so that subsequent metadata updates
        // (e.g. set_title via first user message) don't lose workspace_id.
        if let Ok(mut w) = self.workspace_id.lock() {
            *w = Some(workspace_id.to_string());
        }
        self.write_meta();
        self.notify_config_change();
        tracing::info!(
            session_id = %self.session_id,
            workspace_id = %workspace_id,
            "Session workspace_id persisted to meta file + config_change_tx notified"
        );
    }

    /// Return the persisted workspace_id, if any.
    pub fn workspace_id(&self) -> Option<String> {
        self.workspace_id.lock().ok().and_then(|w| w.clone())
    }

    /// Return the persisted model, if any (ADR-012).
    pub fn model(&self) -> Option<String> {
        self.model.lock().ok().and_then(|m| m.clone())
    }

    /// Return the persisted provider, if any (ADR-012).
    pub fn provider(&self) -> Option<String> {
        self.provider.lock().ok().and_then(|p| p.clone())
    }

    /// Return the persisted account selection, if any (multi-account, ADR-012).
    pub fn account_id(&self) -> Option<String> {
        self.account_id.lock().ok().and_then(|a| a.clone())
    }

    /// Persist the per-session model and provider selection to meta file (ADR-012).
    ///
    /// Does NOT mutate the in-memory `SessionState` — the caller is
    /// responsible for keeping the two in sync.
    pub fn update_model_provider(&self, model: &str, provider: Option<&str>) {
        // Update in-memory state FIRST so that subsequent metadata updates
        // (e.g. set_title via first user message) don't lose model/provider.
        if let Ok(mut m) = self.model.lock() {
            *m = Some(model.to_string());
        }
        if let Ok(mut p) = self.provider.lock() {
            *p = provider.map(|s| s.to_string());
        }
        self.write_meta();
        self.notify_config_change();
        tracing::info!(
            session_id = %self.session_id,
            model = %model,
            provider = ?provider,
            "Session model/provider persisted to meta file + config_change_tx notified"
        );
    }

    /// Persist the per-session multi-account `account_id` pick to the
    /// meta file. Mirrors [`update_model_provider`] for the multi-account
    /// dimension: updates the in-memory field, writes the meta file, and
    /// notifies the config-change channel so MQTT re-publishes the
    /// session_config envelope (front-end `providerAccountId` selector).
    pub fn update_account_id(&self, account_id: &str) {
        if let Ok(mut a) = self.account_id.lock() {
            *a = Some(account_id.to_string());
        }
        self.write_meta();
        self.notify_config_change();
        tracing::info!(
            session_id = %self.session_id,
            account_id = %account_id,
            "Session account_id persisted to meta file + config_change_tx notified"
        );
    }

    /// Return the persisted reasoning_effort string, if any.
    pub fn reasoning_effort(&self) -> Option<String> {
        self.reasoning_effort.lock().ok().and_then(|r| r.clone())
    }

    /// Persist the per-session reasoning_effort override to meta file.
    ///
    /// Updates in-memory state and writes the meta file.
    pub fn update_reasoning_effort(&self, effort: Option<String>) {
        if let Ok(mut r) = self.reasoning_effort.lock() {
            *r = effort;
        }
        self.write_meta();
        self.notify_config_change();
        tracing::info!(
            session_id = %self.session_id,
            "Session reasoning_effort persisted to meta file"
        );
    }

    /// Update `reasoning_effort` in-memory **without** calling
    /// `write_meta()` or `notify_config_change()`.
    ///
    /// Used by `SessionManager::route_model_switch` to pre-set the
    /// new model's default `reasoning_effort` **before** calling
    /// `apply_config()`.  This way, the single `notify_config_change()`
    /// inside `apply_config()` publishes a snapshot that already
    /// contains the correct `reasoning_effort` for the new model —
    /// there is no window where a stale value from the previous model
    /// is published.
    ///
    /// `write_meta()` and `config_version` increment are handled by
    /// the subsequent `apply_config()` call.
    pub fn set_reasoning_effort_raw(&self, effort: Option<String>) {
        if let Ok(mut r) = self.reasoning_effort.lock() {
            *r = effort;
        }
    }

    /// Return the persisted temperature, if any.
    pub fn temperature(&self) -> Option<f32> {
        self.temperature.lock().ok().and_then(|t| *t)
    }

    /// Persist the per-session temperature override to meta file.
    pub fn update_temperature(&self, temperature: Option<f32>) {
        if let Ok(mut t) = self.temperature.lock() {
            *t = temperature;
        }
        self.write_meta();
        self.notify_config_change();
        tracing::info!(
            session_id = %self.session_id,
            "Session temperature persisted to meta file"
        );
    }

    /// Return the persisted per-session context window override (ADR-074),
    /// if any. `None` = no override — the session inherits the per-agent
    /// resolution chain (Layer 1+ in ADR-026).
    pub fn context_window(&self) -> Option<u64> {
        self.context_window.lock().ok().and_then(|c| *c)
    }

    /// The per-session shell approval threshold override, if any.
    ///
    /// Read fresh on every tool batch (never cached), so a change made from
    /// the composer's `+` menu reaches the next shell call without a turn
    /// boundary. `None` = inherit the agent-level threshold.
    pub fn shell_approval_threshold(
        &self,
    ) -> Option<acowork_core::permission::ShellApprovalThreshold> {
        self.shell_approval_threshold
            .lock()
            .ok()
            .and_then(|t| t.clone())
            .and_then(|raw| acowork_core::permission::ShellApprovalThreshold::from_str_loose(&raw))
    }

    /// Persist the per-session context window override to meta file
    /// (ADR-074). `None` (or an invalid value such as `0` / out-of-range)
    /// clears the override: the field is normalized to `None` and omitted
    /// from disk, so "cleared" and "never set" are the same state.
    pub fn update_context_window(&self, context_window: Option<u64>) {
        let normalized =
            context_window.filter(|n| crate::middleware::domain::agent::session_config::is_valid_context_window(*n));
        if let Ok(mut c) = self.context_window.lock() {
            *c = normalized;
        }
        self.write_meta();
        self.notify_config_change();
        tracing::info!(
            session_id = %self.session_id,
            has_override = normalized.is_some(),
            "Session context_window persisted to meta file"
        );
    }

    /// Return the persisted todo list, if any (ADR-060 §6.1).
    pub fn todos(&self) -> Option<Vec<TodoItem>> {
        self.todos.lock().ok().and_then(|t| t.clone())
    }

    /// Last calibrated session chars/token ratio, if any.
    pub fn model_ratio(&self) -> Option<f64> {
        self.model_ratio.lock().ok().and_then(|r| *r)
    }

    /// Persist the calibrated session chars/token ratio to the meta file.
    ///
    /// Written after each reliable LLM usage calibration so a resumed
    /// session restores the token-estimation scene (instead of default 3.5).
    /// Content-equal updates skip the write.
    pub fn set_model_ratio(&self, ratio: f64) {
        {
            let mut slot = self.model_ratio.lock().unwrap_or_else(|e| e.into_inner());
            if *slot == Some(ratio) {
                return;
            }
            *slot = Some(ratio);
        }
        self.write_meta();
    }

    /// Persist the todo snapshot to the meta file (ADR-060 §6.1).
    ///
    /// Data flow: `todo_write` tool → `SessionState::update_todos()` →
    /// this method (sync mirror). `ConversationSession` is the single
    /// persistence owner; `SessionState` never writes meta directly.
    ///
    /// Write policy: content-equal updates skip the write entirely; changed
    /// updates persist IMMEDIATELY (metadata-mutation semantics, same as
    /// title/model/provider — `META_WRITE_COOLDOWN_MS` guards only the
    /// high-frequency `append_message` path). Immediate write guarantees
    /// the first `todo_write` after session creation survives a kill within
    /// the cooldown window (ADR-060 §6.1: restart must restore todos).
    /// Persist the todo snapshot to the meta file (ADR-060 §6.1).
    ///
    /// Data flow: `todo_write` tool → `SessionState::update_todos()` →
    /// this method (sync mirror). `ConversationSession` is the single
    /// persistence owner; `SessionState` never writes meta directly.
    ///
    /// Write policy: content-equal updates skip the write entirely; changed
    /// updates persist IMMEDIATELY (metadata-mutation semantics, same as
    /// title/model/provider — `META_WRITE_COOLDOWN_MS` guards only the
    /// high-frequency `append_message` path). Immediate write guarantees
    /// the first `todo_write` after session creation survives a kill within
    /// the cooldown window (ADR-060 §6.1: restart must restore todos).
    pub fn set_todos(&self, todos: &[TodoItem]) {
        {
            let mut slot = self.todos.lock().unwrap_or_else(|e| e.into_inner());
            // Skip the write when the content is unchanged — a byte-stable
            // todo list must not touch the meta file (ADR-060 §5.4/§6.1).
            if slot.as_deref() == Some(todos) {
                return;
            }
            *slot = if todos.is_empty() {
                None
            } else {
                Some(todos.to_vec())
            };
        }
        // Changed content → persist immediately (metadata mutation).
        self.write_meta();
        tracing::debug!(
            session_id = %self.session_id,
            todo_count = todos.len(),
            "Todo snapshot persisted to meta file"
        );
    }

    /// The per-session tool narrowing, or `None` when the session inherits
    /// the agent-level configuration verbatim.
    pub fn tool_policy(&self) -> Option<SessionToolPolicy> {
        self.tool_policy.lock().ok().and_then(|p| p.clone())
    }

    /// Persist the per-session tool narrowing.
    ///
    /// `None` (and an empty policy) both mean "inherit the agent layer", so
    /// they are stored as `None` — that is what makes the UI's per-group
    /// "follow the agent" reset return the row to the state a never-toggled
    /// session is in, instead of leaving an empty override behind that would
    /// keep the session pinned against future agent changes.
    ///
    /// Write policy mirrors [`Self::set_todos`]: content-equal updates skip
    /// the write, changed updates persist immediately (this is a metadata
    /// mutation, not the high-frequency message path).
    pub fn set_tool_policy(&self, policy: Option<SessionToolPolicy>) {
        let normalised = policy.filter(|p| !p.is_empty());
        {
            let mut slot = self
                .tool_policy
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if *slot == normalised {
                return;
            }
            *slot = normalised.clone();
        }
        self.write_meta();
        tracing::info!(
            session_id = %self.session_id,
            inherits_agent = normalised.is_none(),
            disabled_builtin_tools = normalised
                .as_ref()
                .map(|p| p.disabled_builtin_tools.len())
                .unwrap_or(0),
            disabled_mcp_servers = normalised
                .as_ref()
                .map(|p| p.disabled_mcp_servers.len())
                .unwrap_or(0),
            "Session tool policy persisted to meta"
        );
    }

    /// ADR-076 §决策 4: record the owning account.
    ///
    /// Called **once** by the session-creation path. Ownership is an
    /// immutable fact (invariant 4), so a later call that would *change*
    /// it is ignored with a warning rather than silently re-assigning the
    /// session; an idempotent re-set of the same value is a no-op.
    pub fn set_initiator(&self, initiator: Option<String>) {
        {
            let mut slot = self.initiator.lock().unwrap_or_else(|e| e.into_inner());
            if *slot == initiator {
                return;
            }
            if slot.is_some() {
                tracing::warn!(
                    session_id = %self.session_id,
                    "session ownership is immutable — ignoring re-assignment"
                );
                return;
            }
            *slot = initiator;
        }
        // Persist immediately: `ConversationSession::new` writes the meta
        // file before the owner is known, and the listing/authorization
        // paths read that file. Leaving the owner in memory only would
        // expose the session as ownerless (writable by anyone) to every
        // reader until some unrelated mutation happened to flush meta.
        self.write_meta();
    }

    /// ADR-076 §决策 4: the owning account, if any (`None` = legacy /
    /// local mode).
    pub fn initiator(&self) -> Option<String> {
        self.initiator.lock().ok().and_then(|u| u.clone())
    }

    /// ADR-076 §决策 4 (rev.): record the human accounts granted read-only
    /// awareness of this session.
    ///
    /// Called **once** by the intent-creation path with the Gateway-
    /// resolved seed carried on the Intent wire. Like ownership this is a
    /// creation-time fact: a later call that would *change* a non-empty
    /// list is ignored with a warning, and an empty seed is a no-op so a
    /// human-origin session (which never seeds this) keeps its empty list
    /// without a meta flush. Idempotent re-set of the same list is a no-op.
    pub fn set_aware_users(&self, users: Vec<String>) {
        {
            let mut slot = self.aware_users.lock().unwrap_or_else(|e| e.into_inner());
            if *slot == users {
                return;
            }
            if !slot.is_empty() {
                tracing::warn!(
                    session_id = %self.session_id,
                    "aware_users is a creation-time snapshot — ignoring re-assignment"
                );
                return;
            }
            *slot = users;
        }
        // Persist immediately for the same reason `set_initiator` does: the
        // listing/authorization paths read the meta file, and a seed left
        // in memory only would hide the entitled readers until an unrelated
        // mutation happened to flush.
        self.write_meta();
    }

    /// The human accounts with read-only awareness of this session.
    pub fn aware_users(&self) -> Vec<String> {
        self.aware_users.lock().ok().map(|a| a.clone()).unwrap_or_default()
    }

    /// Plan D2: record the human accounts allowed to **steer** this session.
    ///
    /// Same creation-time contract as [`Self::set_aware_users`] — one shot from
    /// the intent-creation path, write-once, empty seed is a no-op — because
    /// the roster mirrors the ACL the Gateway resolved when it delivered. It
    /// exists so an agent-to-agent run whose launch parameters are unusable has
    /// a writer: without it the only party that could fix the model is the
    /// agent that dispatched the work, and it has already been told the run
    /// failed.
    pub fn set_interveners(&self, users: Vec<String>) {
        {
            let mut slot = self.interveners.lock().unwrap_or_else(|e| e.into_inner());
            if *slot == users {
                return;
            }
            if !slot.is_empty() {
                tracing::warn!(
                    session_id = %self.session_id,
                    "interveners is a creation-time snapshot — ignoring re-assignment"
                );
                return;
            }
            *slot = users;
        }
        self.write_meta();
    }

    /// The human accounts that may steer this session (plan D2).
    pub fn interveners(&self) -> Vec<String> {
        self.interveners.lock().ok().map(|i| i.clone()).unwrap_or_default()
    }

    /// ADR-076 §决策 4: whether this session is restricted to its owner.
    ///
    /// An unset visibility means public — see [`SessionVisibility`].
    pub fn is_private(&self) -> bool {
        self.visibility()
            .is_some_and(SessionVisibility::is_private)
    }

    /// ADR-076 §决策 4: the raw visibility setting (`None` = unset =
    /// public).
    pub fn visibility(&self) -> Option<SessionVisibility> {
        self.visibility.lock().ok().and_then(|v| *v)
    }

    /// ADR-076 §决策 4: set the read visibility and persist it.
    ///
    /// Mutable by design (unlike [`Self::set_initiator`]): sharing a
    /// session is a reversible user decision, not an identity fact.
    /// `None` clears the field, restoring the public default — and,
    /// because the field is `skip_serializing_if`, restoring the
    /// pre-ADR-076 on-disk shape.
    pub fn set_visibility(&self, visibility: Option<SessionVisibility>) {
        {
            let mut slot = self.visibility.lock().unwrap_or_else(|e| e.into_inner());
            if *slot == visibility {
                return;
            }
            *slot = visibility;
        }
        self.write_meta();
    }

    /// Design 27 §8.2 / ADR-100 D9: the Chat session this execution session
    /// was started from (stamped by `set_chat_binding`), if any. A turn the
    /// user composes directly in this session owes that Chat a result even
    /// when no routed request carried the debt, so the turn-end echo reads
    /// this binding. `None` for a session that never came from a Chat.
    pub fn chat_session_id(&self) -> Option<String> {
        self.chat_session_id
            .lock()
            .ok()
            .and_then(|c| c.clone())
    }

    /// Design 27 §8.2: bind this execution session to a Chat session and
    /// mark it `Members`-visible in one persisted step. Called once at
    /// creation from the `chat:` routing path; the pair is what makes the
    /// group read check (`is_readable_by`) work without an ACL table.
    pub fn set_chat_binding(&self, chat_session_id: &str) {
        {
            let mut slot = self
                .chat_session_id
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if slot.as_deref() == Some(chat_session_id)
                && self.visibility() == Some(SessionVisibility::Members)
            {
                return;
            }
            *slot = Some(chat_session_id.to_string());
        }
        {
            let mut v = self.visibility.lock().unwrap_or_else(|e| e.into_inner());
            *v = Some(SessionVisibility::Members);
        }
        self.write_meta();
    }

    /// ADR-135 D23: record the Chat log this session answers in **without**
    /// the group-read grant [`Self::set_chat_binding`] stamps.
    ///
    /// Two sessions name a Chat for two different reasons. An execution
    /// session is work done *for* the Chat — its rounds are referenced there,
    /// so `Members` visibility is what lets the people in that Chat read it.
    /// The chat host's own session is the bot's **memory**: the binding is
    /// the context `chat_history_read` reads the group log through, and a
    /// group member gains no read on the memory itself (D22/D23, §9.8 #29).
    pub fn bind_chat_context(&self, chat_session_id: &str) {
        {
            let mut slot = self
                .chat_session_id
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if slot.as_deref() == Some(chat_session_id) {
                return;
            }
            *slot = Some(chat_session_id.to_string());
        }
        self.write_meta();
    }

    /// THE single entry point for ALL config changes (ADR-047).
    ///
    /// Synchronous: memory + meta.json + MQTT notification.
    /// Called from SessionManager / SessionConfigService, NOT from SessionTask.
    ///
    /// After mutation, `config_version` is incremented so `SessionTask`
    /// can detect the change at the next turn boundary and apply
    /// deferred LLM-side effects via `llm_effects::apply_llm_effects`.
    pub fn apply_config(&self, delta: &crate::middleware::domain::agent::session_config::SessionConfigDelta) {
        let mut changed = false;

        if let Some(ref model) = delta.model {
            if let Ok(mut m) = self.model.lock() {
                *m = Some(model.clone());
            }
            changed = true;
        }
        if let Some(ref provider) = delta.provider {
            if let Ok(mut p) = self.provider.lock() {
                *p = Some(provider.clone());
            }
            changed = true;
        }
        if let Some(ref account_id) = delta.account_id {
            if let Ok(mut a) = self.account_id.lock() {
                *a = Some(account_id.clone());
            }
            changed = true;
        }
        if let Some(ref workspace_id) = delta.workspace_id {
            if let Ok(mut w) = self.workspace_id.lock() {
                *w = Some(workspace_id.clone());
            }
            changed = true;
        }
        if let Some(ref effort) = delta.reasoning_effort {
            if let Ok(mut r) = self.reasoning_effort.lock() {
                *r = Some(effort.clone());
            }
            changed = true;
        }
        if let Some(temp) = delta.temperature {
            if let Ok(mut t) = self.temperature.lock() {
                *t = Some(temp);
            }
            changed = true;
        }
        // ADR-074: context_window override. Write-path normalization:
        // the HTTP layer already rejects out-of-range values with 400,
        // so this branch only guards against hand-edited meta / stale
        // callers — `Some(0)` or any out-of-range value means "clear"
        // (fall back to the per-agent chain) and is normalized to `None`
        // so the field disappears from disk (D4 / §1.3).
        if let Some(cw) = delta.context_window {
            let normalized = if crate::middleware::domain::agent::session_config::is_valid_context_window(cw) {
                Some(cw)
            } else {
                tracing::warn!(
                    session_id = %self.session_id,
                    context_window = cw,
                    "Session context_window invalid, clearing override"
                );
                None
            };
            if let Ok(mut c) = self.context_window.lock() {
                *c = normalized;
            }
            changed = true;
        }
        if let Some(ref raw) = delta.shell_approval_threshold {
            // Same normalisation as the meta-row path (`session_config_meta`):
            // "" / unrecognised means "clear the override", and a recognised
            // value is stored as its canonical label.
            let normalized = crate::middleware::domain::agent::session_config::normalize_shell_approval_threshold(raw);
            if let Ok(mut t) = self.shell_approval_threshold.lock() {
                *t = normalized;
            }
            changed = true;
        }
        if let Some(ref title) = delta.title {
            // A `title` on the config path is always a **human** rename
            // (this is the `PUT /sessions/{sid}/config` write), so it stamps
            // `TitleSource::User` and the automatic title call can never
            // take the field back. Memory-only here: the tail of this
            // function persists once for every field in the delta.
            changed |= self.store_title(title, TitleSource::User);
        }

        if changed {
            self.write_meta();
            self.notify_config_change();
            self.config_version.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Monotonic config version counter (ADR-047).
    ///
    /// `SessionTask` polls this at turn boundaries. A change since the
    /// last poll indicates config was mutated during the previous
    /// inference turn; the task should apply deferred LLM-side effects.
    pub fn config_version(&self) -> u64 {
        self.config_version.load(Ordering::Acquire)
    }

    /// Read-only snapshot of current session config (ADR-047).
    ///
    /// Used by HTTP GET, MQTT retained, and LLM-side effect application.
    pub fn config_snapshot(&self) -> crate::middleware::domain::agent::session_config::SessionConfigSnapshot {
        crate::middleware::domain::agent::session_config::SessionConfigSnapshot {
            model: self.model.lock().ok().and_then(|m| m.clone()),
            provider: self.provider.lock().ok().and_then(|p| p.clone()),
            account_id: self.account_id.lock().ok().and_then(|a| a.clone()),
            workspace_id: self.workspace_id.lock().ok().and_then(|w| w.clone()),
            reasoning_effort: self.reasoning_effort.lock().ok().and_then(|r| r.clone()),
            temperature: self.temperature.lock().ok().and_then(|t| *t),
            context_window: self.context_window.lock().ok().and_then(|c| *c),
            shell_approval_threshold: self
                .shell_approval_threshold
                .lock()
                .ok()
                .and_then(|t| t.clone()),
            title: self.current_title.lock().ok().and_then(|t| t.clone()),
        }
    }

    /// Return the full [`SessionTokens`] (last + totals), if any LLM call
    /// has been recorded yet.
    ///
    /// Used on resume to seed the frontend "context usage" indicator with
    /// the same raw `prompt_tokens`/`completion_tokens` that the most
    /// recent LLM response reported. Window-derived fields
    /// (`context_window`, `usable_context`, `usage_percent`) are
    /// recomputed at resume time from the *current* model capabilities —
    /// this getter only returns the raw API-fact values.
    pub fn tokens(&self) -> Option<SessionTokens> {
        self.tokens.lock().ok().and_then(|t| t.clone())
    }

    /// Return the per-session lifetime LLM-call count, if any LLM call has
    /// been recorded yet. Mirrors [`Self::tokens`]: `None` before the
    /// first call, then monotonically increasing for the session's life.
    pub fn llm_call_counter(&self) -> Option<u32> {
        self.llm_call_counter.lock().ok().and_then(|c| *c)
    }

    /// Bump the per-session LLM-call counter and return the new 1-based
    /// value. The single mutation owner, mirroring `accumulate_llm_usage`
    /// for tokens: persists to meta.json and notifies the state relay so
    /// the retained `session_state` snapshot carries the fresh count.
    ///
    /// Called once per real LLM response in
    /// `AgentLoop::process_llm_response_usage` — compaction /
    /// title-generation calls use different paths and must NOT bump.
    pub fn bump_llm_call_counter(&self) -> u32 {
        let next = self.apply_llm_call_counter();
        self.write_meta();
        self.notify_state_change();
        next
    }

    /// In-memory half of [`Self::bump_llm_call_counter`].
    fn apply_llm_call_counter(&self) -> u32 {
        self.llm_call_counter
            .lock()
            .ok()
            .map(|mut guard| {
                let next = guard.unwrap_or(0).saturating_add(1);
                *guard = Some(next);
                next
            })
            .unwrap_or(0)
    }

    /// The session's current LLM speed / responsiveness averages.
    pub fn perf(&self) -> Option<SessionPerf> {
        self.perf.lock().ok().and_then(|p| p.clone())
    }

    /// Record one completed LLM round-trip — token usage, wall-clock speed /
    /// TTFT, and the per-session call count — in a **single** persisted
    /// write.
    ///
    /// This is the only entry point the dialog path should use. The three
    /// accumulators describe the same event, so writing them through their
    /// individual persisting wrappers would issue three full-row
    /// `INSERT ... ON CONFLICT` upserts and three state-change notifications
    /// per LLM call, on the hottest path in the runtime. The invariant here
    /// is deliberate and test-pinned: **one round-trip, one meta write**.
    ///
    /// Returns the post-increment 1-based call count, matching
    /// [`Self::bump_llm_call_counter`], so the caller can stamp it onto the
    /// live `ContextUsage` push without a second read.
    ///
    /// `tps` / `ttft_ms` are this call's measurements; `None` (no output
    /// produced, no usage reported, the stream cancelled before its first
    /// token) folds as "no measurement", never as 0.
    ///
    /// `attribution` folds the same usage into the per-model detail map
    /// (`SessionMeta.model_usage`) — see [`Self::apply_model_usage`].
    pub fn record_llm_round(
        &self,
        usage: &UsageInfo,
        tps: Option<f64>,
        ttft_ms: Option<f64>,
        attribution: &ModelUsageAttribution<'_>,
    ) -> u32 {
        self.apply_llm_usage(usage);
        self.apply_model_usage(usage, attribution);
        self.apply_llm_perf(tps, ttft_ms);
        let iteration = self.apply_llm_call_counter();
        self.write_meta();
        // Hot field — the relay task coalesces these behind a 3 s cooldown.
        self.notify_state_change();
        iteration
    }

    /// In-memory half of the perf accumulation: fold one call's measurements
    /// into the session accumulators without touching storage.
    ///
    /// Each figure advances against its own sample count (see
    /// [`SessionPerf::merged`]), so a call that measured only TTFT still
    /// yields an honest speed mean.
    fn apply_llm_perf(&self, tps: Option<f64>, ttft_ms: Option<f64>) {
        if tps.is_none() && ttft_ms.is_none() {
            return;
        }
        let next = {
            let Ok(mut guard) = self.perf.lock() else {
                return;
            };
            let merged = guard
                .clone()
                .unwrap_or_default()
                .merged(tps, ttft_ms);
            *guard = Some(merged.clone());
            merged
        };
        tracing::debug!(
            session_id = %self.session_id,
            avg_tps = ?next.avg_tps(),
            avg_ttft_ms = ?next.avg_ttft_ms(),
            tps_samples = next.tps_samples,
            ttft_samples = next.ttft_ms_samples,
            "Recorded LLM performance sample"
        );
    }

    /// Persist a single LLM call's raw `usage` into the session token
    /// accumulator (ADR-027).
    ///
    /// Semantics:
    /// - `last_input` / `last_output` are **always** overwritten with the
    ///   raw Provider values, including zero. This makes the snapshot
    ///   honestly reflect what the Provider returned (e.g. when
    ///   `prompt_tokens_reliable == false` and the local tokenizer
    ///   fallback would have produced a different number).
    /// - `total_input` only accumulates when `usage.prompt_tokens > 0`;
    ///   a Provider fallback does not silently pollute the running sum.
    /// - `total_output` always accumulates (Providers report completion
    ///   counts more reliably than prompt counts, and a zero here is
    ///   usually a true zero — e.g. an aborted streaming response).
    ///
    /// `last_active_at` is bumped and the meta file is rewritten on every
    /// call. Callers should invoke this once per LLM round-trip, not on
    /// every streaming event.
    pub fn accumulate_llm_usage(
        &self,
        usage: &UsageInfo,
        attribution: &ModelUsageAttribution<'_>,
    ) {
        self.apply_llm_usage(usage);
        self.apply_model_usage(usage, attribution);
        self.write_meta();
        // Hot field — the relay task coalesces these behind a 3 s cooldown.
        self.notify_state_change();
    }

    /// In-memory half of [`Self::accumulate_llm_usage`]: fold one call's
    /// usage into the token accumulator without touching storage.
    ///
    /// Split out so [`Self::record_llm_round`] can fold a whole LLM
    /// round-trip (tokens + speed + call count) and pay for exactly one
    /// meta write. See that method for the persistence invariant.
    fn apply_llm_usage(&self, usage: &UsageInfo) {
        if let Ok(mut guard) = self.tokens.lock() {
            // ADR-027 / ADR-066: the fold rules (zero-skip on input +
            // cache_read, `last_*` overwritten with raw Provider values)
            // live in `SessionTokens::folded_with_call` — the single owner
            // shared with the per-model detail fold and the Chat ledger.
            let prev = guard.clone().unwrap_or_default();
            *guard = Some(prev.folded_with_call(usage));
        }
    }

    /// In-memory fold of one call's usage into the per-model detail map
    /// (`SessionMeta.model_usage`) without touching storage.
    ///
    /// Mirrors the ADR-027 / ADR-066 zero-skip gate from
    /// [`Self::apply_llm_usage`] exactly (input + cache_read share the
    /// `prompt_tokens > 0` gate; output + cache_write always accumulate),
    /// so Σ detail entries == the `tokens` cumulative totals at every
    /// persist point — the store's upsert diff then maintains the
    /// agent-level `token_stats` aggregate against that invariant.
    ///
    /// Cost folding is poison-on-unknown: a fresh bucket takes the call's
    /// `cost_delta` (which may be `None`), an existing bucket only keeps a
    /// running cost while both sides are known; the first `None` contribution
    /// flips the bucket's cost to `None` permanently (until
    /// `rebuild_token_stats` / a corrected attribution — "宁可 miss 也不估计").
    fn apply_model_usage(&self, usage: &UsageInfo, attribution: &ModelUsageAttribution<'_>) {
        let key = model_usage_key(attribution.provider_id, attribution.model_id);
        if let Ok(mut guard) = self.model_usage.lock() {
            let map = guard.get_or_insert_with(Default::default);
            acowork_core::session_meta::fold_model_usage_entry(
                map,
                &key,
                usage,
                attribution.cost_delta,
            );
        }
    }

    /// Persist a compaction LLM call's raw `usage` into the session token
    /// accumulator.
    ///
    /// Unlike [`Self::accumulate_llm_usage`], this method does **not** overwrite
    /// `last_input` with the compaction LLM's `prompt_tokens`. The compaction
    /// LLM was given the **full pre-compaction history** plus a summary
    /// instruction as input, so its prompt size is unrepresentative of the
    /// post-compaction session state — overwriting `last_input` would inflate
    /// the displayed context usage until the next main-dialog LLM call
    /// recalibrates it via `accumulate_llm_usage`.
    ///
    /// What this method does:
    /// - Accumulates `total_input` / `total_output` for billing/metrics parity
    ///   with main-dialog calls (the tokens really were spent, just on a
    ///   meta-call).
    /// - Preserves the previous `last_input` / `last_output` so the next
    ///   `emit_session_state()` push continues to reflect the most recent
    ///   user-facing LLM call.
    /// - Writes meta and notifies the state relay so the cumulative totals
    ///   appear in the next `SessionStateChanged` push.
    ///
    /// **Caller contract**: invoke exactly once per successful compaction,
    /// after the summary LLM call returns and before
    /// [`Self::set_history_anchor`] (which anchors `last_input` to the
    /// post-compaction `history.token_count()`).
    pub fn accumulate_compaction_usage(
        &self,
        usage: &UsageInfo,
        attribution: &ModelUsageAttribution<'_>,
    ) {
        self.apply_model_usage(usage, attribution);
        if let Ok(mut guard) = self.tokens.lock() {
            // ADR-066: the `last_*` snapshot (and the cache breakdown that
            // belongs to it) is preserved — the fold primitive is the
            // single owner of that rule plus the totals gates.
            let prev = guard.clone().unwrap_or_default();
            *guard = Some(prev.folded_totals_preserving_last(usage));
        }
        self.write_meta();
        self.notify_state_change();
    }

    /// Anchor `last_input` to the post-compaction history size so the next
    /// `emit_session_state()` push reports the new (smaller) `usage_percent`
    /// **immediately**, without waiting for the next main-dialog LLM call.
    ///
    /// `new_tokens` typically comes from `history.token_count()` after
    /// `replace_middle_with_summary`. It is a **heuristic** local estimate,
    /// not a Provider-reported value — the next `accumulate_llm_usage()`
    /// call will overwrite it with the API's authoritative `prompt_tokens`
    /// for the next main dialog turn.
    ///
    /// Why this is needed:
    /// - `emit_session_state()` derives `context_usage.usage_percent` from
    ///   `tokens.last_input`. Before this anchor, that field still reflects
    ///   the pre-compaction LLM call's `prompt_tokens`, which is much
    ///   larger than the post-compaction history.
    /// - Without this anchor, the `SessionStateChanged` push sent via
    ///   `notify_state_change()` (triggered by `accumulate_compaction_usage`)
    ///   carries a stale, inflated percentage that contradicts the
    ///   standalone `ContextUsage` event also published at the same instant.
    ///   Frontends that key off `SessionStateChanged` then show a confusing
    ///   "70% before, 20% after next message" jump.
    ///
    /// `last_output` is set to 0 because there is no completion event
    /// associated with the compaction event itself; the summary's completion
    /// tokens were already counted into `total_output` by
    /// `accumulate_compaction_usage`.
    pub fn set_history_anchor(&self, new_tokens: u64) {
        if let Ok(mut guard) = self.tokens.lock() {
            // ADR-066: cache `total_*` fields are Provider-aggregated
            // metrics that must survive the anchor rewrite — the
            // post-compaction history size has no bearing on how many
            // tokens the previous LLM calls hit from cache.
            //
            // `last_cache_*` are zeroed in lock-step with `last_output`
            // = 0: there is no fresh per-turn cache breakdown until the
            // next `accumulate_llm_usage` call, mirroring the rationale
            // for `last_input` being overwritten by the anchor value.
            let (total_input, total_output, total_cache_read, total_cache_write) = guard
                .as_ref()
                .map(|t| {
                    (
                        t.total_input,
                        t.total_output,
                        t.total_cache_read,
                        t.total_cache_write,
                    )
                })
                .unwrap_or((0, 0, 0, 0));
            *guard = Some(SessionTokens {
                last_input: new_tokens,
                last_output: 0,
                total_input,
                total_output,
                last_cache_read: 0,
                last_cache_write: 0,
                total_cache_read,
                total_cache_write,
            });
        }
        self.write_meta();
        self.notify_state_change();
    }
}

// Send + Sync are auto-derived: all fields (String, Mutex<X: Send>,
// AtomicBool/AtomicU64, Instant, UnboundedSender, PathBuf) are Send + Sync.

/// Manual `Clone` so the struct can be cheaply captured into a spawned task
/// (e.g. session-end distillation that needs to call
/// [`Self::accumulate_llm_usage`] after the parent has already `.close()`d).
///
/// Each clone gets fresh `Mutex` / `Atomic` guards holding the same inner
/// value at the moment of cloning; later mutations on one clone are not
/// observed by another clone (the clone is a logical snapshot for read-only
/// purposes — callers must not mutate shared state from two clones
/// concurrently). The writer-thread channel sender is shared so any clone
/// can still append JSONL entries until the writer thread receives
/// `Shutdown`.
impl Clone for ConversationSession {
    fn clone(&self) -> Self {
        Self {
            session_id: self.session_id.clone(),
            agent_id: self.agent_id.clone(),
            created_at: self.created_at.clone(),
            current_title: std::sync::Mutex::new(
                self.current_title.lock().ok().and_then(|t| t.clone()),
            ),
            title_source: std::sync::Mutex::new(
                self.title_source.lock().ok().and_then(|s| *s),
            ),
            workspace_id: std::sync::Mutex::new(
                self.workspace_id.lock().ok().and_then(|w| w.clone()),
            ),
            model: std::sync::Mutex::new(self.model.lock().ok().and_then(|m| m.clone())),
            provider: std::sync::Mutex::new(self.provider.lock().ok().and_then(|p| p.clone())),
            account_id: std::sync::Mutex::new(self.account_id.lock().ok().and_then(|a| a.clone())),
            reasoning_effort: std::sync::Mutex::new(
                self.reasoning_effort.lock().ok().and_then(|r| r.clone()),
            ),
            temperature: std::sync::Mutex::new(self.temperature.lock().ok().and_then(|t| *t)),
            context_window: std::sync::Mutex::new(self.context_window.lock().ok().and_then(|c| *c)),
            shell_approval_threshold: std::sync::Mutex::new(
                self.shell_approval_threshold.lock().ok().and_then(|t| t.clone()),
            ),
            todos: std::sync::Mutex::new(self.todos.lock().ok().and_then(|t| t.clone())),
            tool_policy: std::sync::Mutex::new(
                self.tool_policy.lock().ok().and_then(|p| p.clone()),
            ),
            initiator: std::sync::Mutex::new(self.initiator.lock().ok().and_then(|u| u.clone())),
            visibility: std::sync::Mutex::new(self.visibility.lock().ok().and_then(|v| *v)),
            chat_session_id: std::sync::Mutex::new(self.chat_session_id.lock().ok().and_then(|c| c.clone())),
            aware_users: std::sync::Mutex::new(
                self.aware_users.lock().ok().map(|a| a.clone()).unwrap_or_default(),
            ),
            interveners: std::sync::Mutex::new(
                self.interveners.lock().ok().map(|i| i.clone()).unwrap_or_default(),
            ),
            tokens: std::sync::Mutex::new(self.tokens.lock().ok().and_then(|t| t.clone())),
            model_usage: std::sync::Mutex::new(
                self.model_usage.lock().ok().and_then(|m| m.clone()),
            ),
            llm_call_counter: std::sync::Mutex::new(
                self.llm_call_counter.lock().ok().and_then(|c| *c),
            ),
            perf: std::sync::Mutex::new(self.perf.lock().ok().and_then(|p| p.clone())),
            model_ratio: std::sync::Mutex::new(self.model_ratio.lock().ok().and_then(|r| *r)),
            message_count: AtomicU64::new(self.message_count.load(Ordering::Relaxed)),
            last_meta_write: std::sync::Mutex::new(
                self.last_meta_write
                    .lock()
                    .ok()
                    .map(|i| *i)
                    .unwrap_or_else(Instant::now),
            ),
            sender: self.sender.clone(),
            session_file_path: self.session_file_path.clone(),
            conversations_dir: self.conversations_dir.clone(),
            // ADR-106: the round side table is addressed by path, and the writer's
            // active-round tracking is *shared* (Arc) rather than snapshotted — a
            // clone must never be able to fork the round identity, since a second
            // tracker would silently drop the coordinates the single writer records.
            rounds_path: self.rounds_path.clone(),
            round_stamp: std::sync::Mutex::new(
                self.round_stamp.lock().ok().and_then(|s| s.clone()),
            ),
            active_round: Arc::clone(&self.active_round),
            // Shared, not snapshotted — see the field's note.
            records: Arc::clone(&self.records),
            config_change_tx: self.config_change_tx.clone(),
            state_change_tx: self.state_change_tx.clone(),
            config_version: AtomicU64::new(self.config_version.load(Ordering::Relaxed)),
            last_status: std::sync::Mutex::new(
                self.last_status
                    .lock()
                    .ok()
                    .map(|s| s.clone())
                    .unwrap_or_default(),
            ),
            last_ratio: std::sync::Mutex::new(
                self.last_ratio
                    .lock()
                    .ok()
                    .map(|r| *r)
                    .unwrap_or(crate::middleware::domain::token::counter::DEFAULT_RATIO),
            ),
            last_context_usage: std::sync::Mutex::new(
                self.last_context_usage
                    .lock()
                    .ok()
                    .map(|s| s.clone())
                    .unwrap_or_default(),
            ),
            pending_intents: std::sync::Mutex::new(
                self.pending_intents.lock().ok().map(|p| p.clone()).unwrap_or_default(),
            ),
            // Share the job-registry handle so clones can still project
            // background_shell_jobs into SessionState (UI refresh hooks stay
            // registered against the owning session id).
            shell_jobs: std::sync::Mutex::new(
                self.shell_jobs.lock().ok().and_then(|g| g.clone()),
            ),
            // ADR-067: the sections cache is owned per-session — each clone
            // starts empty and receives its own writes. Sharing it (Arc)
            // would require an Arc<Mutex<…>> for no benefit, since
            // `cache_context_usage_sections` always overwrites with the
            // latest value and the writer is single-threaded per session.
            last_context_usage_sections: std::sync::Mutex::new(None),
            // ADR-024: share the same Arc with the original — clones observe
            // future compaction writes from the writer thread exactly like
            // the parent does. This matches the comment above that the
            // sender is shared for the same reason.
            last_compaction_offset: self.last_compaction_offset.clone(),
            // A clone is a read-only snapshot: it never persists (see the
            // field's note and `Drop`).
            meta_owner: false,
        }
    }
}

impl Drop for ConversationSession {
    fn drop(&mut self) {
        // Only the owning instance persists. A clone is a snapshot taken at
        // clone time (the relays keep one alive to hold their channels
        // open), and it is dropped *after* the owner — persisting from it
        // would overwrite the row with that stale snapshot.
        if !self.meta_owner {
            return;
        }
        // Force-flush the final state to the meta file so the frontend sees
        // the correct message_count and last_active_at even if the last
        // `append_message` fell within the cooldown window.
        self.write_meta();
        // ADR-043: notify both relays so the final snapshots are published
        // before the channels are dropped. Best-effort - the receivers may
        // already be gone, in which case `send` is a silent no-op.
        // Empty session_id acts as a Drop sentinel - the relay falls back
        // to its own ConversationSession clone for the real snapshot.
        let _ = self.config_change_tx.send(ConfigChange {
            snapshot: acowork_core::mqtt_proto::SessionConfig::default(),
        });
        let _ = self.state_change_tx.send(StateChange {
            snapshot: acowork_core::mqtt_proto::SessionState::default(),
        });
    }
}
