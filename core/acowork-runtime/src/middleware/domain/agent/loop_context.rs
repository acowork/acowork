//! Context management for the AgentLoop.
//!
//! Extracted from loop_.rs (ADR-014 Phase 1).
//! Contains all methods related to context window management:
//! - Token budget calculation
//! - History trimming (5-level compression)
//! - LLM-based context compaction
//! - Model resolution for compaction/distillation
//! - Runtime config application (affects context limits)

use std::sync::Arc;

use acowork_core::providers::traits::Provider;

use crate::middleware::domain::agent::compression_constants::{
    MIN_COMPRESSION_RATIO, skill_recall_budget_tokens,
};
use crate::middleware::domain::agent::context::{
    ContextBuilder, count_chat_request_chars, patch_agent_totals, patch_perf, patch_session_totals,
};
use crate::middleware::domain::agent::loop_::{AgentLoop, ChunkEvent, CompactionCancelReason};
use crate::middleware::domain::agent::model_fallback::ModelRef;
use crate::middleware::domain::agent::session::session_manager::RuntimeConfigOverrides;

/// ADR-131 §3.3: the request head a compaction request reuses verbatim.
///
/// Only the stable part — system block(s), the wire tool list, and the request
/// parameters. The message body is not stored: it is rebuilt from the live
/// history up to the cut, which is what keeps the replayed prefix identical to
/// the last real request without copying the whole transcript every turn.
#[derive(Debug, Clone)]
pub(crate) struct RequestHead {
    system_messages: Vec<acowork_core::providers::traits::ChatMessage>,
    tools: Option<Vec<serde_json::Value>>,
    model: String,
    temperature: Option<f64>,
    /// ADR-131 §3.3: the remaining wire knobs of the last real request. They
    /// are replayed unchanged — a compaction call that overrides any of them
    /// stops being a prefix of the request the provider already cached.
    max_tokens: Option<u32>,
    reasoning_effort: Option<acowork_core::providers::traits::ReasoningEffort>,
    /// ADR-131 §3.3: replayed too, even though it is a top-level body field
    /// rather than part of the message prefix. It still decides which prompt
    /// template the provider renders (measured: sending `disabled` on the
    /// compaction call while the real call sent nothing dropped the hit rate
    /// from 98.5% to 0 — first byte already differed). A helper call may not
    /// pick its own mode, and it may not pick "off" for the summary either:
    /// the summary came back in the model's thinking voice both with and
    /// without it, so switching bought nothing and cost the cache.
    thinking_mode: Option<String>,
}

// ── Context compression thresholds ─────────────────────────────────────
// All *compression* percentages below are relative to the **effective
// usable input budget** (`AgentCore::context_trim_budget`, the single
// denominator: the resolved total context cap minus the model's output
// reserve — e.g. 250K cap + 32K output = 218K input budget).
//
// This is deliberately SEPARATE from the UI-facing `usage_percent` pushed in
// ContextUsageInfo, which the frontend reads as "used (input + output) /
// window total" (250K). The two never move together — see
// `compute_context_usage` in context.rs.
//
// ADR-011 tier scheme (revised 2026-09: FIFO/emergency trim deleted by
// ADR-061, so the early tiers lost their original purpose):
//   WARN      → informational log only (70%). No action — the old 70%
//               pre-trim FORCED a full LLM summary before appending tool
//               results; with the 5-level plan (which folds/trims tool
//               results progressively and guarantees a fit at level 5) that
//               early compaction was premature and is removed.
//   COMPACT   → the single automatic LLM compaction line (90%). Fired
//               pre-request and before appending tool results, measured on
//               the PROJECTED next-request input tokens (last API
//               `prompt_tokens` anchor + growth since) instead of raw
//               history tokens.
//   CRITICAL  → post-compaction sanity log only (95%) — kept as
//               documentation of the deleted emergency-trim safety net.
pub(crate) const CONTEXT_WARN_PERCENT: f64 = 70.0;
pub(crate) const CONTEXT_COMPACT_PERCENT: f64 = 90.0;
pub(crate) const CONTEXT_CRITICAL_PERCENT: f64 = 95.0;

// ── Summarization target ──────────────────────────────────────────

/// The `(provider, model)` a summarization call runs on.
///
/// One target only, and it is always the session's own model: ADR-131 §3.3.4
/// pins compaction there (the replayed request must hit a per-model prefix
/// cache), and session titles follow the same rule — a summarizer running on
/// some other model bills the transcript twice and answers in a different
/// voice. The provider id is allowed to be empty, meaning "the session
/// provider".
#[derive(Debug, Clone)]
pub(crate) struct SummaryTarget {
    pub provider_id: String,
    pub model_id: String,
}

impl AgentLoop {
    /// Update the LLM provider at runtime (e.g., after a `ModelSwitch`
    /// message rebuilds the Provider from the global cache).
    ///
    /// The current provider_id is tracked in `SessionState.provider`,
    /// which the ModelSwitch handler updates before invoking this method.
    pub fn update_provider(
        &mut self,
        new_provider: Arc<dyn Provider>,
        model: String,
        provider_id: Option<String>,
    ) {
        // `self.core` is an owned `AgentCore` (per-session clone), so we
        // can mutate it directly. The optional `provider_id` is kept as
        // a parameter for caller compatibility but is now persisted on
        // `SessionState.provider` instead of on `AgentCore`.
        self.core.update_provider(new_provider, model);
        let _ = provider_id;
    }

    /// ADR-047 (amended): apply the deferred LLM-side effects when the
    /// session-config version has advanced since the last poll.
    ///
    /// The Gateway persists `PUT /sessions/{sid}/config` immediately (which
    /// bumps `ConversationSession::config_version`), but the runtime side —
    /// provider rebuild, reasoning_effort sync, context-window refresh — must
    /// land at a safe point. There are two kinds of safe point and this method
    /// is called at both:
    ///
    /// - the **turn boundary**: the top of the SessionTask main loop and every
    ///   pre-run site (inbound handling, debug resume, RetryTurn). This also
    ///   covers the startup poll that rebuilds a provider created against an
    ///   empty cache (the Bug B fix — `last_config_version` starts at 0, so
    ///   the first poll always applies).
    /// - the **iteration boundary**: the top of `run_inner`'s loop, so a
    ///   model / provider / effort change made WHILE a long turn is running
    ///   reaches the next LLM call. Before this, the only way to apply a
    ///   setting mid-turn was to stop the turn — and stopping an
    ///   intent-responder turn ends it as `aborted` and permanently closes the
    ///   peer's mailbox request, breaking the intent exchange.
    ///
    /// "Next LLM call" means the next ITERATION's call: an in-flight request,
    /// its retry sequence, or a long-running tool execution finishes on the
    /// provider it started with — the swap point is deliberately where no
    /// request is outstanding.
    ///
    /// Idempotent: a no-op while the version is unchanged, which costs one
    /// atomic load — cheap enough to poll every iteration. Workspace switches
    /// are NOT handled here by design: they arrive on the separate
    /// `SetWorkDir` channel and stay turn-scoped.
    pub(crate) fn apply_pending_config_effects(
        &mut self,
        context_builder: &mut ContextBuilder,
    ) {
        // Hot path (unchanged version): read through a shared borrow — no
        // `Arc` clone, just one atomic load and an integer compare.
        let Some(conv) = self.session.conversation.as_ref() else {
            return;
        };
        let current_version = conv.config_version();
        if current_version == self.last_config_version {
            return;
        }
        let snapshot = conv.config_snapshot();
        let session_id = self
            .session_core
            .session_id
            .clone()
            .unwrap_or_default();
        tracing::info!(
            session_id = %session_id,
            old_version = self.last_config_version,
            new_version = current_version,
            "config version changed, applying LLM-side effects"
        );
        // `prev` is taken out (the snapshot is `Default`) so `apply_llm_effects`
        // can hold `&mut self` without aliasing the tracked snapshot.
        let prev = std::mem::take(&mut self.last_config_snapshot);
        crate::middleware::domain::agent::session_config::llm_effects::apply_llm_effects(
            self,
            context_builder,
            &snapshot,
            &prev,
        );
        self.last_config_snapshot = snapshot;
        self.last_config_version = current_version;
    }

    /// Apply runtime config overrides from Gateway.
    pub fn apply_runtime_config(&mut self, overrides: &RuntimeConfigOverrides) {
        self.core.apply_runtime_config(overrides);
        // Sync the session's cached temperature so emit_session_state()
        // reflects the new override immediately.  Without this,
        // session.temperature() returns the old resolved value (always
        // Some), blocking the fallback chain from reaching the new
        // temperature_override.
        if overrides.temperature.is_some() {
            self.session.set_temperature(overrides.temperature);
        }

        // If context_window changed, push updated context_usage immediately
        // so the frontend status panel and context-usage popup reflect the
        // new cap without waiting for the next LLM response.
        if overrides.context_window.is_some() {
            let model_name = self.resolve_current_model(None);
            if let Some((caps, effective_window, effective_usable)) =
                self.effective_context_budget(&model_name)
            {
                let total_tokens = self.session.history.token_count();
                // UI percent denominator = window TOTAL (incl. output), not
                // the input budget — see compute_context_usage doc. The
                // compaction threshold lives on projected input vs
                // effective_usable and is NOT shown here.
                let percent = if effective_window > 0 {
                    ((total_tokens as f64 / effective_window as f64) * 100.0).min(100.0) as u8
                } else {
                    0
                };
                // Pull cumulative session totals (in/out + cache) so the frontend
                // status panel can render session-level Total Input /
                // Total Output / Cache Read / Cache Write alongside the
                // per-turn figures.  ADR-066 §2 routes all four cumulative
                // session fields through `patch_session_totals`.
                let session_tokens = self.session.conversation.as_ref().and_then(|c| c.tokens());
                let ctx_info = acowork_core::protocol::ContextUsageInfo {
                    context_window: effective_window,
                    input_tokens: total_tokens,
                    output_tokens: 0,
                    total_tokens,
                    max_input_tokens: caps.max_input_tokens,
                    usable_context: effective_usable,
                    usage_percent: percent,
                    // Cumulative session fields default to None —
                    // patched below via the shared helper.
                    total_input_tokens: None,
                    total_output_tokens: None,
                    // ADR-028 / ADR-066: agent-scoped cumulative tokens + cache
                    // totals are snapshotted from AtomicU64 counters below.
                    agent_total_input_tokens: None,
                    agent_total_output_tokens: None,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    total_cache_read_tokens: None,
                    total_cache_write_tokens: None,
                    agent_total_cache_read_tokens: None,
                    agent_total_cache_write_tokens: None,
                    sections: None,
                    // No LLM call here — context_window override only.
                    iteration: None,
                    avg_tps: None,
                    avg_ttft_ms: None,
                };
                tracing::info!(
                    context_window = effective_window,
                    total_tokens,
                    usage_percent = percent,
                    "Pushing immediate context_usage after context_window config change"
                );
                // ADR-028 + ADR-066: snapshot the agent-scoped counters and
                // patch the session totals in one place so the three push
                // paths can never drift.
                let mut ctx_info = ctx_info;
                if let Some(t) = session_tokens {
                    patch_session_totals(&mut ctx_info, &t);
                }
                // ADR-028 / ADR-066: same centralised patcher as the live
                // LLM-call push, so the config-change and post-compaction
                // pushes never drift from the main path either.
                patch_perf(
                    &mut ctx_info,
                    self.session.conversation.as_ref().and_then(|c| c.perf()).as_ref(),
                );
                patch_agent_totals(&mut ctx_info, self.core.agent_token_totals());
                let _ = self
                    .session_core
                    .try_send_chunk(ChunkEvent::ContextUsage(ctx_info));
            }
        }
    }

    /// Get the context window budget for history trimming.
    ///
    /// Resolves the effective budget through the ADR-074 chain — session
    /// meta override (Layer 0) → agent_config (Layer 1) → manifest
    /// (Layer 2) → DEFAULT_CONTEXT_WINDOW (Layer 3) → min(model window) —
    /// then clamps to the model's actual context window capacity.
    /// Falls back to config.history_max_tokens when model capabilities
    /// are unavailable.
    pub(crate) fn context_trim_budget(&self, model_name: &str) -> u64 {
        let resolved = self.resolved_effective_context_window(model_name);
        self.core
            .context_trim_budget_with(Some(resolved), model_name, self.current_provider())
    }

    /// ADR-074: resolve this session's effective context window through the
    /// single pure resolution point (§3.2). Layer 0 (session meta override)
    /// is read from `ConversationSession` — the same in-memory mirror of the
    /// persisted value — and computed fresh on every call (never cached), so
    /// agent-layer changes always reach sessions without an override.
    fn resolved_effective_context_window(&self, model_name: &str) -> u64 {
        let session_override = self.session.conversation().and_then(|c| c.context_window());
        let caps = self.model_caps(model_name);
        crate::middleware::domain::agent::session_config::resolve_effective_context_window(
            session_override,
            self.core.context_window_override,
            self.core.manifest_context_window,
            caps.as_ref(),
        )
    }

    /// Resolve the effective (clamped) context budget for **display** and
    /// threshold checks in this file.
    ///
    /// Returns `(caps, effective_window, effective_usable)` if model
    /// capabilities are available, otherwise `None`.
    ///
    /// `effective_window` is the user-facing **total context length** shown
    /// in the UI: the ADR-074 resolved cap (session meta → agent_config →
    /// manifest → DEFAULT_CONTEXT_WINDOW) already clamped to the model
    /// window, so a 250K setting stays 250K on screen (never 218K). It is
    /// also the display percent denominator ("used incl. output / window
    /// total").
    /// `effective_usable` is the runtime input budget from
    /// [`Self::context_trim_budget`] (resolved cap − output reserve) — the
    /// single denominator for the compaction thresholds only.
    pub(crate) fn effective_context_budget(
        &self,
        model_name: &str,
    ) -> Option<(acowork_core::protocol::ModelCapabilitiesInfo, u64, u64)> {
        let caps = self.model_caps(model_name)?;
        // Display window follows the SAME ADR-074 resolution chain as the
        // trim budget (session meta → agent_config → manifest →
        // DEFAULT_CONTEXT_WINDOW → min(model window)), so the frontend
        // shows the session-effective "context length" (e.g. 96K) instead
        // of the model's raw window (1M) when a cap is configured.
        let effective_window = self.resolved_effective_context_window(model_name);
        let effective_usable = self.core.context_trim_budget_with(
            Some(effective_window),
            model_name,
            self.current_provider(),
        );
        Some((caps, effective_window, effective_usable))
    }

    /// Push a post-compact `ContextUsage` snapshot (history size changed; no
    /// new dialog LLM call). Shared by the LLM-summary path and the chat
    /// fold+slide path so the usage ring drops without waiting for the next
    /// turn.
    pub(crate) fn push_post_compact_context_usage(&mut self, model_name: &str) {
        let Some((caps, effective_window, effective_usable)) =
            self.effective_context_budget(model_name)
        else {
            return;
        };
        let total_tokens = self.session.history.token_count();
        // Same decoupling as compute_context_usage: display percent over
        // window TOTAL; thresholds use effective_usable (input).
        let usage_percent = if effective_window > 0 {
            ((total_tokens as f64 / effective_window as f64) * 100.0).min(100.0) as u8
        } else {
            0
        };
        let session_tokens = self.session.conversation.as_ref().and_then(|c| c.tokens());
        let mut ctx_info = acowork_core::protocol::ContextUsageInfo {
            context_window: effective_window,
            input_tokens: total_tokens,
            output_tokens: 0,
            total_tokens,
            max_input_tokens: caps.max_input_tokens,
            usable_context: effective_usable,
            usage_percent,
            total_input_tokens: None,
            total_output_tokens: None,
            agent_total_input_tokens: None,
            agent_total_output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            total_cache_read_tokens: None,
            total_cache_write_tokens: None,
            agent_total_cache_read_tokens: None,
            agent_total_cache_write_tokens: None,
            sections: None,
            // No dialog LLM call on this path — do not bump iteration /
            // tps / ttft; preserve persisted perf via patch_perf below.
            iteration: None,
            avg_tps: None,
            avg_ttft_ms: None,
        };
        if let Some(t) = session_tokens {
            patch_session_totals(&mut ctx_info, &t);
        }
        patch_perf(
            &mut ctx_info,
            self.session.conversation.as_ref().and_then(|c| c.perf()).as_ref(),
        );
        patch_agent_totals(&mut ctx_info, self.core.agent_token_totals());
        let _ = self
            .session_core
            .try_send_chunk(ChunkEvent::ContextUsage(ctx_info));
    }

    /// Projected size of the NEXT chat-request input, in API-counted tokens.
    ///
    /// `history.token_count()` is anchored to the last reliable API
    /// `prompt_tokens` (the whole request — history + system prompt + tool
    /// schemas — as the provider counts it, see
    /// [`Self::process_llm_response_usage`]), so it already is what the
    /// provider will count; newly appended messages are estimated on top
    /// as `chars / ratio`. No separate "overhead" term exists.
    pub(crate) fn projected_input_tokens(&self) -> u64 {
        self.session.history.token_count()
    }

    /// Projected input INCLUDING not-yet-appended tool results (measured
    /// before they land in history).
    pub(crate) fn projected_input_tokens_with(&self, pending_extra_tokens: u64) -> u64 {
        self.projected_input_tokens()
            .saturating_add(pending_extra_tokens)
    }

    /// Absolute token count at which compaction fires: `CONTEXT_COMPACT_PERCENT`
    /// (90%) of the single input budget. When this is crossed the agent runs
    /// the 5-level plan BEFORE the next LLM request.
    pub(crate) fn compact_threshold_tokens(&self, model_name: &str) -> u64 {
        let budget = self.context_trim_budget(model_name);
        ((budget as f64 * (CONTEXT_COMPACT_PERCENT / 100.0)) as u64).min(budget)
    }

    /// Whether the projected next-input is at/over the compaction line.
    pub(crate) fn projected_exceeds_compact_threshold(
        &self,
        model_name: &str,
        pending_extra_tokens: u64,
    ) -> bool {
        self.projected_input_tokens_with(pending_extra_tokens)
            >= self.compact_threshold_tokens(model_name)
    }

    /// Trim history to fit within the input budget.
    ///
    /// The budget comes from [`context_trim_budget`] — the resolved total
    /// context cap minus the model's output reserve (250K cap + 32K output
    /// → 218K input). `HistoryManager::max_tokens` is synced to the same
    /// value so downstream token accounting uses the correct threshold.
    ///
    /// ADR-061 §11.2: when history exceeds the budget, the ADR-061 v3
    /// 5-level compression plan is forced (level 5 is guaranteed to fit
    /// once the summary size is known — §19.5). Failure is explicit: the
    /// error propagates so the agent loop stops instead of continuing to
    /// grow the context (§11.3) — `history` is left untouched.
    ///
    /// When history is already within budget this is a no-op.
    pub(crate) async fn trim_history_to_budget(
        &mut self,
        model_name: &str,
    ) -> crate::model::error::Result<()> {
        let budget = self.context_trim_budget(model_name);

        // Sync HistoryManager::max_tokens to the actual model budget so
        // downstream token accounting uses the correct threshold. Without
        // this, max_tokens remains at the static config default (128K)
        // even after model switch, capabilities update, or
        // max_output_tokens change.
        self.session.history.set_max_tokens(budget);

        if self.session.history.token_count() > budget {
            self.compact_history_if_needed(model_name, true).await?;
        }
        Ok(())
    }


    /// Run LLM-based context compaction (5-level plan).
    ///
    /// ADR-061: FIFO / emergency trim are deleted; the 5-level plan
    /// (level-5 floor) covers every case and LLM failure is explicit —
    /// history is left untouched and the error is returned so callers stop
    /// the agent loop instead of continuing to grow an un-compactable
    /// context (2026-09-06 incident: the UI showed the error while the loop
    /// kept iterating).
    ///
    /// The single automatic trigger is 90% of the projected next-request
    /// input (see [`Self::compact_threshold_tokens`] /
    /// [`Self::projected_exceeds_compact_threshold`]); `force=true` bypasses
    /// the threshold for manual compression and absolute-budget guards.
    ///
    /// Returns `Ok(())` on success (or when no compaction was needed).
    pub(crate) async fn compact_history_if_needed(
        &mut self,
        model_name: &str,
        force: bool,
    ) -> crate::model::error::Result<()> {
        let budget = self.context_trim_budget(model_name);
        let current_tokens = self.session.history.token_count();

        if budget == 0 {
            return Ok(());
        }

        let usage_percent = (current_tokens as f64 / budget as f64) * 100.0;
        let projected = self.projected_input_tokens();

        // The single automatic compaction line: 90% of the input budget,
        // measured on the PROJECTED next-request input (history anchored to
        // the last API-counted prompt + estimated new messages).
        // `force=true` bypasses the threshold for manual compression and the
        // absolute-budget floor.
        if force || self.projected_exceeds_compact_threshold(model_name, 0) {
            // ADR-135 D24: a chat session is never LLM-summarized (memory
            // continuity + append-only disk). On the compact line it still
            // MUST land at ≤10%: fold prior-round tool results first (cheap
            // bytes back), then always shift the window. Folding alone is
            // forbidden — it already breaks the prefix cache, so stopping
            // there would pay the miss without reclaiming the window.
            // Disk JSONL is untouched; dropped/folded rows stay readable via
            // `chat_history_read(source=self)`.
            if self.session_core.chat_session {
                let fold = self.session.history.fold_tools_before_current_round();
                let dropped = self
                    .session
                    .history
                    .shift_window(1.0 - MIN_COMPRESSION_RATIO);
                let after_tokens = self.session.history.token_count();
                tracing::info!(
                    folded_rounds = fold.rounds_folded,
                    folded_tools = fold.folded_tool_ids.len(),
                    fold_before = fold.before_tokens,
                    fold_after = fold.after_tokens,
                    dropped,
                    current_tokens = after_tokens,
                    budget,
                    "Chat session: folded prior-round tools then shifted window to ≤10%"
                );
                // Re-anchor last_input so SessionState / usage_percent match
                // the shortened window (same duty as the LLM-compact path).
                if let Some(ref conversation) = self.session.conversation {
                    conversation.set_history_anchor(after_tokens);
                }
                // Manual compress (and auto mid-turn) need the ring to drop
                // without waiting for the next LLM call.
                self.emit_session_state();
                self.push_post_compact_context_usage(model_name);
                return Ok(());
            }

            tracing::info!(
                usage_percent = ?usage_percent,
                current_tokens,
                projected,
                threshold = self.compact_threshold_tokens(model_name),
                budget,
                force,
                "Triggering LLM compaction"
            );

            // Notify frontend that compaction has started (both manual and auto paths).
            let _ = self
                .session_core
                .try_send_chunk(ChunkEvent::CompactingStarted);

            // ADR-083: arm the per-compaction cancel slot. This must happen
            // BEFORE `CompactingStarted` is published, so the "cancel
            // compaction" button the frontend renders in response is already
            // bound to a live handle. `begin_compaction` swaps in a fresh
            // one-shot handle, so a `cancel()` that arrives before this point
            // targets the retired handle and is harmlessly discarded.
            let compaction_cancel = self.session_core.begin_compaction();

            // ADR-083: ONE end-to-end deadline for the compaction call
            // (§3.2). Established here, never re-armed per attempt — without
            // it, `provider_request_timeout_ms` (10 min) × `max_attempts` (3)
            // had no upper bound.
            let deadline = tokio::time::Instant::now() + self.core.config.timeouts.compaction();

            // ADR-131 §3.3: a compaction request replays the real request, so
            // the per-agent `prompts/summary.md` can no longer replace the system
            // prompt — doing that would change the first byte of the prefix and
            // throw the whole cache away. It overrides the compaction INSTRUCTION
            // instead (ADR-053): its body replaces `COMPACT_PROMPT` wholesale and
            // is delivered as the tail user message by `build_compaction_request`.
            //
            // The request input is the FULL history (ADR-061 §19.1: summarize
            // everything, then pick a retention level against the known summary
            // size). The cache win comes from the shape, not from shortening
            // the range — and retention is decided afterwards, so it cannot
            // influence what the summarizer sees.
            let Some(compaction_request) = self.build_compaction_request() else {
                return Err(crate::model::error::RuntimeError::Tool(
                    "Cannot compact: no previous request to replay".to_string(),
                ));
            };


            // ADR-131 §3.3/§3.3.4: the summary request replays the real
            // request to hit the provider's prefix cache, and the cache is
            // keyed per model — so compaction runs on the session's CURRENT
            // model only. An ADR-056 compact-model tier would pay full price
            // for the replayed transcript and leave a marker whose `model`
            // disagrees with the session (2026-12-11: a MiniMax session was
            // compacted through qwen3.6-flash). No call-phase fallback
            // either: a failure is explicit (ADR-061 §11.3), history stays
            // untouched, and the user retries.
            //
            // (post-2026-09-10: the resolved memory_provider is no longer
            // consumed here — compact summaries are not auto-written to
            // Grafeo. Memory persistence is delegated to the agent via the
            // `memory_store` tool, driven by `prompts/system.md` guidance.)
            let targets = [SummaryTarget {
                provider_id: self
                    .session
                    .provider()
                    .map(str::to_string)
                    .unwrap_or_default(),
                model_id: self.resolve_current_model(None),
            }];
            tracing::info!(
                provider_id = %targets[0].provider_id,
                model_id = %targets[0].model_id,
                "Compaction target resolved (session model only)"
            );

            // Track the successful target so the post-success bookkeeping
            // uses the model that actually ran.
            let mut succeeded: Option<(
                SummaryTarget,
                String,
                (String, acowork_core::providers::traits::UsageInfo, u32),
            )> = None;
            let mut last_err: Option<crate::model::error::RuntimeError> = None;
            // ADR-083: set when the loop stopped short of a summary because
            // of a cancel or the deadline (not because the model call erred).
            let mut cancel_reason: Option<CompactionCancelReason> = None;

            /// Outcome of the distill attempt under the ADR-083 guards.
            enum TierOutcome {
                Done((String, acowork_core::providers::traits::UsageInfo, u32)),
                Errored(crate::model::error::RuntimeError),
                Cancelled,
                TimedOut,
            }

            for (idx, target) in targets.iter().enumerate() {
                // A cancel that landed before the call starts is honoured
                // before any budget is spent.
                if compaction_cancel.is_cancelled() {
                    cancel_reason = Some(CompactionCancelReason::UserCancelled);
                    break;
                }
                // Deadline already exhausted → no call; classified as a
                // timeout below.
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    cancel_reason = Some(CompactionCancelReason::Timeout);
                    break;
                }
                // ADR-083: ONE end-to-end deadline — the single session-model
                // call gets whatever is left of it. (When the chain still had
                // several tiers, each remaining tier got an equal share so a
                // hang could not starve the rest; with one target the split
                // is the identity.)
                let tier_budget = remaining / (targets.len() - idx) as u32;

                // The session's own provider instance already serves the
                // session's model — no rebuild, no cross-provider hop.
                let (compact_provider, compact_model) =
                    (self.core.provider.clone(), target.model_id.clone());
                // ADR-131 §3.4: every attempt sends the same prefix (same system,
                // same tools, same cut) — only the instruction differs, so a retry
                // costs output tokens, not the transcript.
                let mut request = compaction_request.clone();
                request.model = compact_model.clone();
                let call = crate::middleware::domain::memory::episode_distill::compact_request_with_llm(
                    request,
                    compact_provider.as_ref(),
                );
                // ADR-083: race the LLM against the user's cancel and the
                // remaining budget. `biased` gives the cancel branch priority
                // on a dead heat — an explicit user request wins.
                let outcome = tokio::select! {
                    biased;
                    _ = compaction_cancel.cancelled() => TierOutcome::Cancelled,
                    r = tokio::time::timeout(tier_budget, call) => match r {
                        Ok(Ok(v)) => TierOutcome::Done(v),
                        Ok(Err(e)) => TierOutcome::Errored(e),
                        Err(_) => TierOutcome::TimedOut,
                    },
                };

                match outcome {
                    TierOutcome::Done((summary, usage, llm_rounds)) => {
                        tracing::info!(
                            target_provider = %target.provider_id,
                            target_model = %target.model_id,
                            summary_len = summary.len(),
                            llm_rounds,
                            completion_tokens = usage.completion_tokens,
                            reasoning_tokens = usage.reasoning_tokens,
                            cache_read_tokens = usage.cache_read_tokens,
                            cache_hit_percent = format_args!(
                                "{:.2}",
                                if usage.prompt_tokens > 0 {
                                    usage.cache_read_tokens as f64 * 100.0
                                        / usage.prompt_tokens as f64
                                } else {
                                    0.0
                                }
                            ),
                            "Compaction LLM call succeeded"
                        );
                        // The target answered: any earlier "unreachable"
                        // verdict was a transient condition, so lift it.
                        self.core.model_health.reprieve(&ModelRef::new(
                            Some(&target.provider_id),
                            &target.model_id,
                            None,
                        ));
                        succeeded =
                            Some((target.clone(), compact_model, (summary, usage, llm_rounds)));
                        break;
                    }
                    TierOutcome::Errored(e) => {
                        tracing::warn!(
                            target_provider = %target.provider_id,
                            target_model = %target.model_id,
                            error = %e,
                            "Compaction LLM call failed — history untouched (ADR-061)"
                        );
                        // No fallback target exists (the summary must run on
                        // the session model): every error — a timeout, a
                        // truncated answer, an empty one — surfaces as an
                        // explicit compaction failure. Nothing is written on
                        // any failure path, so quality-over-nothing holds.
                        last_err = Some(e);
                    }
                    TierOutcome::Cancelled => {
                        tracing::warn!(
                            target_provider = %target.provider_id,
                            "ADR-083: compaction cancelled by user — history untouched"
                        );
                        cancel_reason = Some(CompactionCancelReason::UserCancelled);
                        break;
                    }
                    TierOutcome::TimedOut => {
                        tracing::warn!(
                            target_provider = %target.provider_id,
                            target_model = %target.model_id,
                            tier_budget_ms = tier_budget.as_millis() as u64,
                            "ADR-083: compaction deadline expired — history untouched"
                        );
                        last_err = Some(crate::middleware::domain::memory::episode_distill::SummaryError::Timeout.into());
                    }
                }
            }

            // ADR-083: how the attempt ended decides the vocabulary the user
            // sees. No summary because the deadline ran out is a *timeout
            // cancellation* (retry), not a compaction failure — and it must
            // classify the same way whether the exhaustion was noticed by the
            // `remaining.is_zero()` guard above or by the call's budget
            // expiring.
            if succeeded.is_none()
                && cancel_reason.is_none()
                && tokio::time::Instant::now() >= deadline
            {
                cancel_reason = Some(CompactionCancelReason::Timeout);
            }

            // Whether the session-model attempt failed (no summary produced).
            // Empty/Truncated may still recover via tool-fold below.
            // Failure must abort the agent loop — see the tail of this fn.
            let mut compaction_failed = succeeded.is_none();

            match succeeded {
                Some((target, compact_model, (summary, usage, llm_rounds))) => {
                    // ADR-027 (revised for compaction): record raw Provider
                    // usage from the compaction summary call into the session
                    // token accumulator, but **do not** overwrite `last_input`
                    // with the summary LLM's `prompt_tokens`. The summary LLM
                    // was given the **full pre-compaction history** as input,
                    // so its prompt size is unrepresentative of the
                    // post-compaction session state — overwriting `last_input`
                    // would inflate the displayed context usage until the
                    // next main-dialog LLM call recalibrates it.
                    //
                    // `accumulate_compaction_usage` preserves `last_input` /
                    // `last_output` and only updates cumulative totals.
                    // `set_history_anchor` (called below after
                    // `replace_middle_with_summary`) re-anchors `last_input`
                    // to the post-compaction `history.token_count()`.
                    if let Some(ref conversation) = self.session.conversation {
                        // Per-model attribution: the target's provider wins; an
                        // empty `provider_id` means "session provider".
                        // Cost comes from the compact model's price table —
                        // `None` (no caps / no price) folds as unknown.
                        let provider_id = if target.provider_id.is_empty() {
                            conversation.provider()
                        } else {
                            Some(target.provider_id.clone())
                        };
                        let compact_caps =
                            self.core.model_caps(&compact_model, provider_id.as_deref());
                        conversation.accumulate_compaction_usage(
                            &usage,
                            &crate::middleware::domain::conversation::ModelUsageAttribution {
                                provider_id: provider_id.as_deref(),
                                model_id: Some(&compact_model),
                                cost_delta: compact_caps.as_ref().and_then(|c| {
                                    crate::middleware::domain::conversation::estimate_call_cost(c.cost.as_ref(), &usage)
                                }),
                            },
                        );
                    }
                    // ADR-028: also feed the agent-scoped counters so the
                    // agent-total line in Results Panel updates even if
                    // the session's persisted meta is still on disk.
                    self.core.accumulate_llm_usage(&usage);
                    // ADR-131 §3.5: only `<summary>` is produced now. The
                    // `<user_intent>` block is deleted — user messages above the cut
                    // survive verbatim and todo state travels as its own round, so
                    // nothing has to be re-extracted from a long history.
                    //
                    // `compact_request_with_llm` already validated the output
                    // and unwrapped the block: `summary` IS the sanitized body.
                    // Parsing it again would look for a `<summary>` tag that is
                    // no longer there and silently degrade to an empty marker
                    // (2026-12-11: the UI showed "(empty summary)").
                    let summary_text = summary.clone();
                    // ADR-061: summary first (input = full history), then
                    // pick the 5-level plan against the now-known summary
                    // size, then apply (§19.1). History is untouched when no
                    // plan fits the budget (§19.5).
                    //
                    // The marker carries the summary only: ADR-131 §3.5 retired
                    // `<user_intent>` — user constraints are carried by the
                    // retained user messages themselves (levels 1-4 keep them
                    // all), and by the `todo_write` round reinjected after the
                    // marker.
                    let marker_text = format!("<summary>{summary_text}</summary>");
                    // ADR-061 §19.3: the per-agent compression ratio threshold
                    // (Agent Setup panel, agent_config.json) replaces the
                    // built-in default; None → MIN_COMPRESSION_RATIO (0.90).
                    // This is the retention target, NOT the compaction trigger.
                    let min_ratio = self
                        .core
                        .compression_ratio_threshold
                        .unwrap_or(MIN_COMPRESSION_RATIO);
                    // ADR-060 v2 §5.4: the injected round must be persisted to
                    // JSONL AFTER `append_compaction_event` (so the synthetic
                    // rows land AFTER the compaction offset and the restorer
                    // picks them up on resume). Hoist it out of the apply
                    // match — the inner arm can only mutate it.
                    let mut injected_rounds_for_persistence: Vec<(
                        acowork_core::providers::traits::ChatMessage,
                        acowork_core::providers::traits::ChatMessage,
                    )> = Vec::new();
                    let (level, removed) = match self
                        .session
                        .history
                        .plan_compression(&marker_text, min_ratio)
                    {
                        Ok(plan) => {
                            let level = plan.level;

                            // ADR-060 v2 §5.4: snapshot the last todo_write
                            // round BEFORE `apply_compression` may remove it
                            // from history. We splice it back after the marker
                            // post-mutation if it is no longer in the
                            // retained tail.
                            let pending_todo_write_inject =
                                self.session.history.find_last_todo_write_round();

                            // Same reason, for `load_skill` bodies: the
                            // candidates must be read while they are still in
                            // `messages`. The *budget* cannot be — it is a
                            // function of the space compression frees, so it is
                            // computed after `apply_compression` below.
                            // Newest-first, one per distinct skill name.
                            let pending_skill_rounds =
                                self.session.history.find_latest_skill_rounds();

                            match self.session.history.apply_compression(plan, &marker_text, min_ratio) {
                                Ok(outcome) => {
                                    tracing::info!(
                                        level = outcome.level,
                                        original_tokens = outcome.original_tokens,
                                        new_tokens = outcome.new_tokens,
                                        compression_ratio = ?outcome.compression_ratio,
                                        removed_messages = outcome.removed_messages,
                                        "ADR-061: 5-level compression plan applied"
                                    );

                                    // ADR-060 v2 §5.4: idempotent — inject
                                    // skips if the round is already in the
                                    // retained tail (preserves cache hit +
                                    // avoids duplicate tool_call_id); splices
                                    // after the marker if removed. The
                                    // synthetic rows are persisted AFTER
                                    // `append_compaction_event` below (it
                                    // blocks until the compaction offset is
                                    // committed, so the subsequent
                                    // append_message_with_id commands land
                                    // AFTER it in the JSONL).
                                    //
                                    // `inject_round_after_marker`
                                    // returns `(tokens, injected)`: the
                                    // second element is `true` only when the
                                    // splice actually happened. We use it as
                                    // the JSONL persistence gate — skipping
                                    // the append_message_with_id calls when
                                    // the in-memory splice was skipped
                                    // prevents duplicate synthetic rows on
                                    // disk across consecutive compressions.
                                    if let Some((assistant, tool)) = pending_todo_write_inject {
                                        // ADR-060 v2 §5.4: idempotency is
                                        // enforced inside
                                        // `inject_round_after_marker`
                                        // by the `injected_round_call_ids`
                                        // gate. On the first compression of a
                                        // session with a todo_write round, it
                                        // splices and signals `injected=true`,
                                        // and the caller persists the synthetic
                                        // rows to JSONL below. On every
                                        // subsequent compression the gate
                                        // refuses re-injection — preventing
                                        // unbounded JSONL duplication.
                                        let (_, injected) = self
                                            .session
                                            .history
                                            .inject_round_after_marker(
                                                assistant.clone(),
                                                tool.clone(),
                                            );
                                        if injected {
                                            injected_rounds_for_persistence
                                                .push((assistant, tool));
                                        }
                                    }

                                    // ADR-094 follow-up: carry loaded SKILL.md
                                    // bodies through the compaction too, within
                                    // the adaptive-then-capped recall budget.
                                    //
                                    // The budget is measured on the
                                    // POST-compression token count — that is
                                    // the state we are spending against —
                                    // while `budget` is the usable input budget
                                    // for this model (`context_trim_budget`).
                                    let skill_budget = skill_recall_budget_tokens(
                                        budget,
                                        self.session.history.token_count(),
                                    );
                                    let skill_rounds_to_inject = self
                                        .session
                                        .history
                                        .apply_skill_recall_budget(
                                            &pending_skill_rounds,
                                            skill_budget,
                                        );
                                    if !pending_skill_rounds.is_empty() {
                                        tracing::info!(
                                            candidates = pending_skill_rounds.len(),
                                            preserved = skill_rounds_to_inject.len(),
                                            skill_budget,
                                            "skill recall: carrying load_skill rounds \
                                             through compaction"
                                        );
                                    }
                                    for (assistant, tool) in skill_rounds_to_inject {
                                        let (_, injected) = self
                                            .session
                                            .history
                                            .inject_round_after_marker(
                                                assistant.clone(),
                                                tool.clone(),
                                            );
                                        if injected {
                                            injected_rounds_for_persistence
                                                .push((assistant, tool));
                                        }
                                    }

                                    (level, outcome.removed_messages)
                                }
                                Err(e) => {
                                    tracing::warn!(
                                        error = %e,
                                        "ADR-061: compression apply rejected, history untouched"
                                    );
                                    (level, 0)
                                }
                            }
                        }
                        Err(e) => {
                            tracing::warn!(
                                error = %e,
                                "ADR-061: no compression plan fits budget, history untouched"
                            );
                            (0, 0)
                        }
                    };

                    // Recompute usage after compaction (used both for the
                    // JSONL event payload and the stage-3 emergency check).
                    let new_tokens = self.session.history.token_count();
                    let new_usage = if budget > 0 {
                        (new_tokens as f64 / budget as f64) * 100.0
                    } else {
                        0.0
                    };

                    // Anchor `last_input` to the post-compaction history size
                    // so the next `emit_session_state()` push reports the new
                    // (smaller) `usage_percent` **immediately**, without
                    // waiting for the next main-dialog LLM call. The value is
                    // heuristic — it will be overwritten by the next
                    // `accumulate_llm_usage()` with the API's authoritative
                    // `prompt_tokens` — but the heuristic is good enough for
                    // the immediate StatusBar refresh and prevents the
                    // "stale 70% before, drops to 20% after next message"
                    // UX glitch.
                    //
                    // The anchor must run AFTER `replace_middle_with_summary`
                    // (so `history.token_count()` reflects the new state) and
                    // BEFORE `append_compaction_event` (so the JSONL event
                    // carries the post-anchor token state).
                    if let Some(ref conversation) = self.session.conversation {
                        conversation.set_history_anchor(new_tokens);

                        let meta = crate::middleware::domain::conversation::CompactionEventMeta {
                            // Range tracking is best-effort; we don't currently
                            // know the precise from/to entry ids without
                            // threading them through. Leaving them empty is
                            // acceptable — the restorer only needs the event's
                            // *position* in the log, not the id range.
                            compacted_from_id: String::new(),
                            compacted_to_id: String::new(),
                            level,
                            model: compact_model.clone(),
                            before_tokens: current_tokens,
                            after_tokens: new_tokens,
                            llm_rounds,
                            mode: crate::middleware::domain::conversation::CompactionMode::Llm,
                            rounds_folded: 0,
                            folded_tool_ids: Vec::new(),
                        };
                        // Sync handshake — the writer has seeked, written the
                        // compaction entry, and updated `last_compaction_offset`
                        // by the time this returns. The subsequent
                        // `append_message_with_id` calls for the injected
                        // round therefore land AFTER the compaction offset in
                        // the JSONL, so the restorer picks them up on resume.
                        conversation.append_compaction_event(&marker_text, meta);

                        // ADR-060 v2 §5.4: persist the injected round to JSONL
                        // so the canonical todo state survives a process
                        // restart. Without these rows the restorer would find
                        // only the compaction marker post-restart (everything
                        // pre-compact is skipped), and the next chat round
                        // would lose its todo reference.
                        //
                        // The format mirrors the normal chat flow's
                        // `tool_call` / `tool_result` rows (loop_tools.rs:1100)
                        // so the restorer can merge them identically on
                        // resume — `tool_call` rows fold into the previous
                        // assistant's `tool_calls` list (or synthesize an
                        // empty assistant if none exists), and `tool_result`
                        // rows become standalone Tool messages whose
                        // `tool_call_id` matches the assistant's tool_calls
                        // (verified by the orphan-tool sanitiser).
                        if !injected_rounds_for_persistence.is_empty() {
                            for (assistant, tool) in &injected_rounds_for_persistence {
                                if let Some(tool_calls) = &assistant.tool_calls {
                                    for tc in tool_calls {
                                        let call_meta = serde_json::json!({
                                            "tool_name": tc.function.name,
                                            "tool_call_id": tc.id,
                                        });
                                        let call_id =
                                            format!("inject-call-{}", uuid::Uuid::new_v4().simple());
                                        conversation.append_message_with_id(
                                            "tool_call",
                                            &tc.function.arguments,
                                            Some(call_meta),
                                            Some(call_id),
                                        );
                                    }
                                }
                                let result_meta = serde_json::json!({
                                    "tool_call_id": tool
                                        .tool_call_id
                                        .clone()
                                        .unwrap_or_default(),
                                    // Fall back to the caller's own tool name,
                                    // never a hardcoded one: this path now
                                    // carries both todo_write and load_skill
                                    // rounds, and a mislabelled row would make
                                    // the restorer fold the result into the
                                    // wrong assistant.
                                    "tool_name": tool
                                        .name
                                        .clone()
                                        .or_else(|| {
                                            assistant
                                                .tool_calls
                                                .as_ref()
                                                .and_then(|tcs| tcs.first())
                                                .map(|tc| tc.function.name.clone())
                                        })
                                        .unwrap_or_default(),
                                });
                                let result_id = format!(
                                    "inject-result-{}",
                                    uuid::Uuid::new_v4().simple()
                                );
                                conversation.append_message_with_id(
                                    "tool_result",
                                    &tool.content,
                                    Some(result_meta),
                                    Some(result_id),
                                );
                            }
                            injected_rounds_for_persistence.clear();

                            // Synchronous flush — blocks until the writer
                            // thread has physically committed the synthetic
                            // rows above. Without this, a process restart
                            // immediately after compaction could race the
                            // writer and lose the round. One flush for the
                            // whole batch: skill recall can persist N rounds,
                            // and each individual row is already ordered
                            // behind the compaction offset.
                            if let Err(e) = conversation.flush_pending().await {
                                tracing::warn!(
                                    error = %e,
                                    "ADR-060 v2: flush_pending after inject failed — restart may not see injected round"
                                );
                            }
                        }
                    }

                    // Compaction no longer writes the summary to Grafeo (was:
                    // `EpisodeDistiller::write_summary_to_provider`). Memory
                    // persistence is delegated to the agent itself — see
                    // `prompts/system.md` for the prompt guidance asking the
                    // LLM to call `memory_store` when a task is complete.
                    // The summary still replaces the in-memory history slice
                    // above, so the next LLM call sees a compact context.
                    tracing::debug!(
                        session_id = %self
                            .session
                            .conversation
                            .as_ref()
                            .map(|c| c.session_id())
                            .unwrap_or(""),
                        summary_len = summary.len(),
                        "compaction summary not auto-written to Grafeo; agent must call memory_store to persist"
                    );

                    // Mark session as compacted (zero new messages since compaction)
                    self.session.is_compacted = true;

                    // ADR-051 P3 maintenance tasks (generalization / history
                    // compression / relationship auto-generation) were all
                    // removed: semantic-layer promotion happens exclusively in
                    // the EpisodicDistiller background step (ADR-068
                    // single-producer rule, gated by [memory.distiller].
                    // enabled). Nothing runs inline after compaction.
                    tracing::info!(
                        removed,
                        summary_len = summary.len(),
                        before_tokens = current_tokens,
                        after_tokens = new_tokens,
                        before_usage = ?usage_percent,
                        after_usage = ?new_usage,
                        "LLM compaction completed"
                    );

                    // Stage 3: 95% → the 5-level plan already guarantees
                    // post-compaction size ≤ budget (apply validates
                    // projected ≤ budget; level 5 is the floor — §19.5).
                    // Usage ≥ CRITICAL here simply means the conversation
                    // is still large after a successful level-1..7 fit;
                    // emergency trim is deleted (ADR-061 §11) and the next
                    // 80% trigger will re-compact when needed.
                    if new_usage >= CONTEXT_CRITICAL_PERCENT {
                        tracing::warn!(
                            after_usage = ?new_usage,
                            "Post-compaction usage still >= CONTEXT_CRITICAL_PERCENT (within budget; no emergency trim)"
                        );
                    }
                }
                None => {
                    // Cancel / deadline: history untouched (ADR-083).
                    // Empty / Truncated: deterministic tool-fold fallback —
                    // fold tool results oldest-first until tokens ≤
                    // window × (1 − compression_ratio). Success is still a
                    // compaction success (UI card + CompactingEnded) with
                    // empty summary text and fold metadata. Other LLM
                    // errors stay hard failures (ADR-061 §11.3).
                    let fold_eligible = cancel_reason.is_none()
                        && last_err.as_ref().is_some_and(|e| {
                            matches!(
                                e,
                                crate::model::error::RuntimeError::Summary(
                                    crate::middleware::domain::memory::episode_distill::SummaryError::Empty(_)
                                        | crate::middleware::domain::memory::episode_distill::SummaryError::Truncated
                                )
                            )
                        });
                    if fold_eligible {
                        let min_ratio = self
                            .core
                            .compression_ratio_threshold
                            .unwrap_or(MIN_COMPRESSION_RATIO);
                        let window = self.session.history.max_tokens();
                        let target = ((window as f64) * (1.0 - min_ratio)).floor() as u64;
                        let report = self.session.history.fold_tools_to_target(target);
                        // Persist folded ids whenever anything changed so
                        // restore can re-apply placeholders (JSONL still
                        // holds the full tool bodies).
                        if report.rounds_folded > 0
                            && let Some(ref conversation) = self.session.conversation
                        {
                            conversation.set_history_anchor(report.after_tokens);
                            let meta = crate::middleware::domain::conversation::CompactionEventMeta {
                                compacted_from_id: String::new(),
                                compacted_to_id: String::new(),
                                level: 0,
                                model: targets[0].model_id.clone(),
                                before_tokens: report.before_tokens,
                                after_tokens: report.after_tokens,
                                llm_rounds: 0,
                                mode: crate::middleware::domain::conversation::CompactionMode::ToolFold,
                                rounds_folded: report.rounds_folded,
                                folded_tool_ids: report.folded_tool_ids.clone(),
                            };
                            conversation.append_tool_fold_compaction_event(meta);
                        }
                        if report.reached_target {
                            tracing::warn!(
                                error = %last_err.as_ref().map(|e| e.to_string()).unwrap_or_default(),
                                rounds_folded = report.rounds_folded,
                                before_tokens = report.before_tokens,
                                after_tokens = report.after_tokens,
                                target_tokens = target,
                                "LLM compaction failed — tool-fold fallback reached target"
                            );
                            compaction_failed = false;
                            self.session.is_compacted = true;
                            tracing::info!(
                                rounds_folded = report.rounds_folded,
                                before_tokens = report.before_tokens,
                                after_tokens = report.after_tokens,
                                "Tool-fold compaction completed"
                            );
                        } else {
                            tracing::error!(
                                error = %last_err.as_ref().map(|e| e.to_string()).unwrap_or_default(),
                                rounds_folded = report.rounds_folded,
                                before_tokens = report.before_tokens,
                                after_tokens = report.after_tokens,
                                target_tokens = target,
                                model_id = %targets[0].model_id,
                                "LLM compaction failed and tool-fold could not reach target — treating as failure"
                            );
                        }
                    } else if cancel_reason.is_none() {
                        tracing::error!(
                            error = %last_err.as_ref().map(|e| e.to_string()).unwrap_or_default(),
                            model_id = %targets[0].model_id,
                            "ADR-061: LLM compaction failed — history untouched (no fold-eligible error)"
                        );
                    }
                }
            }

            // ADR-083: the end event now carries the outcome. Success keeps
            // `CompactingEnded`; every non-success path emits
            // `CompactionCancelled { reason }` so the frontend can reset its
            // dual-state button and pick the matching toast.
            let end_event = if compaction_failed {
                ChunkEvent::CompactionCancelled {
                    reason: cancel_reason.unwrap_or(CompactionCancelReason::Failed),
                }
            } else {
                ChunkEvent::CompactingEnded
            };
            let _ = self.session_core.try_send_chunk(end_event);

            // Re-emit the runtime session-state snapshot now that
            // `last_input` reflects the post-compaction history size (via
            // `set_history_anchor` above). Without this call, the
            // `SessionStateChanged` event published earlier in this flow
            // (by `accumulate_compaction_usage → notify_state_change`)
            // carries a stale, inflated `usage_percent` that contradicts
            // the standalone `ContextUsage` event below. Frontends that
            // key off `SessionStateChanged` (e.g. for the retained
            // `sessions/{sid}/state` topic) would otherwise show the old
            // percentage until the next main-dialog LLM call recalibrates.
            //
            // The standalone `ContextUsage(ctx_info)` push below carries
            // the same numeric value computed here from
            // `history.token_count()`, so the two channels stay consistent.
            self.emit_session_state();

            // Compute and send updated context usage after compaction.
            self.push_post_compact_context_usage(model_name);

            // Failure tail: the session-model attempt failed (no summary produced).
            // The CompactingEnded / session-state / ContextUsage events above
            // already fired so the UI is consistent — now signal the loop to
            // STOP. The caller (pre-request / post-append / absolute-budget
            // guard) propagates this out of the iteration; `decide_retry_action`
            // treats `CompactionFailed` as non-retryable → GiveUp → Idle, so
            // the agent never keeps looping with an un-compactable context.
            if compaction_failed {
                let detail = last_err.as_ref().map(|e| e.to_string()).unwrap_or_default();
                // ADR-083: a user cancel / deadline expiry is not a "failure".
                // History is untouched and the session returns to Idle so the
                // user can immediately retry with another model. The distinct
                // `CompactionCancelled` variant lets the manual-path caller
                // suppress the generic error bubble — the
                // `CompactionCancelled` chunk event already told the UI.
                return Err(match cancel_reason {
                    Some(reason) => crate::model::error::RuntimeError::CompactionCancelled(
                        format!("{reason:?}"),
                    ),
                    None => crate::model::error::RuntimeError::CompactionFailed(detail),
                });
            }
        } else if usage_percent >= CONTEXT_CRITICAL_PERCENT {
            // NOTE: this branch is unreachable today — CONTEXT_COMPACT_PERCENT
            // (90) < CONTEXT_CRITICAL_PERCENT (95), so any usage ≥ 95% enters
            // the compaction branch above first. It is kept as documentation
            // of the deleted Stage-3 emergency-trim safety net (ADR-061 §11):
            // the 5-level plan replaces it, and explicit failure (returned
            // `Err(CompactionFailed)`) replaces silent FIFO trimming.
            tracing::error!(
                usage_percent = ?usage_percent,
                current_tokens,
                budget,
                "Unexpected critical usage without compaction — unreachable; no emergency trim (ADR-061)"
            );
        }

        Ok(())
    }

    // ── Sub-methods extracted from execute_single_iteration (ADR-014 Phase 1) ──

    /// ① Budget pre-check — validate that the estimated token count is
    /// within budget before proceeding with the LLM call.
    ///
    /// Returns `Err(BudgetExceeded)` if budget is denied, otherwise `Ok(())`.
    /// Warnings are appended to history as system messages.
    pub(crate) fn check_budget_and_warn(&mut self) -> crate::model::error::Result<()> {
        use crate::middleware::domain::agent::budget_guard::BudgetCheckResult;
        use crate::middleware::domain::agent::session_state::SessionStatus;
        use acowork_core::providers::traits::{ChatMessage, MessageRole};

        let estimated_tokens = self.session.history.estimate_total_tokens() + 500; // +500 for new response
        match self.session.budget_guard.check(estimated_tokens) {
            BudgetCheckResult::Allowed => {}
            BudgetCheckResult::Exceeded { reason, action } => {
                tracing::warn!(reason = %reason, action = %action, "Budget exceeded");
                match action.as_str() {
                    "deny" => {
                        self.transition_status(SessionStatus::Idle);
                        return Err(crate::model::error::RuntimeError::BudgetExceeded(reason));
                    }
                    "warn" => {
                        self.session.history.append(ChatMessage {
                            role: MessageRole::User,
                            content: format!("[System Warning] {reason}"),
                            name: Some(
                    acowork_core::message_origin::INJECTED_NOTICE_NAME.to_string(),
                ),
                            ..Default::default()
                        });
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// ②.5 Build the chat request from context + history, including MCP tool merge.
    ///
    /// This consolidates: todo injection, context build, logging, and MCP tool
    /// merge into a single method so that `execute_single_iteration` reads as
    /// a high-level orchestration.
    pub(crate) fn build_chat_request(
        &mut self,
        context_builder: &mut crate::middleware::domain::agent::context::ContextBuilder,
        current_model: &str,
    ) -> acowork_core::providers::traits::ChatRequest {
        // ADR-060 v2: `set_todo_context` removed — todo state is carried by the
        // most recent real `todo_write` tool result in Block B history.
        // Framework identity, before anything else this turn: name + role come
        // from the live core (`agent_config.json` → `name`), so a rename — the
        // `self_evolve` action or the avatar panel, both through
        // `instance_identity::apply_name` — is visible on the very next turn.
        // `set_self_identity` is a no-op when the bytes did not change, so the
        // cached prefix stays stable across ordinary turns and pays exactly one
        // miss per rename.
        //
        // `include_name` is false when the package prose already names the agent
        // (a `system.md` that does): the section then carries only the rule, so
        // the prompt never states the same identity twice.
        let self_identity = crate::middleware::domain::agent::self_identity::SelfIdentity::from_core(&self.core);
        context_builder.set_self_identity(
            self_identity.render_section(!self_identity.is_named_in(context_builder.system_prompt())),
        );
        let caps = self.model_caps(current_model);
        let max_output_limit = self.max_output_tokens_limit(current_model);

        // Resolve reasoning_effort: read from per-session state (initialized from
        // the three-level priority chain in build_initial_session_state).
        // None  = provider does not support thinking control (frontend hides control).
        // Some(Auto) = provider supports it but no parameter sent to LLM (model decides).
        // Some(Low/Medium/High/...) = explicit level sent to LLM.
        // The fallback to caps.default_reasoning_effort is kept for safety in case
        // the session state was not initialized yet (e.g. direct AgentLoop usage).
        let reasoning_effort = self.session.reasoning_effort().cloned().or_else(|| {
            caps.as_ref()
                .and_then(|c| c.default_reasoning_effort.as_deref())
                .and_then(acowork_core::providers::traits::ReasoningEffort::from_str_loose)
        });
        // Clamp the level into the set the model actually declares
        // (models.dev `reasoning_options`). A level the model does not
        // support is answered with HTTP 400 by some vendors and silently
        // ignored by others; clamping keeps the request inside the
        // declared support set. The *persisted* session value keeps the
        // user's choice -- only the wire value is clamped.
        let reasoning_effort = reasoning_effort.map(|effort| {
            let supported = caps
                .as_ref()
                .and_then(|c| c.reasoning_efforts.as_deref())
                .unwrap_or_default();
            let clamped = effort.clamp_to_supported(supported);
            if clamped != effort {
                tracing::info!(
                    model = %current_model,
                    requested = %effort,
                    clamped = %clamped,
                    "reasoning effort clamped into the model's declared support set"
                );
            }
            clamped
        });
        context_builder.set_reasoning_effort(reasoning_effort);
        // Cache for emergency trim retry in call_llm_streaming_inner()
        // where context_builder is immutable.
        self.last_reasoning_effort = reasoning_effort;

        // Resolve thinking_mode (Anthropic: "extended" vs "adaptive")
        let thinking_mode = caps.as_ref().and_then(|c| c.thinking_mode.clone());
        context_builder.set_thinking_mode(thinking_mode.clone());
        self.last_thinking_mode = thinking_mode;

        // Resolve temperature via the per-agent chain:
        //   agent_config.json (Layer 1) → manifest default (Layer 2) → DEFAULT_TEMPERATURE (Layer 3).
        // Always set a concrete value on the builder so the ChatRequest reflects what
        // the model will actually receive, and so the value shown in the status panel
        // matches the request payload.
        let temperature = self
            .session
            .temperature()
            .or(self.core.temperature_override)
            .or(self.core.manifest_temperature)
            .unwrap_or(crate::model::config::DEFAULT_TEMPERATURE);
        context_builder.set_temperature(Some(temperature));
        // ADR-104: the agent-level output ceiling (agent_config.json,
        // manifest-seeded). `None` = the Gateway capability decides below.
        context_builder.set_max_output_tokens(self.core.max_output_tokens_override);

        let mut chat_request = context_builder.build(
            &self.session.history,
            // ADR-060 §5.5 erratum: no Block D arg — the current user
            // message is carried by Block B's tail (history).
            caps.as_ref(),
            max_output_limit,
        );

        tracing::info!(
            request_messages_count = chat_request.messages.len(),
            request_model = %chat_request.model,
            request_max_tokens = ?chat_request.max_tokens,
            request_tools_count = chat_request.tools.as_ref().map(|t| t.len()).unwrap_or(0),
            history_tokens = self.session.history.token_count(),
            "Built chat request for LLM (after preemptive trim)"
        );

        // Inject MCP server tool definitions into the LLM request.
        //
        // `chat_request.tools` contains built-in tool definitions from
        // `tool_definitions` (set at startup, does not include MCP tools).
        // MCP server tools live separately in `self.core.mcp_tools` and must
        // be injected here before each LLM call.
        //
        // We iterate `self.core.mcp_tools` directly — NOT `self.core.all_tools`
        // filtered by name prefix — because `all_tools` mixes built-in tools
        // (self_evolve) with MCP server tools, and filtering by
        // "mcp_" prefix would re-inject built-in tools and cause
        // "Tool names must be unique" 400 errors.
        if let Some(ref mut tools) = chat_request.tools
            && let Some(ref mcp_tools) = self.core.mcp_tools
        {
            for tool in mcp_tools {
                let spec = tool.spec();
                let val = serde_json::to_value(&spec).unwrap_or_default();
                tools.push(val);
            }
        }

        // Design 27 §6.5 R1 + §5.5.4 (plan 2b.3): two orthogonal gates on
        // the wire tool set. `intent_send` is hidden by ROLE — a responder
        // turn answers one request and hands the turn back (§7.1 keeps
        // ownership singular). `ask_user_question` is hidden by
        // ANSWERABILITY — only when the Gateway stamped the session as
        // having no human participant; a group-mention responder turn
        // still has humans to answer a card, so the tool stays (§5.5.4).
        // Unknown (`None`) fails open: keep the tool.
        {
            let hidden = hidden_tools_for_turn(
                self.pending_intent.is_some(),
                self.interactive_human(),
                self.turn_surface.panel_role.as_deref(),
            );
            if !hidden.is_empty()
                && let Some(tools) = chat_request.tools.as_mut()
            {
                tools.retain(|t| {
                    let name = t
                        .get("name")
                        .and_then(|v| v.as_str())
                        .or_else(|| {
                            t.get("function")
                                .and_then(|f| f.get("name"))
                                .and_then(|v| v.as_str())
                        })
                        .unwrap_or("");
                    !hidden.iter().any(|h| *h == name)
                });
            }
        }

        // LLM-perspective tool dump: AFTER builtin + MCP merge.
        // This is the most authoritative view of what the LLM actually sees
        // in the next provider call. tool_names is the literal contents of
        // the tools array sent on the wire.
        if let Some(ref tools) = chat_request.tools {
            let tool_names: Vec<String> = tools
                .iter()
                .filter_map(|t| {
                    t.get("name")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| {
                            t.get("function")
                                .and_then(|f| f.get("name"))
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string())
                        })
                })
                .collect();
            tracing::info!(
                request_tools_count = tool_names.len(),
                request_tool_names = ?tool_names,
                "LLM tools schema (after builtin + MCP merge) -- exact wire payload"
            );
        }

        // Compute total input chars for next round's token ratio calibration.
        self.last_input_chars = count_chat_request_chars(&chat_request);

        // Inject transient tool results from the previous iteration
        // (ADR-032 C3a — preserved for future tools that need one-shot
        // injection). ADR-052 removed the `context_retrieve` transient
        // path; the field is now only populated by hypothetical future
        // transient tools. Empty vec naturally skips.
        if !self.pending_transient_tool_msgs.is_empty() {
            let count = self.pending_transient_tool_msgs.len();
            chat_request
                .messages
                .append(&mut self.pending_transient_tool_msgs);
            debug_assert!(self.pending_transient_tool_msgs.is_empty());
            tracing::debug!(count, "Injected transient tool results into chat request");
        }

        // ADR-131 §3.3: remember the stable head (taken AFTER the MCP merge and
        // the role/answerability filters, so it matches the wire exactly). The
        // transient tool messages above are deliberately excluded — they are not
        // part of history and must never be replayed into a summary request.
        self.request_head = Some(RequestHead {
            system_messages: chat_request
                .messages
                .iter()
                .take_while(|m| matches!(m.role, acowork_core::providers::traits::MessageRole::System))
                .cloned()
                .collect(),
            tools: chat_request.tools.clone(),
            model: chat_request.model.clone(),
            temperature: chat_request.temperature,
            max_tokens: chat_request.max_tokens,
            reasoning_effort: chat_request.reasoning_effort,
            thinking_mode: chat_request.thinking_mode.clone(),
        });

        chat_request
    }

    /// ADR-131 §3.3: make sure a compaction has a head to replay.
    ///
    /// `request_head` is process memory — it is captured from the last real
    /// request (see [`Self::build_chat_request`]). A session resumed from JSONL
    /// after a runtime restart has no live request yet, and the first things a
    /// user can do on such a session are press "compress summary" or overflow
    /// the input budget before the first turn. Both paths compact *before* any
    /// request is built, so without this seed they fail with
    /// "no previous request to replay" and surface as a generic
    /// "Unexpected error".
    ///
    /// Seeding is a build, not a call: the head is the system block, the wire
    /// tool list and the request parameters, i.e. exactly what the next real
    /// request would put on the wire. A cold start has no provider cache to
    /// preserve anyway — what matters is that the summary request keeps the
    /// session's real shape rather than inventing a system prompt.
    ///
    /// The pending transient tool messages are stashed around the build: they
    /// are one-shot injections owed to the next real request, and seeding must
    /// not consume them.
    pub(crate) fn ensure_request_head(
        &mut self,
        context_builder: &mut ContextBuilder,
        current_model: &str,
    ) {
        if self.request_head.is_some() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_transient_tool_msgs);
        let _ = self.build_chat_request(context_builder, current_model);
        self.pending_transient_tool_msgs = pending;
        tracing::info!(
            model = %current_model,
            "ADR-131: seeded the compaction request head (no live request yet in this process)"
        );
    }

    /// ADR-131 §3.3: build the compaction request by replaying the real request.
    ///
    /// Shape: `[system (Block A, unchanged)][full history][instruction]` with the
    /// same tools and the same model as the last real request. That is what makes
    /// the provider see a prefix it already has in cache — the summary call then
    /// costs the increment, not the transcript. The range is the *whole* history
    /// (ADR-061 §19.1): retention is planned afterwards, so it must not decide
    /// what the summarizer is allowed to see.
    ///
    /// `None` when no real request has been built yet (a session that overflows
    /// before its first call). There is nothing to be cache-friendly about in that
    /// state, and inventing a system prompt would produce a worse summary than
    /// failing loudly.
    pub(crate) fn build_compaction_request(
        &self,
    ) -> Option<acowork_core::providers::traits::ChatRequest> {
        let head = self.request_head.as_ref()?;
        let mut messages = head.system_messages.clone();
        messages.extend(self.session.history.prompt_messages());
        // ADR-131 §3.3: the same wire preparation the real request ran, then the
        // same tail breakpoint ON THE SAME MESSAGE (the last one before the
        // instruction) — everything here has to be byte-identical, otherwise the
        // replay is not a prefix and the provider re-charges the transcript.
        let caps = self.model_caps(&head.model);
        crate::middleware::domain::agent::context::prepare_messages_for_wire(&mut messages, caps.as_ref());
        crate::middleware::domain::agent::context::mark_tail_cache_breakpoint(&mut messages);
        messages.push(acowork_core::providers::traits::ChatMessage::user(
            crate::middleware::domain::prompt::build_compaction_instruction(self.core.compaction_prompt().as_deref()),
        ));

        // ADR-131 §3.3: raise the output ceiling independently of the chat
        // budget. `max_tokens` is not part of the rendered prefix, so this does
        // not break the cache; thinking stays ON and needs room for reasoning
        // plus the visible checkpoint text.
        let model_output_limit = self.max_output_tokens_limit(&head.model);
        let max_tokens = crate::middleware::domain::agent::compression_constants::compaction_max_tokens(
            head.max_tokens,
            model_output_limit,
        );

        Some(acowork_core::providers::traits::ChatRequest {
            model: head.model.clone(),
            messages,
            temperature: head.temperature,
            max_tokens,
            tools: head.tools.clone(),
            reasoning_effort: head.reasoning_effort,
            // ADR-131: NOT `aux_thinking_mode()`. Changing the flag on the wire
            // invalidates the provider's prefix cache — the same transcript that
            // hit 96% through the session's own shape came back at 0% when the
            // request differed (2026-12-12). This field stays a copy, so the
            // replay remains the real request plus one appended instruction.
            thinking_mode: head.thinking_mode.clone(),
        })
    }

    /// ②.6 Pre-request circuit-breaking — the single automatic compaction
    /// trigger. Runs the ADR-061 v3 5-level plan when the PROJECTED
    /// next-request input tokens (history anchored to the last API
    /// `prompt_tokens` + estimated new messages) reach
    /// `CONTEXT_COMPACT_PERCENT` (90%) of the input budget.
    /// WARN (70%) remains informational only.
    ///
    /// ADR-061 §11.2: this routes through [`Self::compact_history_if_needed`]
    /// (force) — `emergency_trim` is deleted, and failure is returned so the
    /// iteration aborts (session → Idle) instead of continuing to grow.
    ///
    /// Returns `true` if the chat_request needs to be rebuilt after trimming.
    pub(crate) async fn check_context_overflow_and_trim(
        &mut self,
        current_model: &str,
    ) -> crate::model::error::Result<bool> {
        let usable = self.context_trim_budget(current_model);
        let warn_threshold = (usable as f64 * (CONTEXT_WARN_PERCENT / 100.0)) as u64;
        let current_tokens = self.session.history.token_count();
        let projected = self.projected_input_tokens();

        if self.projected_exceeds_compact_threshold(current_model, 0) {
            tracing::info!(
                projected,
                current_tokens,
                threshold = self.compact_threshold_tokens(current_model),
                usable_context = usable,
                "Projected next-request input at compaction threshold — running 5-level compression"
            );
            self.compact_history_if_needed(current_model, true).await?;
            Ok(true) // signal that request needs rebuild
        } else if current_tokens > warn_threshold {
            tracing::warn!(
                current_tokens,
                projected,
                warn_threshold,
                usable_context = usable,
                "Context usage approaching limit (informational)"
            );
            Ok(false)
        } else {
            Ok(false)
        }
    }

    /// ④ Process LLM response usage — update budget, calibrate token counter,
    /// emit context usage report, and trigger compaction if needed.
    ///
    /// This is the largest inline block extracted from `execute_single_iteration`.
    pub(crate) async fn process_llm_response_usage(
        &mut self,
        response: &acowork_core::providers::traits::ChatResponse,
        context_builder: &ContextBuilder,
        current_model: &str,
    ) {
        let local_estimate = self.session.history.token_count();

        if let Some(usage) = &response.usage {
            self.session
                .budget_guard
                .update_usage(usage.total_tokens, 0.0);

            // Diagnostic: log local token estimate vs API ground truth
            tracing::info!(
                model = %current_model,
                local_estimate,
                api_prompt_tokens = usage.prompt_tokens,
                api_completion_tokens = usage.completion_tokens,
                api_reasoning_tokens = usage.reasoning_tokens,
                api_content_tokens = usage.completion_tokens.saturating_sub(usage.reasoning_tokens),
                api_total_tokens = usage.total_tokens,
                api_cache_read_tokens = usage.cache_read_tokens,
                api_cache_hit_percent = format_args!(
                    "{:.2}",
                    if usage.prompt_tokens > 0 {
                        usage.cache_read_tokens as f64 * 100.0 / usage.prompt_tokens as f64
                    } else {
                        0.0
                    }
                ),
                "Context usage: local estimate vs API ground truth"
            );

            // Detect providers that return prompt_tokens=0 despite having
            // non-trivial context. Skip calibration to avoid corrupting
            // the internal token counter.
            let prompt_tokens_reliable = usage.prompt_tokens > 0;
            if prompt_tokens_reliable {
                self.session
                    .history
                    .calibrate_from_usage(usage.prompt_tokens, self.last_input_chars);

                // Persist the calibrated ratio into SessionState (UI) and
                // session meta (resume scene) so the next emit_session_state
                // checkpoint picks it up.
                if let Some(ratio) = self.session.history.model_ratio() {
                    self.session.set_model_ratio(ratio);
                    if let Some(conv) = self.session.conversation() {
                        conv.set_model_ratio(ratio);
                    }
                }
            } else {
                tracing::warn!(
                    local_estimate,
                    "API returned prompt_tokens=0 despite non-trivial context; \
                     skipping calibration and using local estimate"
                );
            }

            // Compute and emit context usage report
            let model_caps = self.model_caps(current_model);
            let max_output_limit = self.max_output_tokens_limit(current_model);
            tracing::debug!(
                has_chunk_tx = self.session_core.chunk_tx.is_some(),
                has_model_caps = model_caps.is_some(),
                has_usage = true,
                "ContextUsage: checking preconditions"
            );
            if let Some(caps) = model_caps {
                // ADR-074: pass the session-effective window (Layer 0
                // override over the per-agent chain, min model window) —
                // the usage push now reflects the per-session cap.
                let resolved = self.resolved_effective_context_window(current_model);
                let ctx_usage = if prompt_tokens_reliable {
                    crate::middleware::domain::agent::context::compute_context_usage(
                        &caps,
                        usage,
                        max_output_limit,
                        Some(resolved),
                    )
                } else {
                    // Re-resolve via the helper: model_caps in scope and the
                    // helper agree (same source), so this is infallible here.
                    let (caps, effective_window, effective_usable) = self
                        .effective_context_budget(current_model)
                        .expect("model_caps already verified Some above");
                    // Display percent over window TOTAL (incl. output);
                    // effective_usable stays the compaction denominator only.
                    let percent = if effective_window > 0 {
                        ((local_estimate as f64 / effective_window as f64) * 100.0).min(100.0) as u8
                    } else {
                        0
                    };
                    acowork_core::protocol::ContextUsageInfo {
                        context_window: effective_window,
                        input_tokens: local_estimate,
                        output_tokens: usage.completion_tokens,
                        total_tokens: local_estimate + usage.completion_tokens,
                        max_input_tokens: caps.max_input_tokens,
                        usable_context: effective_usable,
                        usage_percent: percent,
                        total_input_tokens: None,
                        total_output_tokens: None,
                        // ADR-028 / ADR-066: agent-scoped cumulative tokens + cache totals
                        // are snapshotted from AtomicU64 counters immediately after
                        // construction; the snapshot step below populates them.
                        agent_total_input_tokens: None,
                        agent_total_output_tokens: None,
                        cache_read_tokens: None,
                        cache_write_tokens: None,
                        total_cache_read_tokens: None,
                        total_cache_write_tokens: None,
                        agent_total_cache_read_tokens: None,
                        agent_total_cache_write_tokens: None,
                        sections: None,
                        // Filled in just before the push below.
                        iteration: None,
                        // Same for the session speed / latency averages —
                        // recorded and patched just below.
                        avg_tps: None,
                        avg_ttft_ms: None,
                    }
                };
                tracing::debug!(
                    context_window = ctx_usage.context_window,
                    total_tokens = ctx_usage.total_tokens,
                    usage_percent = ctx_usage.usage_percent,
                    "ContextUsage: sending report"
                );

                // Persist the raw Provider-reported usage counts so the
                // frontend context-usage indicator can be restored on
                // session resume. ADR-027 deliberately uses `usage.*`
                // (raw Provider values) rather than `ctx_usage.*` so the
                // persisted snapshot faithfully reflects what the Provider
                // returned — even when `prompt_tokens_reliable == false`
                // and the frontend display falls back to the local
                // tokenizer estimate. The "宁可 miss 也不估计" policy
                // prefers a raw zero over a local estimate in the
                // accumulator.
                //
                // After accumulation, the SessionTokens cumulative totals
                // (`total_input`, `total_output`) reflect this LLM call,
                // so we patch the just-computed `ctx_usage` with them
                // before pushing to the frontend. This lets the status
                // panel show session-level cumulative figures alongside
                // per-turn input_tokens / output_tokens.
                let mut ctx_usage = ctx_usage;
                // The measurement belongs to *this* response. `take()` makes
                // the one-sample-per-round pairing explicit instead of
                // relying on every early-return path of
                // `call_llm_streaming_inner` happening to leave the slot
                // untouched (see the reset at the top of that method).
                let call_perf = self.last_call_perf.take();
                // ADR-135 §9: the chat ledger funnel feeds the agent counters as
                // its sink 1, so a call booked there must not be fed twice.
                let mut booked_to_chat_ledger = false;
                if let Some(ref conv) = self.session.conversation {
                    // One persisted write for the whole round-trip: token
                    // usage, this call's speed / TTFT sample, and the
                    // per-session call count. Folding them separately would
                    // issue three full-row meta upserts per LLM call on the
                    // runtime's hottest path.
                    //
                    // `tps` is `None` when the Provider reported no usable
                    // completion count, and the whole sample is `None` for a
                    // call that never produced output (cancelled before its
                    // first token) — `SessionPerf` folds those as "no
                    // measurement", never as 0.
                    ctx_usage.iteration = Some(conv.record_llm_round(
                        usage,
                        call_perf.and_then(|p| p.tps),
                        call_perf.map(|p| p.ttft_ms),
                        // Per-model attribution: session provider + dialog
                        // model; cost estimated from this model's price
                        // table (cache tokens unbilled — no cache unit
                        // prices in `ModelCostInfo`).
                        &crate::middleware::domain::conversation::ModelUsageAttribution {
                            provider_id: conv.provider().as_deref(),
                            model_id: Some(current_model),
                            cost_delta: crate::middleware::domain::conversation::estimate_call_cost(
                                caps.cost.as_ref(),
                                usage,
                            ),
                        },
                    ));
                    if let Some(t) = conv.tokens() {
                        // ADR-066 §2 / ADR-066 §7: "compute 只看 per-turn、
                        // session total 由 caller patch".  All four
                        // cumulative session fields (in/out + cache read/write)
                        // are patched through `patch_session_totals` so the
                        // three push sites can't drift apart.  See
                        // `context::patch_session_totals` for the rationale
                        // behind the helper.
                        patch_session_totals(&mut ctx_usage, &t);
                    }
                    // Read back AFTER the round was recorded so the push
                    // carries the averages including this call.
                    patch_perf(&mut ctx_usage, conv.perf().as_ref());
                    // ADR-135 §9: a chat host turn IS the chat agent, so it
                    // books its own model calls into the per-chat ledger —
                    // the funnel the deleted chat router used to feed. Only
                    // chat host turns have a chat binding, so dialog turns
                    // (bound to nothing, `in_chat` false) never reach it.
                    // `chat_kind` stays empty: the chat host turn carries no
                    // group/private fact, and no reader consumes the column.
                    // The funnel already feeds the agent counters, hence the
                    // flag: the unconditional accumulate below would count the
                    // same call twice.
                    if self.turn_surface.in_chat
                        && let Some(chat_id) = conv.chat_session_id()
                        && let Some(ledger) = self.core.chat_usage()
                    {
                        ledger.record_chat_llm_usage(
                            &chat_id,
                            "",
                            usage,
                            self.current_provider().unwrap_or(""),
                            current_model,
                            None,
                        );
                        booked_to_chat_ledger = true;
                    }
                }
                // ADR-028: feed the agent-scoped counters and snapshot them
                // into the push payload so the frontend's Results Panel can
                // show a "Agent total" line. Live in this path is the
                // primary data source; the session-list response carries a
                // fallback copy (see `handle_list_sessions`).
                //
                // ADR-066: agent-scoped cache totals snapshotted alongside
                // input/output via the 4-tuple return of `agent_token_totals`.
                //
                // ADR-135 §9: a call booked into the chat ledger already went
                // through this accumulate inside the funnel's sink 1.
                if !booked_to_chat_ledger {
                    self.core.accumulate_llm_usage(usage);
                }
                patch_agent_totals(&mut ctx_usage, self.core.agent_token_totals());

                // ADR-067: populate the per-section byte sizes so the
                // input-box context-usage popup's 5-category breakdown
                // works without DevMode. The helper mirrors the section
                // list produced by the DevMode Debug Panel — same keys and
                // order, except for sections that are byte-size-only and
                // carry no single source string to render
                // (`skills_loaded`; the Debug Panel drops those), plus the
                // absence of token estimates / SHA-256 hashes.
                //
                // MCP tools come from `self.core.mcp_tools` (the exact set
                // injected into `ChatRequest.tools`) — NOT `all_tools`
                // filtered by the `mcp_` prefix, which would over-count by
                // including the built-in `self_evolve`
                // tools (see `build_chat_request` for the same distinction).
                let mcp_tools: Vec<serde_json::Value> = self
                    .core
                    .mcp_tools
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .filter_map(|tool| serde_json::to_value(tool.spec()).ok())
                    .collect();
                ctx_usage.sections = Some(crate::middleware::domain::agent::context::compute_section_sizes(
                    context_builder,
                    &self.session.history,
                    &mcp_tools,
                    current_model,
                ));

                // ADR-067: cache the typed sections directly so the retained
                // `session_state` snapshot (built by `emit_session_state`
                // from persisted tokens, which has no `ContextBuilder` to
                // recompute sections) does not clobber the breakdown with
                // an empty `sections`. The frontend also merges sections
                // from whichever source arrives last (defense in depth).
                if let Some(ref conv) = self.session.conversation
                    && let Some(sections) = ctx_usage.sections.as_ref()
                {
                    conv.cache_context_usage_sections(sections.clone());
                }

                // The per-session LLM-call count was already folded and
                // stamped onto `ctx_usage.iteration` by `record_llm_round`
                // above — one persisted write for the whole round-trip.
                // The counter lives on the conversation session and is
                // persisted in meta.json (`SessionMeta.llm_call_counter`),
                // so it is monotonic for the session's lifetime and
                // survives restarts — unlike the `max_iterations` per-burst
                // loop counter which resets on Continue (loop_.rs).

                if !self
                    .session_core
                    .try_send_chunk(ChunkEvent::ContextUsage(ctx_usage))
                {
                    tracing::debug!(
                        "ContextUsage: chunk channel full/closed or session_id missing"
                    );
                }
            } else {
                let available: Vec<String> = {
                    let list = self.core.global_provider_list.read().unwrap();
                    list.iter()
                        .flat_map(|p| p.models.iter().map(|m| m.id.clone()))
                        .collect()
                };
                let msg = format!(
                    "Model capabilities not found for '{}'. Available: {:?}. \
                     Check that the model name matches exactly (case-sensitive). \
                     Context usage display and compaction accuracy may be affected.",
                    current_model, available
                );
                tracing::warn!(
                    "ContextUsage: NOT sent — missing model capabilities for '{}'",
                    current_model
                );
                let _ = self.session_core.try_send_chunk(ChunkEvent::Error {
                    user_message: msg,
                    detail: String::new(),
                    error_type: "ContextOverflow".to_string(),
                    message_id: format!("caps-missing-{}", current_model),
                });
            }

            // ADR-067: no response tail auto-compaction. The single 90%
            // projected-input compaction line is enforced right before the
            // next LLM request (pre-request path), where the projected input
            // reflects the summary of history + this just-completed response.
        }
    }

    /// ⑥ Pre-append enforcement of the SINGLE 90% projected-input compaction
    /// line — runs the 5-level plan before tool results land in history when
    /// `projected input + estimated_result_tokens` already crosses the line.
    ///
    /// This is NOT a separate threshold: it uses the same
    /// [`Self::projected_exceeds_compact_threshold`] denominator and 90%
    /// cut-off as the pre-request check (the old 70%-of-usable pre-trim was
    /// removed — see file header). Compacting here instead of one iteration
    /// later keeps the tool results from ever being appended above the line.
    ///
    /// Returns `Ok(())` when no compaction was needed or it succeeded; on LLM
    /// failure the caller aborts the iteration (→ GiveUp → Idle) rather than
    /// swallowing the error and continuing to grow the context.
    pub(crate) async fn pre_trim_for_tool_results(
        &mut self,
        tool_results: &[String],
        current_model: &str,
    ) -> crate::model::error::Result<()> {
        let result_tokens_estimate: u64 = tool_results
            .iter()
            .map(|r| crate::middleware::domain::token::count_text(r) as u64)
            .sum();
        if result_tokens_estimate > 0
            && self.projected_exceeds_compact_threshold(current_model, result_tokens_estimate)
        {
            tracing::info!(
                projected = self.projected_input_tokens(),
                result_tokens_estimate,
                threshold = self.compact_threshold_tokens(current_model),
                budget = self.context_trim_budget(current_model),
                "Projected input + pending tool results at compaction threshold — \
                 compacting before append"
            );
            self.compact_history_if_needed(current_model, true).await?;
        }
        Ok(())
    }
}

/// Design 27 §6.5 R1 + §5.5.4 (plan 2b.3): the per-turn wire tool-set
/// removals. `intent_send` is gated by ROLE (responder turns answer and
/// hand back, they must not spawn a nested Intent); `ask_user_question`
/// is gated by ANSWERABILITY (only a session *known* to have no human
/// participant hides it — `None` fails open so older Gateways and
/// chat-less deliveries keep today's behaviour).
/// Wire-tool gates for one turn (ADR-135 / ADR-138 D8).
///
/// - `intent_send` hidden on responder turns (singular ownership).
/// - `ask_user_question` hidden when the session has no human.
/// - `topic` visible **only** on panel host turns — participants and plain
///   chat must not burn tokens calling it.
pub(crate) fn hidden_tools_for_turn(
    responder: bool,
    has_human: Option<bool>,
    panel_role: Option<&str>,
) -> Vec<&'static str> {
    let mut hidden = Vec::new();
    if responder {
        hidden.push("intent_send");
    }
    if has_human == Some(false) {
        hidden.push("ask_user_question");
    }
    if panel_role != Some("host") {
        hidden.push("topic");
    }
    hidden
}

// ── Tests ─────────────────────────────────────────────────────────────────
//
// ADR-056 rev. 2026-12-11: the distillation chain is gone — compaction and session
// titles both run on the session's own model (ADR-131 §3.3.4), so the tests
// below cover the compaction path itself rather than a resolver.

#[cfg(test)]
mod tests {
    use super::*;
    use crate::middleware::domain::agent::agent_core::BuiltinToolEntry;
    use crate::middleware::domain::agent::context::ContextBuilder;
    use crate::model::config::RuntimeConfig;
    use acowork_core::protocol::{ModelCapabilitiesInfo, ProviderListItem, ProviderModelEntry};
    use acowork_core::providers::mock::MockProvider;
    use acowork_core::providers::traits::{ChatMessage, MessageRole};
    use acowork_core::{AgentManifest, Budget};
    use std::sync::Arc;

    // ── Fixtures ────────────────────────────────────────────────────────

    fn minimal_manifest() -> AgentManifest {
        AgentManifest::from_toml(
            r#"
            agent_id = "com.test.compact"
            version = "1.0.0"
            name = "Compact Test Agent"
            description = "Test"
            author = "test"
            runtime_version = "0.1.0"

            [llm]
            provider = "deepseek"
            model = "deepseek-v4-flash"
            "#,
        )
        .expect("manifest must parse")
    }

    fn minimal_config() -> RuntimeConfig {
        RuntimeConfig::default()
    }

    fn caps(context_window: u64) -> ModelCapabilitiesInfo {
        ModelCapabilitiesInfo {
            context_window,
            max_output_tokens: 4096,
            max_input_tokens: None,
            supports_tool_calling: true,
            supports_reasoning: None,
            supports_attachment: None,
            supports_temperature: None,
            cost: None,
            modalities: None,
            name: None,
            family: None,
            knowledge_cutoff: None,
            default_reasoning_effort: None,
            thinking_mode: None,
            reasoning_efforts: None,
        }
    }

    /// One provider serving `model` with the given INPUT modalities.
    ///
    /// Built for the multi-provider capability tests below: the same model id
    /// under two providers is exactly the shape that used to shadow a
    /// user-configured capability (2026-11-23).
    fn provider_serving(
        provider_id: &str,
        model: &str,
        input_modalities: &[&str],
    ) -> ProviderListItem {
        let mut caps = caps(128_000);
        caps.modalities = Some(acowork_core::protocol::ModelModalities {
            input: input_modalities.iter().map(|s| s.to_string()).collect(),
            output: vec!["text".to_string()],
        });
        ProviderListItem {
            id: provider_id.to_string(),
            base_url: "https://example.invalid/v1".to_string(),
            protocol_type: acowork_core::protocol::ProtocolType::OpenAI,
            custom: true,
            models: vec![ProviderModelEntry {
                id: model.to_string(),
                capabilities: caps,
                max_output_tokens_limit: 32_768,
                protocol_type: None,
                base_url: None,
                protocol_probe: None,
            }],
        }
    }

    /// Regression test for the 2026-11-23 report: one model id under two
    /// custom providers, the text-only one indexed first. The session runs on
    /// the vision-capable provider, so `image_read`'s gate must open — the old
    /// provider-blind lookup read the first row and refused.
    ///
    /// This is the symptom-level half of
    /// `acowork_core::model_caps`'s unit test: that one proves the index
    /// resolves per provider, this one proves the loop asks it with the
    /// session's provider.
    fn build_loop() -> AgentLoop {
        let provider = Arc::new(MockProvider::single_text("ok"));
        let tools: Vec<BuiltinToolEntry> = vec![];
        let budget = Budget {
            daily_tokens: Some(100_000),
            monthly_tokens: None,
            daily_cost_usd: Some(10.0),
            monthly_cost_usd: None,
            exceeded_action: "warn".to_string(),
        };
        let (mut loop_, _inbound_tx) = AgentLoop::new(
            minimal_config(),
            minimal_manifest(),
            provider,
            tools,
            budget,
            None,
            None,
        );
        // ADR-131 §3.3: a compaction request replays the last real request, so
        // seed that head — these tests drive the compaction chain without running
        // a full turn first.
        loop_.request_head = Some(RequestHead {
            system_messages: vec![acowork_core::providers::traits::ChatMessage {
                role: acowork_core::providers::traits::MessageRole::System,
                content: "test system prompt".to_string(),
                ..Default::default()
            }],
            tools: None,
            model: "deepseek-v4-pro".to_string(),
            temperature: None,
            thinking_mode: None,
            max_tokens: None,
            reasoning_effort: None,
        });
        loop_
    }

    /// Stage two providers in the AgentCore's global_provider_list:
    ///   `deepseek`     → deepseek-v4-flash (large), deepseek-v4-pro (large)
    ///   `ollama-local` → qwen2.5:0.5b (32K), llama3:8b (8K)
    ///
    /// Only `deepseek` gets an API key — `ollama-local` is a local provider
    /// with an empty key, mirroring the real-world setup where Ollama needs no
    /// key. `is_fallback_provider_available` must accept it via the local
    /// base_url branch (ADR-056 §2.3).
    fn seed_providers(loop_: &AgentLoop) {
        let list = vec![
            ProviderListItem {
                id: "deepseek".to_string(),
                base_url: "https://api.deepseek.com/v1".to_string(),
                protocol_type: acowork_core::protocol::ProtocolType::OpenAI,
                custom: false,
                models: vec![
                    ProviderModelEntry {
                        id: "deepseek-v4-flash".to_string(),
                        capabilities: caps(128_000),
                        max_output_tokens_limit: 32_768,
                        protocol_type: None,
                        base_url: None,
                        protocol_probe: None,
                    },
                    ProviderModelEntry {
                        id: "deepseek-v4-pro".to_string(),
                        capabilities: caps(128_000),
                        max_output_tokens_limit: 32_768,
                        protocol_type: None,
                        base_url: None,
                        protocol_probe: None,
                    },
                ],
            },
            ProviderListItem {
                id: "ollama-local".to_string(),
                base_url: "http://localhost:11434/v1".to_string(),
                protocol_type: acowork_core::protocol::ProtocolType::OpenAI,
                custom: false,
                models: vec![
                    ProviderModelEntry {
                        id: "qwen2.5:0.5b".to_string(),
                        capabilities: caps(32_000),
                        max_output_tokens_limit: 16_384,
                        protocol_type: None,
                        base_url: None,
                        protocol_probe: None,
                    },
                    ProviderModelEntry {
                        id: "llama3:8b".to_string(),
                        capabilities: caps(8_000),
                        max_output_tokens_limit: 8_192,
                        protocol_type: None,
                        base_url: None,
                        protocol_probe: None,
                    },
                ],
            },
        ];
        loop_.core.set_provider_list(list);
    }

    #[test]
    fn image_capability_follows_the_sessions_provider_not_list_order() {
        let mut loop_ = build_loop();
        loop_.core.set_provider_list(vec![
            provider_serving("custom-relay", "deepseek-v4.1-flash-1017", &["text"]),
            provider_serving(
                "custom-direct",
                "deepseek-v4.1-flash-1017",
                &["text", "image"],
            ),
        ]);
        loop_.session.provider = Some("custom-direct".to_string());

        let caps = loop_
            .model_caps("deepseek-v4.1-flash-1017")
            .expect("the session's provider serves the model");
        assert!(
            crate::middleware::domain::agent::attachment_to_image::model_accepts_image(Some(&caps)),
            "a session on the vision-capable provider must be able to read images"
        );

        // Same loop, session pinned to the text-only provider: the gate must
        // close, proving the answer follows the provider rather than the model
        // id (and that the test is not passing because everything reads as
        // vision-capable).
        loop_.session.provider = Some("custom-relay".to_string());
        let caps = loop_
            .model_caps("deepseek-v4.1-flash-1017")
            .expect("the relay also serves the model");
        assert!(
            !crate::middleware::domain::agent::attachment_to_image::model_accepts_image(Some(&caps)),
            "the text-only provider's row must not borrow the other provider's modality"
        );
    }

    /// A model whose declared support set is `low`/`high`/`max` (the
    /// DeepSeek-style shape) must never receive `medium`: the level is
    /// clamped down to `low` on the wire.
    #[test]
    fn build_chat_request_clamps_the_effort_into_the_declared_support_set() {
        let mut loop_ = build_loop();
        {
            let list = vec![ProviderListItem {
                id: "deepseek".to_string(),
                base_url: "https://api.deepseek.com/v1".to_string(),
                protocol_type: acowork_core::protocol::ProtocolType::OpenAI,
                custom: false,
                models: vec![ProviderModelEntry {
                    id: "deepseek-v4-flash".to_string(),
                    capabilities: ModelCapabilitiesInfo {
                        reasoning_efforts: Some(vec![
                            "low".to_string(),
                            "high".to_string(),
                            "max".to_string(),
                        ]),
                        ..caps(128_000)
                    },
                    max_output_tokens_limit: 32_768,
                    protocol_type: None,
                    base_url: None,
                    protocol_probe: None,
                }],
            }];
            loop_.core.set_provider_list(list);
        }
        loop_.session.set_reasoning_effort(Some(
            acowork_core::providers::traits::ReasoningEffort::Medium,
        ));

        let mut builder = ContextBuilder::new("Kernel".to_string());
        let request = loop_.build_chat_request(&mut builder, "deepseek-v4-flash");
        assert_eq!(
            request.reasoning_effort,
            Some(acowork_core::providers::traits::ReasoningEffort::Low),
            "an unsupported level must be clamped down, not sent as-is"
        );
    }

    /// A model without a declared support set (custom provider) gets the
    /// chosen level unchanged.
    #[test]
    fn build_chat_request_keeps_the_effort_when_the_support_set_is_unknown() {
        let mut loop_ = build_loop();
        loop_.session.set_reasoning_effort(Some(
            acowork_core::providers::traits::ReasoningEffort::Medium,
        ));

        let mut builder = ContextBuilder::new("Kernel".to_string());
        let request = loop_.build_chat_request(&mut builder, "test-model");
        assert_eq!(
            request.reasoning_effort,
            Some(acowork_core::providers::traits::ReasoningEffort::Medium)
        );
    }

    /// ADR-131 §3.3: the compaction request must be the previous real request
    /// plus one appended instruction — same system block, same history prefix,
    /// same tools, same model. Any difference at the head is a cache miss on the
    /// most expensive call in the system.
    #[test]
    fn build_chat_request_current_user_message_appears_once_in_block_b() {
        // ADR-060 v2 §5.5 + erratum: Block B is the full append-only history
        // — it INCLUDES the current user message at its tail. There is NO
        // Block D duplicate. Request order: A → B (Block C and Block D both
        // removed). The current user message must appear EXACTLY ONCE.
        let mut loop_ = build_loop();
        loop_
            .session
            .history
            .append(ChatMessage::user("First turn"));
        loop_
            .session
            .history
            .append(ChatMessage::assistant("First reply"));
        let current = ChatMessage::user("Second turn");
        loop_.session.history.append(current.clone());
        // ADR-060 v2: setting todos via SessionState no longer affects the
        // request layout (todo state lives in Block B history, surfaced by
        // the most recent `todo_write` tool result). Kept commented for
        // context — verify the request layout is independent of todo state.
        // loop_.session.update_todos(vec![TodoItem { ... }], false);

        let mut builder = ContextBuilder::new("Kernel".to_string());
        let request = loop_.build_chat_request(&mut builder, "test-model");

        // [0] Block A: system kernel.
        assert_eq!(request.messages[0].role, MessageRole::System);
        assert!(
            !request.messages[0].content.contains("Todo Task List"),
            "Block A must not contain a todo snapshot"
        );

        // Block B: history turns present, including the current user message.
        assert!(
            request
                .messages
                .iter()
                .any(|m| m.role == MessageRole::User && m.content == "Second turn"),
            "Block B must include the current user message"
        );

        // ADR-060 v2: NO Block C. The "## Todo Task List" header must not
        // appear in the request (todo state is carried by Block B's real
        // todo_write tool results, not a synthetic tail snapshot).
        assert!(
            !request
                .messages
                .iter()
                .any(|m| m.content.contains("Todo Task List")),
            "ADR-060 v2: no Block C — todo state lives in Block B"
        );

        // The current user message is at Block B's tail (last message) and
        // appears EXACTLY ONCE — no trailing Block D duplicate.
        let last = request.messages.last().unwrap();
        assert_eq!(last.role, MessageRole::User);
        assert_eq!(last.content, current.content);
        assert_eq!(
            request
                .messages
                .iter()
                .filter(|m| m.content == "Second turn")
                .count(),
            1,
            "current user message appears exactly once (Block B tail, no Block D)"
        );
    }

    #[test]
    fn build_chat_request_no_duplicate_in_tool_iteration() {
        use acowork_core::providers::traits::{FunctionCall, ToolCall};

        // ADR-060 §5.5 erratum: tool-loop iterations end with the tool
        // result; the original user turn appears only once (in Block B).
        let mut loop_ = build_loop();
        loop_.session.history.append(ChatMessage::user("Turn"));
        // A REAL tool_call on the assistant turn keeps the tool result
        // from being classified as orphaned by sanitize_messages.
        loop_
            .session
            .history
            .append(ChatMessage::assistant_with_tools(
                "",
                vec![ToolCall {
                    id: "toolu_1".to_string(),
                    call_type: "function".to_string(),
                    function: FunctionCall {
                        name: "test_tool".to_string(),
                        arguments: "{}".to_string(),
                    },
                }],
            ));
        loop_
            .session
            .history
            .append(ChatMessage::tool("toolu_1", "ok"));

        let mut builder = ContextBuilder::new("Kernel".to_string());
        let request = loop_.build_chat_request(&mut builder, "test-model");

        let last = request.messages.last().unwrap();
        assert_eq!(
            last.role,
            MessageRole::Tool,
            "tool iteration: last message must be the tool result, no Block D"
        );
        assert_eq!(
            request
                .messages
                .iter()
                .filter(|m| m.content == "Turn")
                .count(),
            1,
            "no Block D means the user turn appears exactly once"
        );
    }

    #[test]
    fn fallback_provider_available_local_without_key() {
        // ADR-056 §2.3: local provider (Ollama) needs no API key — the
        // availability check must accept it via the local base_url branch,
        // otherwise the flagship "chat=deepseek, distill=ollama" scenario
        // would never fire.
        let loop_ = build_loop();
        seed_providers(&loop_);
        *loop_.core.default_fallback_models.write().unwrap() = vec![("ollama-local".to_string(), "qwen2.5:0.5b".to_string())];
        assert!(
            loop_.core.is_fallback_provider_available("ollama-local"),
            "local provider without key must be usable"
        );
    }

    #[test]
    fn fallback_provider_unavailable_cloud_without_key() {
        // ADR-056 §7: a cloud provider whose key was revoked is NOT callable,
        // so its chain entries must not be offered as a fallback target.
        let loop_ = build_loop();
        seed_providers(&loop_);
        *loop_.core.default_fallback_models.write().unwrap() = vec![("deepseek".to_string(), "deepseek-v4-flash".to_string())];
        // A cloud provider has no local base_url, so availability is decided
        // by the key alone — seed one, or the assertion below proves nothing.
        loop_.core.provider_key_vault.write().unwrap().insert(
            "deepseek".to_string(),
            vec![acowork_core::protocol::ProviderKeyEntry {
                provider_id: "deepseek".to_string(),
                account_id: "acct-1".to_string(),
                api_key: "sk-test".to_string(),
            }],
        );
        assert!(loop_.core.is_fallback_provider_available("deepseek"));

        // Revoke the key -> no longer available.
        loop_
            .core
            .provider_key_vault
            .write()
            .unwrap()
            .remove("deepseek");
        assert!(!loop_.core.is_fallback_provider_available("deepseek"));
    }

    #[test]
    fn fallback_provider_unavailable_when_not_set() {
        let loop_ = build_loop();
        assert!(!loop_.core.is_fallback_provider_available("anthropic"));
    }

    /// ADR-131 §3.3: compaction raises `max_tokens` independently of the chat
    /// budget and keeps the session's `thinking_mode` so the prefix cache still
    /// hits. Disabling thinking is never done on this path.
    #[test]
    fn build_compaction_request_raises_max_tokens_without_changing_thinking_mode() {
        use crate::middleware::domain::agent::compression_constants::SUMMARY_OUTPUT_BUDGET;

        let mut loop_ = build_loop();
        seed_providers(&loop_);
        loop_.request_head = Some(RequestHead {
            system_messages: vec![ChatMessage {
                role: MessageRole::System,
                content: "test system prompt".to_string(),
                ..Default::default()
            }],
            tools: None,
            model: "deepseek-v4-pro".to_string(),
            temperature: None,
            thinking_mode: Some("enabled".to_string()),
            max_tokens: Some(4_096),
            reasoning_effort: Some(acowork_core::providers::traits::ReasoningEffort::High),
        });
        loop_
            .session
            .history
            .append(ChatMessage::user("please continue the work"));

        let request = loop_
            .build_compaction_request()
            .expect("a seeded head must produce a compaction request");

        assert_eq!(
            request.thinking_mode.as_deref(),
            Some("enabled"),
            "thinking_mode must stay a copy of the session head"
        );
        assert_eq!(
            request.reasoning_effort,
            Some(acowork_core::providers::traits::ReasoningEffort::High),
            "reasoning_effort must stay a copy of the session head"
        );
        assert_eq!(
            request.max_tokens,
            Some(SUMMARY_OUTPUT_BUDGET),
            "a chat-sized head must be raised to SUMMARY_OUTPUT_BUDGET"
        );
        assert_eq!(
            request.messages.first().map(|m| m.content.as_str()),
            Some("test system prompt"),
            "system block must be replayed unchanged"
        );
        let last = request.messages.last().expect("instruction appended");
        assert_eq!(last.role, MessageRole::User);
        assert!(
            last.content.contains("CONTEXT CHECKPOINT COMPACTION"),
            "the compaction instruction is the only novel tail message"
        );
    }

    /// ADR-135 §9: a chat host turn books its model call into the per-chat
    /// ledger, and that funnel's sink 1 is the agent counters themselves — so
    /// the loop must not accumulate the same call a second time on its way out.
    #[tokio::test]
    async fn a_chat_host_turn_charges_the_agent_counters_once() {
        use crate::middleware::domain::agent::intent_turn::TurnSurface;
        use crate::middleware::domain::conversation::{ConversationSession, SessionConfig};

        let dir = tempfile::tempdir().unwrap();
        let (conv, _cfg_rx, _state_rx) = ConversationSession::new(
            dir.path(),
            "s-chat-usage",
            SessionConfig {
                agent_id: "com.test.compact".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        )
        .unwrap();
        conv.set_chat_binding("chat-1");
        let conv = Arc::new(conv);

        let (mut loop_, _inbound_tx) = AgentLoop::new(
            minimal_config(),
            minimal_manifest(),
            Arc::new(MockProvider::single_text("ok")),
            vec![],
            Budget {
                daily_tokens: Some(100_000),
                monthly_tokens: None,
                daily_cost_usd: Some(10.0),
                monthly_cost_usd: None,
                exceeded_action: "warn".to_string(),
            },
            None,
            Some(conv),
        );
        seed_providers(&loop_);
        loop_.turn_surface = TurnSurface::chat_host_turn("msg-1");
        // A clone shares the counter Arcs, so the ledger's sink 1 lands on the
        // same atomics this test reads back.
        let core = Arc::new(loop_.core.clone());
        loop_
            .core
            .set_chat_usage(crate::middleware::domain::RuntimeChatUsageService::new(&core));
        assert!(
            loop_.core.chat_usage().is_some(),
            "this test is about the booked path"
        );

        let before = loop_.core.agent_token_totals().0;
        let response = acowork_core::providers::traits::ChatResponse {
            content: "ok".to_string(),
            usage: Some(acowork_core::providers::traits::UsageInfo {
                prompt_tokens: 100,
                completion_tokens: 20,
                total_tokens: 120,
                ..Default::default()
            }),
            ..Default::default()
        };
        loop_
            .process_llm_response_usage(
                &response,
                &ContextBuilder::new("test system prompt".to_string()),
                "deepseek-v4-flash",
            )
            .await;

        assert_eq!(
            loop_.core.agent_token_totals().0 - before,
            100,
            "one model call must charge the agent counters once, not twice"
        );
    }
}
