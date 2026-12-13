//! Context-compaction constants and budget validation.
//!
//! The retention shape is ADR-061 §6/§19 (5 levels, level chosen against the
//! per-agent compression ratio); the summary request and the marker contract
//! come from ADR-131 §3.3/§3.8. Source of truth for the numbers below: those
//! ADRs, never this file.

use acowork_core::protocol::ModelCapabilitiesInfo;

use crate::model::error::RuntimeError;

/// Minimum compression ratio for levels 1-4 (the target bar).
///
/// A level is only selected when it removes >= `MIN_COMPRESSION_RATIO` of the
/// history tokens — below that the cache invalidation is not worth the summary
/// cost (ADR-061 §3.3). Level 5 is exempt (it is the fit-the-budget floor).
///
/// Default 0.90 = "compress until at most 10% remains" (200K → 20K). The
/// per-agent `AgentConfig::compression_ratio_threshold` (agent_config.json /
/// Agent Setup panel) replaces it at plan time; this is only the fallback.
///
/// Note the two 90%s are different things: this one is the compression *target*
/// used when retention is planned, `CONTEXT_COMPACT_PERCENT` (loop_context) is
/// the trigger that fires compaction at all.
pub(crate) const MIN_COMPRESSION_RATIO: f64 = 0.90;

/// The sentence that frames a compaction marker as background, not a request.
///
/// Without it the next model reads the summary as the newest thing it was told
/// and answers it instead of continuing (dsh's `CHECKPOINT_PREAMBLE` makes the
/// same point). ADR-131 §3.3.2.
pub(crate) const COMPACTION_HANDOFF_NOTE: &str = "[compaction checkpoint] The text below is an automatically generated summary of the earlier conversation. Treat it as established background: do not restate it, do not answer it, and continue from the messages after it.";

/// Model rejection line: agents require an effective input budget of at
/// least 64K to run the 8-level compression loop meaningfully.
///
/// Below this, level 5 (system + summary + current user) dominates the
/// context and the mechanism degenerates (ADR-061 §19.3). 128K/200K/1M
/// mainstream models all pass (128K - 16K output = 112K >= 64K).
pub(crate) const MIN_BUDGET_FOR_AGENT: u64 = 65_536;

/// Output-token reserve used when validating a model's effective input
/// budget (mirrors `max_output_tokens_limit`'s default of 16K = 1024×16).
pub(crate) const DEFAULT_OUTPUT_RESERVE: u64 = 16_384;

/// Independent output budget for the cache-preserving compaction request
/// (ADR-131 §3.3).
///
/// The session head's `max_tokens` is a chat-sized cap (often 4K–16K). With
/// thinking left ON so the wire prefix still matches the last real turn,
/// hidden reasoning can exhaust that cap before any visible summary text is
/// emitted — `Finished` then arrives with empty content or
/// `finish_reason=length`. Raising `max_tokens` does **not** break the
/// provider's prefix cache (it is not part of the rendered prompt), so
/// compaction uses this floor instead of copying the chat budget blindly.
/// Clamped further by the model's `max_output_tokens_limit` at the call site
/// ([`compaction_max_tokens`]).
pub(crate) const SUMMARY_OUTPUT_BUDGET: u32 = 32_768;

/// How many LLM rounds a cache-preserving compaction request may take when the
/// model answers with tool calls instead of summary text.
///
/// Round 1 replays the warm prefix (tools kept for cache). If the model still
/// acts, tools are **not** executed — each call gets a fixed failure stub and
/// the conversation continues for up to this many rounds until visible content
/// arrives. Cost is the only downside; prefix parameters stay unchanged.
pub(crate) const COMPACTION_TOOL_STUB_MAX_ROUNDS: u32 = 3;

/// Fixed tool-result body injected when the summarizer tries to call a tool.
/// Real tools never run during compaction; this steers the model back to text.
pub(crate) const COMPACTION_TOOL_DISABLED_STUB: &str = "ERROR: Tools are disabled during context compaction. Do not call any tool. Output the checkpoint summary as your final visible answer now — plain text sections only.";

/// Resolve the compaction request's `max_tokens`: at least
/// [`SUMMARY_OUTPUT_BUDGET`], at least the session head's chat cap when that
/// is already larger, and never above the model's declared output limit
/// (when the limit is known and non-zero).
pub(crate) fn compaction_max_tokens(
    session_max_tokens: Option<u32>,
    model_output_limit: u64,
) -> Option<u32> {
    let desired = SUMMARY_OUTPUT_BUDGET.max(session_max_tokens.unwrap_or(0));
    let capped = if model_output_limit == 0 {
        desired
    } else {
        desired.min(model_output_limit as u32)
    };
    Some(capped.max(1))
}

/// Share of the usable input budget that is actually available for content,
/// the rest being reserved for the model's next response, tool-call metadata
/// and message-serialization overhead.
///
/// Carried over from the per-result tool-result trimming that used to live in
/// `trim_tool_results_for_context` (deleted: one policy, the 90% compaction
/// line, is enough). Skill recall is now its only consumer.
pub(crate) const CONTEXT_SAFETY_FACTOR: f64 = 0.85;

// ── ADR-094 follow-up: how much skill body may survive a compaction ────
//
// Both terms are evaluated against the *post-compression* headroom and the
// smaller wins. Rationale for the two-sided form:
//
//   * the adaptive term is the useful one when the window is tight — it
//     scales the recall down instead of letting preserved SKILL.md bodies
//     push the session back over the compaction line;
//   * the ceiling is the useful one when the window is roomy. Right after a
//     default compaction the history sits near 10% of the budget, so "half
//     of what is free" would be ~37% of the whole window spent on skill
//     bodies. Capacity is not the objective here — *stability* is: every
//     byte promised at compression N can be retracted at compression N+1
//     when the adaptive term tightens, and a retracted round cannot come
//     back (see `HistoryManager::apply_skill_recall_budget`). Keeping the
//     preserved set small and steady is what makes the recall predictable.
//
// A compaction level is chosen to clear the compression ratio, not to fill the
// window: what survives can still be a large share of a roomy one. The adaptive
// term below is what keeps skill recall from claiming that space.

/// Fraction of the free post-compression space that skill recall may claim.
pub(crate) const SKILL_RECALL_FREE_SHARE: f64 = 0.5;

/// Hard ceiling on skill recall, as a fraction of the usable input budget,
/// regardless of how much space is free.
pub(crate) const SKILL_RECALL_WINDOW_CEILING: f64 = 0.15;

/// Skill-recall token budget given the usable budget and the tokens still
/// occupied after compression.
///
/// `min(SKILL_RECALL_FREE_SHARE × free, SKILL_RECALL_WINDOW_CEILING ×
/// usable)`. Pure and side-effect-free so the policy is unit-testable without
/// driving a whole compaction.
pub(crate) fn skill_recall_budget_tokens(usable_budget: u64, occupied_tokens: u64) -> u64 {
    let safe = (usable_budget as f64 * CONTEXT_SAFETY_FACTOR) as u64;
    let free = safe.saturating_sub(occupied_tokens);
    let adaptive = (free as f64 * SKILL_RECALL_FREE_SHARE) as u64;
    let ceiling = (usable_budget as f64 * SKILL_RECALL_WINDOW_CEILING) as u64;
    adaptive.min(ceiling)
}

/// Validate that a model's effective input budget clears the agent
/// rejection line.
///
/// Called on `model_switch` (hard rejection) and session init (warning
/// only — see ADR-061 §13.4 implementation note).
pub(crate) fn validate_model_budget(
    caps: &ModelCapabilitiesInfo,
) -> std::result::Result<(), RuntimeError> {
    if caps.effective_input_budget(DEFAULT_OUTPUT_RESERVE) < MIN_BUDGET_FOR_AGENT {
        return Err(RuntimeError::UnsupportedModel(format!(
            "Model context window too small for agent loop: effective input budget {} < MIN_BUDGET_FOR_AGENT {}",
            caps.effective_input_budget(DEFAULT_OUTPUT_RESERVE),
            MIN_BUDGET_FOR_AGENT
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compaction_max_tokens_raises_a_small_session_cap_to_the_summary_floor() {
        assert_eq!(
            compaction_max_tokens(Some(4_096), 65_536),
            Some(SUMMARY_OUTPUT_BUDGET),
            "a chat-sized head must not starve reasoning + checkpoint text"
        );
    }

    #[test]
    fn compaction_max_tokens_keeps_a_larger_session_cap() {
        assert_eq!(
            compaction_max_tokens(Some(48_000), 65_536),
            Some(48_000),
            "an already-generous head stays as-is when under the model limit"
        );
    }

    #[test]
    fn compaction_max_tokens_clamps_to_the_model_output_limit() {
        assert_eq!(
            compaction_max_tokens(Some(4_096), 8_192),
            Some(8_192),
            "never ask the provider for more than its declared output limit"
        );
    }

    #[test]
    fn compaction_max_tokens_defaults_to_the_floor_when_the_head_is_unset() {
        assert_eq!(
            compaction_max_tokens(None, 0),
            Some(SUMMARY_OUTPUT_BUDGET),
            "no session cap and no model limit → still send the floor"
        );
    }

    /// Post-compression the context is usually roomy, so the adaptive half of
    /// the free space is larger than the window share — the ceiling binds.
    /// This is the common case the design discussion called "大概率不会触发".
    #[test]
    fn skill_recall_budget_is_capped_by_the_window_share_when_roomy() {
        let usable = 100_000;
        let budget = skill_recall_budget_tokens(usable, 10_000);
        assert_eq!(
            budget,
            (usable as f64 * SKILL_RECALL_WINDOW_CEILING) as u64,
            "at 10% occupied, 0.5 x free (37.5k) exceeds the ceiling (15k) → ceiling wins"
        );
    }

    /// Once the context is more than ~55% of the safe window full the adaptive
    /// term takes over and the recall budget shrinks with the remaining space.
    #[test]
    fn skill_recall_budget_shrinks_adaptively_when_tight() {
        let usable = 100_000;
        let safe = (usable as f64 * CONTEXT_SAFETY_FACTOR) as u64;
        let occupied = safe - 4_000; // only 4k genuinely free
        let budget = skill_recall_budget_tokens(usable, occupied);
        assert_eq!(
            budget,
            (4_000_f64 * SKILL_RECALL_FREE_SHARE) as u64,
            "tight context: half of the free space, not the ceiling"
        );
        assert!(
            budget < skill_recall_budget_tokens(usable, 10_000),
            "a tighter context must buy a smaller recall"
        );
    }

    #[test]
    fn skill_recall_budget_is_zero_when_nothing_is_free() {
        let usable = 100_000;
        let safe = (usable as f64 * CONTEXT_SAFETY_FACTOR) as u64;
        assert_eq!(skill_recall_budget_tokens(usable, safe), 0);
        assert_eq!(
            skill_recall_budget_tokens(usable, safe + 50_000),
            0,
            "saturating: over-full context must not underflow"
        );
    }
}
