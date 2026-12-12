//! Episode distillation & compaction — LLM-based semantic extraction from conversations.
//!
//! ## Compact Model role (ADR-011, revised)
//!
//! The compact model produces a natural-language summary used for two purposes:
//! - **Context compaction**: replaces the middle section of in-memory history
//!   when the 80% token threshold trips, so the next LLM call fits in budget.
//! - **Quality gate**: only an answer that carries no summary text at all is
//!   rejected (no content scoring — the model's format and wording are its
//!   own business).
//!
//! ## What the runtime does NOT do automatically (post-2026-09-10)
//!
//! Compaction is no longer a writer to Grafeo (was: `write_summary_to_provider`
//! called from `loop_context` after every successful compact). Session-close
//! tail distillation also no longer writes to Grafeo (`loop_session`).
//! Memory persistence is the agent's own decision through the memory service's
//! `memory_store` MCP tool (ADR-101); the Runtime does not write memories.
//! Rationale: keeping memory writes user-visible and agent-decided instead of
//! a silent system side-effect.
//!
//! ## Best-effort, non-blocking
//!
//! Compaction is best-effort: on quality-gate failure the history is left
//! untouched and the user-facing error surfaces (see ADR-061 §11.3).

use std::sync::OnceLock;

use regex::Regex;

use acowork_core::protocol::ModelCapabilitiesInfo;
use acowork_core::providers::traits::{
    ChatMessage, ChatRequest, ChatResponse, MessageRole, Provider, StreamEvent, ToolCall,
    UsageInfo,
};

// ADR-101: `DistilledEpisode` is a memory-service type; the Runtime does not
// name it any more (the re-export is gone with the acowork-memory dependency).

use crate::agent::loop_session::strip_think_block;
use crate::error::{Result, RuntimeError};

// ---------------------------------------------------------------------------
// Data types
// ---------------------------------------------------------------------------

// `DistilledEpisode` lives in `acowork-memory` (ADR-051 P2), which since ADR-101
// is the memory service — the Runtime no longer names it. `Triple` was removed
// in ADR-057 (triples-removed).

// ---------------------------------------------------------------------------
// Prompt templates
// ---------------------------------------------------------------------------

// Prompt moved to crate::prompt::COMPACT_PROMPT.

// ---------------------------------------------------------------------------
// Parsing helpers
// ---------------------------------------------------------------------------

/// Parsed result from compact model output (summary-only).
///
/// ADR-057 (triples-removed): the `<triples>` block was dropped because
/// compact-model output quality was too low. The compact model now emits
/// only `<summary>` + (optional) `<user_intent>`. Knowledge-layer updates
/// flow through `memory_store` / procedural creation instead.
#[derive(Debug, Clone)]
pub struct CompactOutput {
    pub summary: String,
}

/// Parse the compact model's raw output into a [`CompactOutput`].
///
/// ADR-057 (triples-removed): the output only carries a `<summary>` block
/// (plus an optional `<user_intent>` used elsewhere). Any legacy `<triples>`
/// block the model still emits is deliberately ignored.
///
/// If the output does not contain a `<summary>` block, the entire text is
/// treated as the summary (backwards-compatible with pre-block format).
pub fn parse_compact_output(raw: &str) -> CompactOutput {
    let summary = extract_block(raw, "summary").unwrap_or_else(|| raw.trim().to_string());
    // Sanitize so role labels / tool echoes that the LLM failed to filter do
    // not land in the episodic memory (see `sanitize_summary_text`).
    let summary = sanitize_summary_text(&summary);
    // ADR-057 (triples-removed): `<triples>` block is ignored if the LLM
    // still emits one. We deliberately do NOT parse it, but surface it so
    // the model's non-compliance is observable in logs.
    if raw.contains("<triples>") {
        tracing::warn!(
            raw_preview = %raw.chars().take(200).collect::<String>(),
            "compact model emitted deprecated <triples> block; ignoring per ADR-057 (triples-removed)"
        );
    }
    CompactOutput { summary }
}

/// Why one distillation/compaction call produced no usable summary.
///
/// Per the "LLM summaries must guarantee quality" principle, output that
/// carries no summary is **discarded** — it never lands in episodic memory and
/// never becomes the in-memory compaction marker. Every variant means the same
/// thing to the caller: this call produced no usable summary
/// (`SummaryError::Timeout` is raised by the caller when the call overruns the
/// ADR-083 deadline; the others come from [`validate_summary_output`]).
///
/// Retry policy lives in the caller, not here. Context compaction runs on the
/// session's current model only (ADR-131 §3.3.4) and fails explicitly with
/// `CompactionFailed` instead of falling back; the ADR-056 title/summary
/// distillation paths may retry another target.
#[derive(Debug, Clone)]
pub enum SummaryError {
    /// Model returned an empty response (or only thinking blocks).
    Empty(String),
    /// The LLM call did not finish within the compaction deadline
    /// (ADR-083).
    Timeout,
    /// ADR-131 §3.4: the model hit its output limit. A cut-off summary reads
    /// like a complete one and would land in history as if it were.
    Truncated,
}

impl std::fmt::Display for SummaryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SummaryError::Empty(hint) => {
                write!(f, "compact model returned empty response{hint}")
            }
            SummaryError::Timeout => write!(f, "compact model did not answer within its deadline"),
            SummaryError::Truncated => {
                write!(f, "compact model hit its output limit — summary is cut off")
            }
        }
    }
}

impl std::error::Error for SummaryError {}

/// Validate raw compact-model output.
///
/// The runtime writes the `<summary>` marker itself (ADR-131 §3.5), so the tag
/// is never required: a `<summary>` wrapper the model emits anyway — it often
/// mimics the marker it sees in the replayed history — is unwrapped, and a
/// plain answer is used whole.
///
/// There is no content scoring: only an answer carrying nothing at all fails.
/// Format (tables, bullet lists, section headings) and wording are the model's
/// business; the transport-level checks (`Truncated`, `Timeout`) cover output
/// that is genuinely unusable.
///
/// Returns the summary body the caller should use (sanitized by the caller).
fn validate_summary_output(raw: &str) -> std::result::Result<String, SummaryError> {
    let body = extract_block(raw, "summary").unwrap_or_else(|| raw.trim().to_string());
    if body.trim().is_empty() {
        return Err(SummaryError::Empty(
            " (response contained no summary text)".to_string(),
        ));
    }
    Ok(body)
}

/// Strict variant of [`parse_compact_output`] for production write paths.
///
/// An answer carrying no text at all is discarded; a stray `<summary>` wrapper
/// is unwrapped and a plain answer is kept whole — the runtime adds the marker.
pub fn parse_compact_output_strict(raw: &str) -> std::result::Result<CompactOutput, SummaryError> {
    let body = validate_summary_output(raw)?;
    // ADR-057 (triples-removed): `<triples>` block is ignored if the LLM
    // still emits one. We deliberately do NOT parse it.
    Ok(CompactOutput {
        summary: sanitize_summary_text(&body),
    })
}

/// ADR-061 §8.2/§8.3/§13.3: validated compaction summary output.
///
/// `summary` is the model's answer (a `<summary>` wrapper it emits anyway is
/// unwrapped; empty when it wrote none — production paths gate the output
/// through [`compact_with_llm`] first, so the raw text is never substituted);
/// `user_intent` is the `<user_intent>` block content, falling back to the
/// caller-supplied raw user messages when the LLM omits the block. Both are
/// sanitized so role labels / tool echoes do not land in the marker text (see
/// [`sanitize_summary_text`]).
#[derive(Debug, Clone)]
pub struct ValidatedSummary {
    pub summary: String,
    pub user_intent: String,
}

/// Parse and validate the compact model's raw output (ADR-061 §8).
///
/// - `<summary>` missing → degrades to empty (production callers run the
///   output through the quality gate in [`compact_with_llm`] first, so a
///   missing block here means the caller is on a defensive path; the raw
///   text is NEVER substituted as the summary).
/// - `<user_intent>` missing → `fallback_user_intent` (the raw user
///   messages joined by the caller, compaction markers excluded) is used;
///   when that is also absent the block degrades to empty rather than
///   failing the compaction (the marker structure must always parse).
pub fn parse_and_validate_summary(
    raw: &str,
    fallback_user_intent: Option<&str>,
) -> ValidatedSummary {
    let summary = sanitize_summary_text(&extract_block(raw, "summary").unwrap_or_default());
    let user_intent = extract_block(raw, "user_intent")
        .map(|s| sanitize_summary_text(&s))
        .or_else(|| fallback_user_intent.map(str::to_string))
        .unwrap_or_default();
    ValidatedSummary {
        summary,
        user_intent,
    }
}

/// Extract the text content between `<tag>` and `</tag>` markers.
fn extract_block(text: &str, tag: &str) -> Option<String> {
    let start_marker = format!("<{}>", tag);
    let end_marker = format!("</{}>", tag);
    let start = text.find(&start_marker)? + start_marker.len();
    let end = text[start..].find(&end_marker)?;
    Some(text[start..start + end].trim().to_string())
}

/// Lazily-compiled regex for **tool-role marker lines**.
///
/// Matches a line that echoes a tool call / result back into the summary,
/// e.g. `[Tool(bash)]: ...`, `[Tool]:`, `[tool_call]: ...`, `[tool_result]: ...`.
/// Such lines are raw tool interleavings, never knowledge — the whole line is
/// dropped when sanitizing.
fn tool_marker_line_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^\s*\[(?:tool(?:\([^\[\]]*\))?|thought|tool_call|tool_result)\]:")
            .expect("tool marker regex is valid")
    })
}

/// Lazily-compiled regex for **conversation-role markers** at line start.
///
/// Matches `[User]:`, `[Assistant]:`, `[System]:`, `[CompactionSummary]:` and
/// their lowercase JSONL variants (`[user]:`, `[assistant]:`, ...). The label
/// itself is stripped but any following text on the line is preserved.
fn role_marker_prefix_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^\s*\[(?:user|assistant|system|compaction_summary|compactionsummary)\]:\s*",
        )
        .expect("role marker regex is valid")
    })
}

/// Remove formatting artifacts from a compaction/distillation summary so the
/// text that lands in memory (Grafeo episodic) and in-memory context is clean
/// prose, never a verbatim echo of the conversation's role labels or tool
/// interleavings.
///
/// Two-stage cleanup:
/// 1. **Drop tool-echo lines entirely** — `[Tool(bash)]: <command>` etc. are
///    raw tool interleavings and are never knowledge worth remembering.
/// 2. **Strip conversation-role labels** (`[User]:`, `[Assistant]:`, ...) but
///    keep any following text on the line, so short-session raw-text fallback
///    (which stores the raw JSONL content as the summary) keeps the actual
///    dialogue without the labels.
///
/// The `[Tool result compressed...]` placeholder body is left untouched — it
/// is opaque tool *content* (handled by the prompt's acknowledgement rule),
/// not a role marker.
pub fn sanitize_summary_text(summary: &str) -> String {
    let tool_line = tool_marker_line_regex();
    let role_prefix = role_marker_prefix_regex();
    let mut out = Vec::with_capacity(summary.lines().count());
    for line in summary.lines() {
        if tool_line.is_match(line) {
            continue;
        }
        out.push(role_prefix.replace(line, "").to_string());
    }
    out.join("\n").trim().to_string()
}

// ---------------------------------------------------------------------------
// EpisodeDistiller
// ---------------------------------------------------------------------------

/// Distills conversation segments into semantic `DistilledEpisode` objects
/// using LLM-based extraction (natural-language output per ADR-011).
pub struct EpisodeDistiller;

impl EpisodeDistiller {
    /// Compact full conversation context into a natural-language summary.
    ///
    /// Used at 80% token usage threshold (context compaction) and for tail
    /// distillation at session close. The returned summary text is plain
    /// natural language — no JSON parsing needed.
    ///
    /// Returns the summary text (not a structured DistilledEpisode) so the
    /// caller can both write it to Grafeo and insert it into in-memory history.
    ///
    /// `identity_context` is the user's `UserProfile` formatted as text.
    /// When `Some`, it is embedded into the system prompt so the LLM writes
    /// the summary in the user's preferred language (see
    /// [`crate::prompt::build_compaction_system_prompt`]). Pass `None` when
    /// the session has no user profile yet (default → English summary).
    ///
    /// `compaction_prompt` is the agent-specific summarization directive from
    /// `prompts/summary.md` (see [`crate::package::prompt_builder::load_compaction_prompt`]).
    /// `None` falls back to the built-in [`crate::prompt::COMPACTION_SYSTEM_PROMPT`].
    ///
    /// Returns `(summary, usage)` per ADR-027 so callers can record raw
    /// Provider usage in [`crate::conversation::SessionTokens`].
    pub async fn compact_full_context(
        messages: &[ChatMessage],
        provider: &dyn Provider,
        model_name: &str,
        distill_max_tokens: u32,
        identity_context: Option<&str>,
        compaction_prompt: Option<&str>,
    ) -> Result<(String, UsageInfo)> {
        let messages_text = format_messages(messages);
        if messages_text.is_empty() {
            return Err(RuntimeError::Tool(
                "Cannot compact empty context".to_string(),
            ));
        }
        let prompt = crate::prompt::DISTILL_PROMPT.replace("{messages_text}", &messages_text);
        compact_with_llm(
            &prompt,
            provider,
            model_name,
            distill_max_tokens,
            identity_context,
            compaction_prompt.unwrap_or(crate::prompt::COMPACTION_SYSTEM_PROMPT),
        )
        .await
    }

    /// Compact a specific slice of in-memory messages (e.g. tail after last compaction).
    ///
    /// Same as `compact_full_context` but takes a slice reference for convenience
    /// when the caller already has the exact message range. `identity_context` is
    /// threaded through for the same language-aware reason as in
    /// [`Self::compact_full_context`], and `compaction_prompt` for the same
    /// per-agent summarization rules.
    ///
    /// Returns `(summary, usage)` per ADR-027 so callers can record raw
    /// Provider usage in [`crate::conversation::SessionTokens`].
    pub async fn compact_messages(
        messages: &[ChatMessage],
        provider: &dyn Provider,
        model_name: &str,
        distill_max_tokens: u32,
        identity_context: Option<&str>,
        compaction_prompt: Option<&str>,
    ) -> Result<(String, UsageInfo)> {
        Self::compact_full_context(
            messages,
            provider,
            model_name,
            distill_max_tokens,
            identity_context,
            compaction_prompt,
        )
        .await
    }

    /// Select the cheapest model from a list of `ModelCapabilitiesInfo`.
    ///
    /// Cost is estimated as `input_per_million + output_per_million`.
    /// Models without cost information are ranked last.
    /// Returns `None` if the list is empty.
    pub fn select_cheapest_model(
        models: &[ModelCapabilitiesInfo],
    ) -> Option<&ModelCapabilitiesInfo> {
        if models.is_empty() {
            return None;
        }

        models.iter().min_by(|a, b| {
            let cost_a = model_cost_score(a);
            let cost_b = model_cost_score(b);
            cost_a
                .partial_cmp(&cost_b)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Compute a cost score for a model (lower = cheaper).
///
/// Uses `input_per_million + output_per_million` as a simple heuristic.
/// Models without cost information get `f64::MAX` (ranked last).
pub fn model_cost_score(model: &ModelCapabilitiesInfo) -> f64 {
    match &model.cost {
        Some(cost) => {
            let input = cost.input_per_million.unwrap_or(0.0);
            let output = cost.output_per_million.unwrap_or(0.0);
            if input == 0.0 && output == 0.0 {
                // No meaningful cost data
                f64::MAX
            } else {
                input + output
            }
        }
        None => f64::MAX,
    }
}

/// Format a slice of `ChatMessage` into a human-readable text block for LLM-based
/// compaction & distillation.
///
/// ## Role label convention
///
/// Derived from [`acowork_core::message_origin::MessageOrigin`] — see
/// [`crate::message_view::transcript_label`]:
///
/// | Origin                              | Emitted label                                   |
/// |-------------------------------------|-------------------------------------------------|
/// | `CompactionMarker`                  | `[CompactionSummary]`                           |
/// | `InjectedNotice` (`User` + `name`)  | `[InjectedNotice]`                              |
/// | `System`                            | `[System]`                                      |
/// | `UserAuthored`                      | `[User]`                                        |
/// | `Assistant`                         | `[Assistant]`                                   |
/// | `Tool` (name set)                   | `[Tool(name={name}, id={tool_call_id})]`        |
/// | `Tool` (no name)                    | `[Tool]`                                        |
///
/// Enhanced Tool labels give the compaction LLM enough visibility to write
/// a meaningful summary (ADR-032). Tool-result compression is retired, so
/// every Tool label carries name + id when available.
pub(crate) fn format_messages(messages: &[ChatMessage]) -> String {
    messages
        .iter()
        // Authorship labelling is decided once, in `message_view` — the
        // compaction marker and runtime notices both travel as `User` rows,
        // and labelling a notice `[User]:` is what got a shell-job completion
        // quoted back as user intent under `<user_intent>`.
        .map(|msg| {
            format!(
                "[{}]: {}",
                crate::message_view::transcript_label(msg),
                msg.content
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Thinking control for every *auxiliary* request — compaction, session title,
/// search summary.
///
/// One definition, on purpose. Normal chat resolves its `thinking_mode` from
/// the model's capabilities (`ContextBuilder::build_chat_request`), while these
/// auxiliary call sites each hardcoded their own literal; that divergence is
/// what let `MiniMax-M3.1-Flash` answer 400 on compaction
/// (`thinking.type="disabled" ... not allowed`) while normal chat on the same
/// model worked — chat sent no `thinking` field at all.
///
/// `disabled` stays the intent here (a distillation prompt wants plain text,
/// not a reasoning dump), and the *capability* question — "may this model be
/// told not to think?" — is already answered one layer down: the OpenAI compat
/// ladder strips `thinking` and retries when a provider rejects it. That is why
/// no per-model flag is consulted: of 27 configured models, none declares
/// `capabilities.thinking_mode`, so deriving from caps would silently change
/// every reasoning model's compaction behaviour for zero real information.
pub(crate) fn aux_thinking_mode() -> Option<String> {
    Some("disabled".to_string())
}

/// ADR-131 §3.3/§3.4: send a **replayed** compaction request and gate the answer.
///
/// The request is built by the caller (`AgentLoop::build_compaction_request`) so
/// that it stays a byte-for-byte prefix of the previous real request: same
/// system prompt, same tools, same messages up to the cut, plus one appended
/// instruction. Prefix parameters (`tools` / `thinking_mode` / `reasoning_effort`)
/// stay unchanged across every round so the warm KV cache still hits.
///
/// Failure gates (after the stub-tool loop below):
///
/// 1. the output limit was hit — the summary is cut off and only looks complete;
/// 2. nothing but empty/thinking content came back.
///
/// **Tool-call loop (not a real tool loop):** the request carries tools for the
/// prefix cache, so the model may still act. Real tools are never executed.
/// Each tool call gets a fixed "tools disabled" stub result and the request is
/// resent for up to [`COMPACTION_TOOL_STUB_MAX_ROUNDS`] rounds until visible
/// content arrives. If a round also produced text, that text wins immediately.
///
/// A `<summary>` wrapper is optional — the runtime adds the marker
/// (ADR-131 §3.5). Every terminal failure returns an error, never a partial
/// summary written into history.
/// Returns `(summary, usage, llm_rounds)` — `llm_rounds` is how many stream
/// rounds were consumed (1 on a first-shot answer; higher when tool stubs
/// forced continuations).
pub(crate) async fn compact_request_with_llm(
    mut request: ChatRequest,
    provider: &dyn Provider,
) -> Result<(String, UsageInfo, u32)> {
    use crate::agent::compression_constants::COMPACTION_TOOL_STUB_MAX_ROUNDS;

    let mut total_usage = UsageInfo::default();
    let mut last_empty_hint = String::new();

    for round in 1..=COMPACTION_TOOL_STUB_MAX_ROUNDS {
        let outcome = drain_compaction_stream(&request, provider).await?;
        add_usage(&mut total_usage, &outcome.usage);

        if matches!(
            outcome.finish_reason.as_deref(),
            Some("length") | Some("max_tokens")
        ) {
            if outcome.usage.reasoning_tokens > 0 || outcome.reasoning_len > 0 {
                tracing::warn!(
                    round,
                    finish_reason = ?outcome.finish_reason,
                    completion_tokens = outcome.usage.completion_tokens,
                    reasoning_tokens = outcome.usage.reasoning_tokens,
                    reasoning_chars = outcome.reasoning_len,
                    text_len = outcome.text.trim().len(),
                    "compaction hit the output limit while reasoning was active — keep thinking_mode from the session head and raise SUMMARY_OUTPUT_BUDGET rather than disabling thinking"
                );
            }
            return Err(RuntimeError::Summary(SummaryError::Truncated));
        }

        let raw_content = outcome.text.trim();
        // Never fall back to `reasoning_content`: it is the model's internal
        // monologue, not a summary (ADR-131 §3.4; same as Codex / DSH).
        let content = strip_think_block(raw_content);
        if !content.is_empty() {
            if !outcome.tool_calls.is_empty() {
                tracing::warn!(
                    round,
                    tool_call_count = outcome.tool_calls.len(),
                    tool_names = ?outcome
                        .tool_calls
                        .iter()
                        .map(|c| c.function.name.as_str())
                        .collect::<Vec<_>>(),
                    text_len = content.len(),
                    "compact model called a tool but also wrote text — keeping the text, ignoring tools"
                );
            } else if round > 1 {
                tracing::info!(
                    round,
                    text_len = content.len(),
                    "compaction produced summary text after tool-stub round(s)"
                );
            }
            let summary = validate_summary_output(&content)?;
            return Ok((sanitize_summary_text(&summary), total_usage, round));
        }

        if !outcome.tool_calls.is_empty() && round < COMPACTION_TOOL_STUB_MAX_ROUNDS {
            tracing::warn!(
                round,
                tool_call_count = outcome.tool_calls.len(),
                tool_names = ?outcome
                    .tool_calls
                    .iter()
                    .map(|c| c.function.name.as_str())
                    .collect::<Vec<_>>(),
                "compact model called a tool with no summary text — stubbing tool results and continuing (tools not executed)"
            );
            append_tool_stub_round(&mut request, &outcome.tool_calls, raw_content);
            continue;
        }

        last_empty_hint = if raw_content.is_empty() {
            let budget_hint = if outcome.usage.reasoning_tokens > 0 || outcome.reasoning_len > 0 {
                "; reasoning likely exhausted the output budget — keep thinking_mode from the session head and raise SUMMARY_OUTPUT_BUDGET rather than disabling thinking (disabling zeros the prefix cache)"
            } else if !outcome.tool_calls.is_empty() {
                "; model kept calling tools after stub failures — no visible summary text"
            } else {
                ""
            };
            format!(
                " (content was empty after {round} round(s) — finish_reason={:?}, completion_tokens={}, reasoning_tokens={}, reasoning_chars={}, tool_calls={}{})",
                outcome.finish_reason,
                outcome.usage.completion_tokens,
                outcome.usage.reasoning_tokens,
                outcome.reasoning_len,
                outcome.tool_calls.len(),
                budget_hint
            )
        } else {
            " (response contained only thinking/reasoning blocks that were stripped; put the checkpoint in visible assistant content, not only inside thinking)".to_string()
        };
        break;
    }

    Err(RuntimeError::Summary(SummaryError::Empty(last_empty_hint)))
}

/// One streamed compaction round: content, tool calls, reasoning size, usage.
struct CompactionRoundOutcome {
    text: String,
    tool_calls: Vec<ToolCall>,
    reasoning_len: usize,
    finish_reason: Option<String>,
    usage: UsageInfo,
}

/// Drain one streaming compaction call.
///
/// Uses the same `chat_stream` entry point as a real turn so the wire shape
/// (`stream: true` + `stream_options`) matches the warm prefix cache.
async fn drain_compaction_stream(
    request: &ChatRequest,
    provider: &dyn Provider,
) -> Result<CompactionRoundOutcome> {
    use futures_util::StreamExt as _;
    use std::collections::{HashMap, HashSet};

    let stream = provider
        .chat_stream(request.clone())
        .await
        .map_err(RuntimeError::Core)?;
    let mut stream = Box::into_pin(stream);

    let mut text = String::new();
    let mut tool_calls: Vec<ToolCall> = Vec::new();
    let mut tool_call_args_buffer: HashMap<u64, String> = HashMap::new();
    let mut finished_tool_indices: HashSet<u64> = HashSet::new();
    let mut reasoning_len = 0usize;
    let mut finished: Option<ChatResponse> = None;

    while let Some(event) = stream.next().await {
        match event {
            StreamEvent::Content(chunk) => text.push_str(&chunk),
            StreamEvent::ToolCallStart(call) => tool_calls.push(call),
            StreamEvent::ToolCallChunk { index, arguments } => {
                if !finished_tool_indices.contains(&index) {
                    let buffer = tool_call_args_buffer.entry(index).or_default();
                    buffer.push_str(&arguments);
                    if serde_json::from_str::<serde_json::Value>(buffer).is_ok() {
                        finished_tool_indices.insert(index);
                    }
                }
            }
            StreamEvent::ReasoningContent(chunk) => reasoning_len += chunk.len(),
            StreamEvent::Error(err) => {
                return Err(RuntimeError::Core(acowork_core::AcoworkError::Provider(
                    acowork_core::ProviderError::unknown(format!(
                        "compaction stream failed: {}",
                        err.message
                    )),
                )));
            }
            StreamEvent::Finished(resp) => {
                finished = Some(resp);
                break;
            }
        }
    }

    let Some(response) = finished else {
        return Err(RuntimeError::Summary(SummaryError::Truncated));
    };
    let usage = response.usage.clone().unwrap_or_default();

    // Prefer stream Content; some stubs/providers only land text on Finished.
    if text.is_empty() && !response.content.is_empty() {
        text = response.content.clone();
    }
    if let Some(resp_tools) = response.tool_calls.clone() {
        // Finished carries complete tool calls when the provider omits
        // ToolCallStart during streaming.
        tool_calls = resp_tools;
    } else {
        for (i, tc) in tool_calls.iter_mut().enumerate() {
            if let Some(args) = tool_call_args_buffer.get(&(i as u64))
                && (tc.function.arguments.is_empty() || tc.function.arguments == "{}")
            {
                tc.function.arguments = args.clone();
            }
        }
    }

    Ok(CompactionRoundOutcome {
        text,
        tool_calls,
        reasoning_len,
        finish_reason: response.finish_reason.clone(),
        usage,
    })
}

fn append_tool_stub_round(request: &mut ChatRequest, tool_calls: &[ToolCall], assistant_text: &str) {
    use crate::agent::compression_constants::COMPACTION_TOOL_DISABLED_STUB;

    request.messages.push(ChatMessage::assistant_with_tools(
        assistant_text.to_string(),
        tool_calls.to_vec(),
    ));
    for call in tool_calls {
        request
            .messages
            .push(ChatMessage::tool(&call.id, COMPACTION_TOOL_DISABLED_STUB));
    }
}

fn add_usage(total: &mut UsageInfo, round: &UsageInfo) {
    total.prompt_tokens = total.prompt_tokens.saturating_add(round.prompt_tokens);
    total.completion_tokens = total
        .completion_tokens
        .saturating_add(round.completion_tokens);
    total.total_tokens = total.total_tokens.saturating_add(round.total_tokens);
    total.cache_read_tokens = total
        .cache_read_tokens
        .saturating_add(round.cache_read_tokens);
    total.cache_write_tokens = total
        .cache_write_tokens
        .saturating_add(round.cache_write_tokens);
    total.reasoning_tokens = total
        .reasoning_tokens
        .saturating_add(round.reasoning_tokens);
}

/// Send a compaction prompt to the LLM and return the plain-text response.
///
/// Per [ADR-011], the LLM outputs natural language — no JSON parsing needed.
///
/// Core LLM-based compaction call shared by all distillation paths.
///
/// Builds the ChatRequest, sends it to the provider, strips thinking blocks
/// from the response, and returns the summary. `thinking_mode` comes from
/// [`aux_thinking_mode`] — the single definition for every auxiliary call.
///
/// `system_prompt` is passed through to
/// [`crate::prompt::build_compaction_system_prompt`] together with
/// `identity_context` so the summary lands in the user's preferred language.
///
/// Returns `(summary, usage)` so the caller can record raw Provider usage
/// in the session's [`SessionTokens`] accumulator (ADR-027). `usage` is the
/// raw `UsageInfo` from the response, or `UsageInfo::default()` if the
/// Provider did not return one — callers must check `usage.prompt_tokens > 0`
/// before treating the values as a real cost record.
pub(crate) async fn compact_with_llm(
    prompt: &str,
    provider: &dyn Provider,
    model_name: &str,
    max_tokens: u32,
    identity_context: Option<&str>,
    system_prompt: &str,
) -> Result<(String, UsageInfo)> {
    let system_prompt =
        crate::prompt::build_compaction_system_prompt(system_prompt, identity_context);

    // Explicitly disable deep thinking for compaction/distillation.
    // Reasoning models may otherwise put the entire summary in
    // reasoning_content, leaving content empty and causing compaction
    // to fail silently.
    let request = ChatRequest {
        model: model_name.to_string(),
        messages: vec![
            ChatMessage {
                role: MessageRole::System,
                content: system_prompt,
                ..Default::default()
            },
            ChatMessage::user(prompt),
        ],
        temperature: None,
        max_tokens: Some(max_tokens),
        tools: None,
        reasoning_effort: None,
        thinking_mode: aux_thinking_mode(),
    };

    let response = provider.chat(request).await.map_err(RuntimeError::Core)?;

    // ADR-027: capture raw Provider usage for session token accounting.
    // Providers that omit usage (e.g. some local mocks) yield
    // `UsageInfo::default()` — callers can detect this by `prompt_tokens == 0`.
    let usage = response.usage.unwrap_or_default();

    // Strip any thinking/reasoning blocks that may have leaked into content.
    // NEVER fall back to reasoning_content — it is the model's internal
    // monologue, not a useful summary.
    let raw_content = response.content.trim();
    let summary = strip_think_block(raw_content);
    if summary.is_empty() {
        let hint = if !raw_content.is_empty() {
            " (response contained only thinking/reasoning blocks that were stripped)"
        } else {
            " (content was empty — model may have ignored thinking_mode=disabled)"
        };
        return Err(RuntimeError::Summary(SummaryError::Empty(hint.to_string())));
    }
    // Quality gate: empty or low-quality output is an error; a tagless answer
    // is kept whole after a warning (see `validate_summary_output`). The
    // caller owns the retry policy: it drops a rejected output and steps down
    // to the next distillation target.
    validate_summary_output(&summary).map_err(RuntimeError::Summary)?;
    Ok((summary, usage))
}

/// Generate a session title from the first user message using the compact model.
///
/// Unlike [`compact_with_llm`], this is a minimal single-message call:
/// - No system prompt
/// - No identity block injection (language is already resolved into `{language}`)
/// - Lower `max_tokens` (title is ≤SESSION_TITLE_MAX_CHARS chars)
///
/// `prompt` should be [`crate::prompt::TITLE_PROMPT`] with `{language}` and
/// `{user_message}` already resolved by the caller.
///
/// Returns `(title, usage)` so the caller can record raw Provider usage in
/// the session's [`SessionTokens`] accumulator (ADR-027). `usage` is the
/// raw `UsageInfo` from the response, or `UsageInfo::default()` if absent.
pub async fn compact_session_title_with_llm(
    prompt: &str,
    provider: &dyn Provider,
    model_name: &str,
    max_tokens: u32,
) -> Result<(String, UsageInfo)> {
    // Explicitly disable deep thinking for title generation.
    // Reasoning models (DeepSeek, o-series) may otherwise put the entire
    // response in reasoning_content, leaving content empty — and
    // reasoning_content is the model's internal monologue, not a title.
    // If the model ignores this hint and still returns empty content,
    // the caller falls back to truncating the user message.
    let request = ChatRequest {
        model: model_name.to_string(),
        messages: vec![ChatMessage::user(prompt)],
        temperature: Some(0.3),
        max_tokens: Some(max_tokens),
        tools: None,
        reasoning_effort: None,
        thinking_mode: aux_thinking_mode(),
    };

    let response = provider.chat(request).await.map_err(RuntimeError::Core)?;

    // ADR-027: capture raw Provider usage for session token accounting.
    let usage = response.usage.unwrap_or_default();

    // Never fall back to reasoning_content — it is the model's internal
    // monologue and unsuitable as a user-facing title.
    const MAX_RAW_LEN: usize = 500;
    let raw_content: String = response.content.chars().take(MAX_RAW_LEN).collect();
    let title = strip_think_block(&raw_content);
    if title.is_empty() {
        let hint = if !raw_content.trim().is_empty() {
            " (response contained only thinking/reasoning blocks that were stripped)"
        } else {
            " (content was empty — model may have ignored thinking_mode=disabled)"
        };
        return Err(RuntimeError::Tool(format!(
            "Title model returned empty response{hint}"
        )));
    }
    Ok((title, usage))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use acowork_core::message_origin::COMPACTION_SUMMARY_NAME;

    use super::*;
    use acowork_core::providers::traits::{FunctionCall, ToolCall as TraitToolCall};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// One scripted stream round for [`StubProvider`].
    struct StubRound {
        content: String,
        usage: Option<UsageInfo>,
        finish_reason: Option<String>,
        tool_calls: Vec<TraitToolCall>,
    }

    /// Minimal stub Provider that returns canned streaming rounds.
    ///
    /// Used to verify that `compact_with_llm` / `compact_session_title_with_llm`
    /// correctly thread `UsageInfo` through their return tuple (ADR-027), and
    /// that `compact_request_with_llm` can stub tool calls across rounds.
    struct StubProvider {
        rounds: Vec<StubRound>,
        call_idx: Arc<AtomicUsize>,
    }

    impl StubProvider {
        fn new(content: &str) -> Self {
            Self {
                rounds: vec![StubRound {
                    content: content.to_string(),
                    usage: None,
                    finish_reason: None,
                    tool_calls: Vec::new(),
                }],
                call_idx: Arc::new(AtomicUsize::new(0)),
            }
        }
        fn with_usage(content: &str, usage: UsageInfo) -> Self {
            Self {
                rounds: vec![StubRound {
                    content: content.to_string(),
                    usage: Some(usage),
                    finish_reason: None,
                    tool_calls: Vec::new(),
                }],
                call_idx: Arc::new(AtomicUsize::new(0)),
            }
        }
        /// ADR-131 §3.4: simulate a provider that stopped for a non-answer reason.
        fn with_finish_reason(mut self, reason: &str) -> Self {
            if let Some(round) = self.rounds.last_mut() {
                round.finish_reason = Some(reason.to_string());
            }
            self
        }
        fn with_tool_call(mut self, id: &str, name: &str) -> Self {
            if let Some(round) = self.rounds.last_mut() {
                round.tool_calls.push(TraitToolCall {
                    id: id.to_string(),
                    call_type: "function".to_string(),
                    function: FunctionCall {
                        name: name.to_string(),
                        arguments: "{}".to_string(),
                    },
                });
            }
            self
        }
        /// Queue an extra stream round (used after the first call is consumed).
        fn then_text(mut self, content: &str) -> Self {
            self.rounds.push(StubRound {
                content: content.to_string(),
                usage: None,
                finish_reason: None,
                tool_calls: Vec::new(),
            });
            self
        }
        fn current_round(&self) -> &StubRound {
            let idx = self
                .call_idx
                .load(Ordering::SeqCst)
                .min(self.rounds.len().saturating_sub(1));
            &self.rounds[idx]
        }
    }

    #[async_trait::async_trait]
    impl Provider for StubProvider {
        fn name(&self) -> &str {
            "stub"
        }
        async fn chat(
            &self,
            _request: ChatRequest,
        ) -> std::result::Result<ChatResponse, acowork_core::AcoworkError> {
            let round = self.current_round();
            Ok(ChatResponse {
                content: round.content.clone(),
                usage: round.usage.clone(),
                finish_reason: round.finish_reason.clone(),
                tool_calls: if round.tool_calls.is_empty() {
                    None
                } else {
                    Some(round.tool_calls.clone())
                },
                ..Default::default()
            })
        }
        async fn chat_stream(
            &self,
            _request: ChatRequest,
        ) -> std::result::Result<
            Box<dyn futures_core::Stream<Item = StreamEvent> + Send>,
            acowork_core::AcoworkError,
        > {
            let idx = self.call_idx.fetch_add(1, Ordering::SeqCst);
            let round = self
                .rounds
                .get(idx)
                .or_else(|| self.rounds.last())
                .expect("stub has at least one round");
            let mut events: Vec<StreamEvent> = Vec::new();
            if !round.content.is_empty() {
                events.push(StreamEvent::Content(round.content.clone()));
            }
            for call in &round.tool_calls {
                events.push(StreamEvent::ToolCallStart(call.clone()));
            }
            events.push(StreamEvent::Finished(ChatResponse {
                content: round.content.clone(),
                usage: round.usage.clone(),
                finish_reason: round.finish_reason.clone().or_else(|| {
                    if round.tool_calls.is_empty() {
                        Some("stop".to_string())
                    } else {
                        Some("tool_calls".to_string())
                    }
                }),
                tool_calls: if round.tool_calls.is_empty() {
                    None
                } else {
                    Some(round.tool_calls.clone())
                },
                ..Default::default()
            }));
            Ok(Box::new(futures_util::stream::iter(events)))
        }
        async fn chat_token_count(
            &self,
            _messages: &[acowork_core::providers::traits::ChatMessage],
        ) -> std::result::Result<u64, acowork_core::AcoworkError> {
            Ok(0)
        }
    }

    /// ADR-131 §3.4: with the wire tools on the request (they must be there for
    /// the prefix cache to hit), the old `tools: None` no longer physically stops
    /// a model from acting instead of summarizing — these three checks do.
    fn compaction_stub_request() -> ChatRequest {
        ChatRequest {
            model: "compact-model".to_string(),
            messages: vec![ChatMessage::user("replayed history")],
            temperature: None,
            max_tokens: Some(4096),
            tools: None,
            reasoning_effort: None,
            thinking_mode: None,
        }
    }

    #[tokio::test]
    async fn compact_request_rejects_a_truncated_summary() {
        let provider = StubProvider::new("<summary>half a sum").with_finish_reason("length");
        let err = compact_request_with_llm(compaction_stub_request(), &provider)
            .await
            .unwrap_err();
        assert!(
            matches!(err, RuntimeError::Summary(SummaryError::Truncated)),
            "a cut-off summary must be rejected, got: {err}"
        );

        // Anthropic spells the same condition differently.
        let provider = StubProvider::new("<summary>half a sum").with_finish_reason("max_tokens");
        let err = compact_request_with_llm(compaction_stub_request(), &provider)
            .await
            .unwrap_err();
        assert!(matches!(err, RuntimeError::Summary(SummaryError::Truncated)));
    }

    #[tokio::test]
    async fn compact_request_keeps_text_even_when_a_tool_was_also_called() {
        // Same round produced tool_calls and visible text — text wins, no stub loop.
        let provider = StubProvider::new("任务已完成一半，测试仍红。")
            .with_tool_call("call_1", "bash")
            .with_finish_reason("tool_calls");
        let (summary, _usage, rounds) = compact_request_with_llm(compaction_stub_request(), &provider)
            .await
            .expect("text alongside a tool call must still be accepted");
        assert_eq!(summary, "任务已完成一半，测试仍红。");
        assert_eq!(rounds, 1);
    }

    #[tokio::test]
    async fn compact_request_stubs_tools_and_waits_for_text_on_a_later_round() {
        // Round 1: tool only. Round 2: summary text after the stub failure.
        let provider = StubProvider::new("")
            .with_tool_call("call_1", "bash")
            .with_finish_reason("tool_calls")
            .then_text("## Current Goal and Progress\n- resume the failed compact");
        let (summary, _usage, rounds) = compact_request_with_llm(compaction_stub_request(), &provider)
            .await
            .expect("stubbed tool rounds must eventually accept summary text");
        assert!(summary.contains("resume the failed compact"));
        assert_eq!(rounds, 2);
        assert_eq!(
            provider.call_idx.load(Ordering::SeqCst),
            2,
            "exactly two stream rounds: tool then text"
        );
    }

    /// ADR-131 §3.4: a complete, tool-free answer with no `<summary>` block is
    /// kept whole (warning only) — the model answered, just without the tag.
    #[tokio::test]
    async fn compact_request_keeps_output_without_a_summary_block() {
        let provider = StubProvider::new("Here is what happened: everything is fine.");
        let (summary, _usage, rounds) = compact_request_with_llm(compaction_stub_request(), &provider)
            .await
            .expect("a tagless answer must not fail the compaction");
        assert_eq!(summary, "Here is what happened: everything is fine.");
        assert_eq!(rounds, 1);
    }

    #[tokio::test]
    async fn compact_request_returns_only_the_summary_block() {
        let provider = StubProvider::new(
            "here you go:\n<summary>the work is half done, tests still red</summary>\ndone",
        );
        let (summary, _usage, rounds) = compact_request_with_llm(compaction_stub_request(), &provider)
            .await
            .expect("a clean answer is accepted");
        assert_eq!(summary, "the work is half done, tests still red");
        assert_eq!(rounds, 1);
    }

    #[tokio::test]
    async fn test_compact_with_llm_returns_usage_tuple_when_provider_supplies_it() {
        // ADR-027: Provider returning usage must thread through (String, UsageInfo).
        let provider = StubProvider::with_usage(
            "<summary>a concise summary of the conversation here</summary>",
            UsageInfo {
                prompt_tokens: 4_000,
                completion_tokens: 800,
                total_tokens: 4_800,
                ..Default::default()
            },
        );
        let result = compact_with_llm(
            "ignored",
            &provider,
            "model",
            1024,
            None,
            crate::prompt::COMPACTION_SYSTEM_PROMPT,
        )
        .await;
        let (summary, usage) = result.expect("compact_with_llm should succeed");
        assert!(
            summary.contains("a concise summary of the conversation"),
            "summary must be the raw marker-carrying output, got: {summary}"
        );
        assert_eq!(usage.prompt_tokens, 4_000);
        assert_eq!(usage.completion_tokens, 800);
        assert_eq!(usage.total_tokens, 4_800);
    }

    #[tokio::test]
    async fn test_compact_with_llm_returns_zero_usage_when_provider_omits_it() {
        // ADR-027 "宁可 miss 也不估计": when Provider returns no usage,
        // the second tuple element is UsageInfo::default() (all zeros).
        let provider =
            StubProvider::new("<summary>a concise summary of the conversation here</summary>");
        let result = compact_with_llm(
            "ignored",
            &provider,
            "model",
            1024,
            None,
            crate::prompt::COMPACTION_SYSTEM_PROMPT,
        )
        .await;
        let (_summary, usage) = result.expect("compact_with_llm should succeed");
        assert_eq!(usage.prompt_tokens, 0);
        assert_eq!(usage.completion_tokens, 0);
    }

    #[tokio::test]
    async fn compact_messages_keeps_markerless_output() {
        // Tail-distillation entry point (used by close_session_inner) runs the
        // same gate: plain text is kept as the summary; only empty or
        // clearly-unusable output fails.
        let provider = StubProvider::new(
            "确认 disable 路径已清理 pending 槽位。\n开始实施。改两处：\n1. 删除 resolve_distill_model 调用\n2. 验证 fallback 链",
        );
        let messages = vec![ChatMessage {
            role: MessageRole::User,
            content: "你好，请帮我分析这个问题".to_string(),
            ..Default::default()
        }];
        let (summary, _usage) =
            EpisodeDistiller::compact_messages(&messages, &provider, "model", 1024, None, None)
                .await
                .expect("markerless output must be kept, not rejected");
        assert!(summary.contains("resolve_distill_model"));
    }

    #[tokio::test]
    async fn test_compact_session_title_with_llm_returns_usage_tuple() {
        // Title generation also returns (title, usage) per ADR-027.
        let provider = StubProvider::with_usage(
            "Rust async ownership",
            UsageInfo {
                prompt_tokens: 200,
                completion_tokens: 10,
                total_tokens: 210,
                ..Default::default()
            },
        );
        let result = compact_session_title_with_llm("ignored", &provider, "model", 64).await;
        let (title, usage) = result.expect("title generation should succeed");
        assert_eq!(title, "Rust async ownership");
        assert_eq!(usage.prompt_tokens, 200);
        assert_eq!(usage.completion_tokens, 10);
    }

    #[test]
    fn test_select_cheapest_model_empty() {
        assert!(EpisodeDistiller::select_cheapest_model(&[]).is_none());
    }

    #[test]
    fn test_select_cheapest_model_single() {
        let models = vec![model_info("cheap-model", Some((0.5, 1.5)), 8192)];
        let selected = EpisodeDistiller::select_cheapest_model(&models);
        assert!(selected.is_some());
        assert_eq!(selected.unwrap().name.as_deref(), Some("cheap-model"));
    }

    #[test]
    fn test_select_cheapest_model_multiple() {
        let models = vec![
            model_info("expensive-model", Some((5.0, 15.0)), 32768),
            model_info("cheap-model", Some((0.1, 0.2)), 8192),
            model_info("unknown-cost-model", None, 128000),
        ];
        let selected = EpisodeDistiller::select_cheapest_model(&models);
        assert!(selected.is_some());
        assert_eq!(selected.unwrap().name.as_deref(), Some("cheap-model"));
    }

    #[test]
    fn test_format_messages_basic() {
        // Basic System / User / Assistant messages — no name metadata.
        let messages = vec![
            ChatMessage::system("System prompt"),
            ChatMessage::user("Hello"),
            ChatMessage::assistant("Hi there!"),
        ];
        let text = format_messages(&messages);
        assert!(text.starts_with("[System]: System prompt"));
        assert!(text.contains("[User]: Hello"));
        assert!(text.contains("[Assistant]: Hi there!"));
    }

    #[test]
    fn test_format_messages_compaction_summary() {
        // Any message with name="compaction_summary" should be labelled
        // as "CompactionSummary" regardless of role (the marker lives at
        // `User` role in memory — see `HistoryManager::replace_middle_with_summary`).
        let mut msg = ChatMessage::assistant("Previous conversation summary");
        msg.name = Some(COMPACTION_SUMMARY_NAME.to_string());
        let messages = vec![ChatMessage::user("Hello"), msg];
        let text = format_messages(&messages);
        assert!(
            text.contains("[CompactionSummary]"),
            "compaction summary should be labelled with a distinct role label, got:\n{}",
            text
        );
        assert!(
            text.contains("Previous conversation summary"),
            "content must be preserved verbatim, got:\n{}",
            text
        );
    }

    #[test]
    fn test_format_messages_tool_without_name_uses_bare_label() {
        // A Tool message without a `name` field should still label as
        // "[Tool]" (regardless of content).
        let msg = ChatMessage {
            role: MessageRole::Tool,
            content: "any tool output".into(),
            name: None,
            tool_call_id: Some("call_abc".to_string()),
            ..Default::default()
        };
        let messages = vec![msg];
        let text = format_messages(&messages);
        assert!(
            text.contains("[Tool]:"),
            "Tool without name should label as bare [Tool]:\n{}",
            text
        );
    }

    #[test]
    fn test_format_messages_compressed_tool_with_name() {
        // A Tool message with compressed placeholder AND name+tool_call_id
        // should emit [Tool(name=my_tool, id=toolu_xxx)].
        let msg = ChatMessage {
            role: MessageRole::Tool,
            content: "[Tool result compressed. Re-invoke the tool to re-fetch the content.]".into(),
            name: Some("codebase_reader".to_string()),
            tool_call_id: Some("toolu_xyz".to_string()),
            ..Default::default()
        };
        let messages = vec![msg];
        let text = format_messages(&messages);
        assert!(
            text.contains("[Tool(name=codebase_reader, id=toolu_xyz)]"),
            "compressed Tool must include name and id in role label, got:\n{}",
            text
        );
    }

    #[test]
    fn test_format_messages_plain_tool_with_name() {
        // A non-compressed Tool message with name set should show
        // [Tool(name=my_tool)].
        let msg = ChatMessage {
            role: MessageRole::Tool,
            content: "Normal tool output with some text".into(),
            name: Some("shell_exec".to_string()),
            tool_call_id: Some("call_abc".to_string()),
            ..Default::default()
        };
        let messages = vec![msg];
        let text = format_messages(&messages);
        assert!(
            text.contains("[Tool(name=shell_exec, id=call_abc)]"),
            "plain Tool with name should label with name + id, got:\n{}",
            text
        );
        assert!(
            text.contains("Normal tool output"),
            "content must be preserved"
        );
    }

    #[test]
    fn test_model_cost_score_no_cost() {
        let model = model_info("", None, 8192);
        assert_eq!(model_cost_score(&model), f64::MAX);
    }

    #[test]
    fn test_model_cost_score_with_cost() {
        let model = model_info("", Some((3.0, 6.0)), 8192);
        assert!((model_cost_score(&model) - 9.0).abs() < 0.001);
    }

    fn model_info(
        name: &str,
        cost: Option<(f64, f64)>,
        context_window: u64,
    ) -> ModelCapabilitiesInfo {
        ModelCapabilitiesInfo {
            context_window,
            max_output_tokens: 4096,
            max_input_tokens: None,
            supports_tool_calling: true,
            supports_reasoning: None,
            supports_attachment: None,
            supports_temperature: None,
            cost: cost.map(|(input, output)| acowork_core::protocol::ModelCostInfo {
                input_per_million: Some(input),
                output_per_million: Some(output),
            }),
            modalities: None,
            name: if name.is_empty() {
                None
            } else {
                Some(name.to_string())
            },
            family: None,
            knowledge_cutoff: None,
            default_reasoning_effort: None,
            thinking_mode: None,
            reasoning_efforts: None,
        }
    }

    #[test]
    fn parse_and_validate_summary_extracts_both_blocks() {
        let raw = "<summary>Work done</summary>\n\
                   <user_intent>Fix the bug</user_intent>\n\
                   <triples>A | rel | B</triples>";
        let parsed = parse_and_validate_summary(raw, None);
        assert_eq!(parsed.summary, "Work done");
        assert_eq!(parsed.user_intent, "Fix the bug");
    }

    #[test]
    fn parse_and_validate_summary_missing_summary_degrades_to_empty() {
        // No raw-text fallback: a missing <summary> block yields an empty
        // summary (production paths gate the output through
        // compact_with_llm before parsing, so this is a defensive path).
        let raw = "plain prose without tags";
        let parsed = parse_and_validate_summary(raw, None);
        assert!(parsed.summary.is_empty());
        assert!(parsed.user_intent.is_empty());
    }

    #[test]
    fn parse_and_validate_summary_missing_user_intent_falls_back() {
        let raw = "<summary>Work done</summary>";
        let parsed = parse_and_validate_summary(raw, Some("user said: do X"));
        assert_eq!(parsed.summary, "Work done");
        assert_eq!(parsed.user_intent, "user said: do X");
    }

    #[test]
    fn parse_and_validate_summary_sanitizes_both_blocks() {
        let raw = "<summary>prose\n[User]: echo</summary>\n\
                   <user_intent>intent\n[Tool(bash)]: ls</user_intent>";
        let parsed = parse_and_validate_summary(raw, None);
        assert!(!parsed.summary.contains("[User]:"));
        assert!(!parsed.user_intent.contains("[Tool(bash)]:"));
        assert!(parsed.summary.contains("prose"));
        assert!(parsed.user_intent.contains("intent"));
    }

    // -------------------------------------------------------------------------
    // Summary quality gate (P1: quality-over-nothing) — validate_summary_output
    // -------------------------------------------------------------------------

    #[test]
    fn validate_summary_output_uses_tagless_answer() {
        // Plain handoff text is the normal case — the runtime adds the marker.
        let raw = "确认 disable 路径已清理 pending 槽位。\n开始实施。改两处：\n1. 删除 resolve_distill_model 调用\n2. 验证 fallback 链";
        let body = validate_summary_output(raw).expect("plain handoff text must not fail");
        assert_eq!(body, raw);
    }

    #[test]
    fn validate_summary_output_unwraps_a_stray_summary_tag() {
        // The model sometimes mimics the marker it sees in the replayed
        // history; unwrap it so the marker is never nested.
        let body = validate_summary_output("<summary>压缩摘要正文，内容足够长。</summary>")
            .expect("a stray wrapper must be unwrapped, not rejected");
        assert_eq!(body, "压缩摘要正文，内容足够长。");
    }

    #[test]
    fn validate_summary_output_rejects_empty_block() {
        let err = validate_summary_output("<summary>  </summary>").unwrap_err();
        assert!(matches!(err, SummaryError::Empty(_)));
    }

    #[test]
    fn validate_summary_output_accepts_any_non_empty_body() {
        // No content scoring: short placeholder, verbatim role labels, tables,
        // file:line references are all the model's business. Only nothing fails.
        assert!(validate_summary_output("<summary>ok</summary>").is_ok());
        assert!(
            validate_summary_output(
                "<summary>[User]: 你好\n[Assistant]: 我来看一下\n对话已抄入摘要。</summary>"
            )
            .is_ok(),
            "role labels are sanitized later, not a compaction failure"
        );
    }

    #[test]
    fn validate_summary_output_accepts_table_and_file_line() {
        // Formatting is not quality: a structured summary with a Markdown
        // table and a file:line reference is exactly what the compaction
        // prompt asks for ("file paths, commands, ids, exact names").
        let raw = "<summary>## 任务背景\n六个 app 等待发布。\n| app | 版本 |\n| deckcraft | 0.20.0 |\n修复点在 bridge/hosted-bridge.js:42。\n最终全部打包完成。</summary>";
        assert!(
            validate_summary_output(raw).is_ok(),
            "table + file:line must be accepted"
        );
    }

    #[test]
    fn validate_summary_output_accepts_clean_block() {
        let raw = "<summary>用户要求查找 running 和 retry 相关的 UI 元素，最终定位到 RetryWaitBanner 组件并确认了开关逻辑。</summary>";
        assert!(validate_summary_output(raw).is_ok());
    }

    #[test]
    fn parse_compact_output_strict_ok() {
        // Triples-removed: strict parser now only checks the <summary> block.
        let raw =
            "<summary>用户修复了上下文压缩的摘要质量问题，并验证了三层 fallback 链。</summary>";
        let parsed =
            parse_compact_output_strict(raw).expect("valid output must parse in strict mode");
        assert!(parsed.summary.contains("摘要质量"));
    }

    #[test]
    fn parse_compact_output_strict_keeps_tagless_answer() {
        let parsed = parse_compact_output_strict("plain prose without tags")
            .expect("tagless answer must be kept whole");
        assert_eq!(parsed.summary, "plain prose without tags");
    }

    #[test]
    fn sanitize_drops_tool_echo_lines() {
        // Tool-call/result echoes must be dropped whole — they are raw tool
        // interleavings, never knowledge. This mirrors the garbage observed in
        // real episodic memories (see the "[Tool(bash)]:" sample).
        let raw = "用户要求查找 running 和 retry 相关的 UI 元素。\n\
                   [Tool(bash)]: === \"running\" 出现在哪里 ===\n\
                   grep -rn \"running\" apps/acowork-desktop/src/components/chat/\n\
                   [Tool(file_read)]: 420: const sessionState = ...\n\
                   最终定位到 RetryWaitBanner 组件。";
        let cleaned = sanitize_summary_text(raw);
        assert!(
            !cleaned.contains("[Tool(bash)]"),
            "tool echo must be dropped, got:\n{cleaned}"
        );
        assert!(
            !cleaned.contains("[Tool(file_read)]"),
            "tool echo must be dropped, got:\n{cleaned}"
        );
        assert!(
            cleaned.contains("用户要求查找 running"),
            "real prose must survive"
        );
        assert!(
            cleaned.contains("RetryWaitBanner"),
            "real prose must survive"
        );
    }

    #[test]
    fn sanitize_drops_thought_and_lowercase_tool_roles() {
        // JSONL raw fallback path uses lowercase roles (tool_call / tool_result
        // / thought) — those must be dropped too.
        let raw = "[user]: 你好\n\
                   [assistant]: 我来看一下\n\
                   [thought]: 需要搜索代码\n\
                   [tool_call]: {\"tool\":\"glob_search\"}\n\
                   [tool_result]: 找到 3 个文件\n\
                   [assistant]: 已经找到。";
        let cleaned = sanitize_summary_text(raw);
        assert!(
            !cleaned.contains("[tool_call]"),
            "tool_call line must be dropped"
        );
        assert!(
            !cleaned.contains("[tool_result]"),
            "tool_result line must be dropped"
        );
        assert!(
            !cleaned.contains("[thought]"),
            "thought line must be dropped"
        );
        assert!(cleaned.contains("你好"), "dialogue content must survive");
        assert!(
            cleaned.contains("我来看一下"),
            "dialogue content must survive"
        );
        assert!(
            cleaned.contains("已经找到"),
            "dialogue content must survive"
        );
    }

    #[test]
    fn sanitize_strips_conversation_role_labels_keeps_text() {
        // Conversation-role labels ([User]: / [Assistant]:) are stripped but
        // the following text on the line is preserved.
        let raw = "[User]: 请重构 Settings 页面\n\
                   [Assistant]: 好的，我准备开始重构\n\
                   [CompactionSummary]: 此前已定位到 ChatPanel 的问题";
        let cleaned = sanitize_summary_text(raw);
        assert!(!cleaned.contains("[User]"), "label must be stripped");
        assert!(!cleaned.contains("[Assistant]"), "label must be stripped");
        assert!(
            !cleaned.contains("[CompactionSummary]"),
            "label must be stripped"
        );
        assert!(cleaned.contains("请重构 Settings 页面"));
        assert!(cleaned.contains("好的，我准备开始重构"));
        assert!(cleaned.contains("ChatPanel"));
    }

    #[test]
    fn sanitize_preserves_placeholder_body_and_normal_prose() {
        // The "[Tool result compressed...]" placeholder body is opaque tool
        // content (not a role marker) — it must survive. Normal prose with
        // bracketed terms must not be mangled either.
        let raw = "此前工具结果被压缩。\n\
                   [Tool result compressed. Re-invoke the tool to re-fetch the content.]\n\
                   [重要] 下一步需要验证。";
        let cleaned = sanitize_summary_text(raw);
        assert!(
            cleaned.contains("Tool result compressed"),
            "placeholder body must survive"
        );
        assert!(cleaned.contains("此前工具结果被压缩"));
        assert!(
            cleaned.contains("[重要] 下一步需要验证"),
            "unrelated bracketed text must survive"
        );
    }

    #[test]
    fn parse_compact_output_sanitizes_summary_block() {
        // Sanitize contract: even if a future write path stores summaries in
        // Grafeo (e.g. via agent-driven `memory_store`), tool echoes must
        // never survive into the parsed summary text. This guards the
        // legacy-internal `parse_compact_output` path; `parse_compact_output_strict`
        // (the gate-enforced variant) covers the same invariant via the
        // quality gate.
        let raw =
            "<summary>用户要求查找 UI 元素。\n[Tool(bash)]: grep ...\n定位到 Banner。</summary>";
        let parsed = parse_compact_output(raw);
        assert!(
            !parsed.summary.contains("[Tool(bash)]"),
            "summary must be clean of tool echoes"
        );
        assert!(parsed.summary.contains("用户要求查找 UI 元素"));
        assert!(parsed.summary.contains("Banner"));
    }

    #[test]
    fn parse_compact_output_ignores_legacy_triples_block() {
        // ADR-057 (triples-removed): a legacy <triples> block the model still
        // emits must be ignored — its content must never leak into the
        // episodic summary (which would otherwise store garbage triples).
        let raw = "<summary>用户完成了上下文压缩的三元组移除改造。</summary>\n\
                   <triples>用户 | 完成 | 三元组移除 | 0.9 | Fact</triples>";
        let parsed = parse_compact_output(raw);
        assert!(parsed.summary.contains("三元组移除改造"));
        assert!(
            !parsed.summary.contains('|'),
            "triples must not leak into the summary, got: {}",
            parsed.summary
        );
    }

    #[test]
    fn parse_compact_output_legacy_fallback_when_no_summary_block() {
        // Backwards-compatible: when the output has no <summary> marker, the
        // entire text is treated as the summary (pre-block format). The strict
        // production path (parse_compact_output_strict) rejects this instead,
        // but the permissive parser must keep the legacy contract.
        let raw = "plain natural-language summary without block markers";
        let parsed = parse_compact_output(raw);
        assert_eq!(parsed.summary, raw);
    }

    #[test]
    fn parse_compact_output_accepts_table_and_file_line() {
        // Formatting is never a rejection reason — the Release-session shape.
        let raw = "## 任务背景\n| app | 版本 |\n| deckcraft | 0.20.0 |\nsrc/app.ts:12 修复完成。";
        assert_eq!(parse_compact_output_strict(raw).unwrap().summary, raw);
    }
}

