//! Context building (system prompt + history + memory + identity + skills)
//!
//! Builds the complete context for LLM requests following the priority order
//! defined in docs/03-agent-runtime.md §3.1.

use acowork_core::protocol::ModelCapabilitiesInfo;
use acowork_core::providers::traits::{
    CacheControl, ChatMessage, ChatRequest, ContentPart, MessageRole, ReasoningEffort,
};
use std::sync::OnceLock;

use crate::middleware::domain::agent::history::HistoryManager;
use crate::model::config::DEFAULT_TEMPERATURE;
use crate::middleware::domain::token::counter::TokenCounter;

/// Context builder for LLM requests
pub struct ContextBuilder {
    /// System prompt from package
    system_prompt: String,
    /// Framework-owned `## Self` section — the agent's own name and role,
    /// rendered by [`crate::middleware::domain::agent::self_identity::SelfIdentity::render_section`].
    ///
    /// A rendered `String` rather than the data model, because the builder only
    /// composes text and must not become a second reader of instance config.
    /// Refreshed once per turn from the live core in
    /// [`crate::middleware::domain::agent::loop_context`]'s `build_chat_request`, so a rename
    /// (`self_evolve` or the avatar panel) reaches the next turn instead of the
    /// next restart. Prepended in [`Self::build`] so the model reads who it is
    /// before the role prose that assumes it.
    self_identity: Option<String>,
    /// Identity context (from Gateway injection)
    identity_context: Option<String>,
    /// Workspace context (self-formatted from agent_workspaces.json)
    workspace_context: Option<String>,
    /// Workspace prompt file content (CLAUDE.md / AGENTS.md) for injection
    workspace_prompt_file: Option<String>,
    /// Environment info override (for debug patching).
    /// When set, takes precedence over auto-detected platform info.
    /// Stored as the full formatted string (e.g. "## Environment\n- OS: ...\n- Shell: ...")
    environment_override: Option<String>,
    /// Tool definitions as JSON
    tool_definitions: Option<Vec<serde_json::Value>>,
    /// Model override (set by `model_switch` or session initialization;
    /// takes precedence over session default).
    override_model: Option<String>,
    /// Retrieved memory text shown in the `retrieved_memory` debug section.
    /// ADR-101 moved memory retrieval into the memory service (the Agent reads
    /// memory through the MCP `recall` tool, whose output is a tool result, not
    /// a context section), so nothing fills this slot any more — it only ever
    /// becomes non-empty through a DevMode patch.
    retrieved_memory: Option<String>,
    /// P3-4: Ambiguous conflict confirmation hint — when ≥ 3 pending
    /// ambiguous conflicts exist, this hint guides the Agent to naturally
    /// ask the user for disambiguation. Injected after retrieved memory.
    ambiguous_confirmation_hint: Option<String>,
    /// G9: Abstention guidance prompt — when retrieval returns nothing and
    /// abstention is enabled, this prompt tells the Agent to say "I'm not
    /// sure" rather than fabricate an answer. Injected after retrieved
    /// memory (same slot as `ambiguous_confirmation_hint`).
    abstention_prompt: Option<String>,
    /// A PM `task` dispatch's wake-up playbook (claim → work → submit).
    /// Session-lifetime like `skill_summary`: set once when the task's
    /// Intent arrives, constant thereafter, so Block A stays byte-stable
    /// (ADR-060 §5.2). Ephemeral by contract — never written to history
    /// or a Chat surface; after a restart the contract is recoverable
    /// from the session's own tool-call history. Injected into Block A
    /// under a `## Task Assignment` heading.
    task_brief: Option<String>,
    /// Plan D3/D6 — "a human operator may speak here", for a session whose
    /// transcript is shared with a human who can append turns.
    ///
    /// Session-lifetime and constant (the intervention roster is write-once at
    /// creation), so Block A stays byte-stable. It lives in Block A rather than
    /// in the turn because it is true of the *session*, not of one message: the
    /// operator's first appearance must not be the moment the model learns it
    /// can happen, or the turn before it reads every instruction as the agent's.
    ///
    /// Injected under `## Operator Presence` by [`Self::set_operator_presence`].
    operator_presence: Option<String>,
    /// ADR-094: agent-level Progressive-mode skills summary (compact
    /// name + description list). Session-lifetime: seeded when the session
    /// is created and replaced by `UpdateSkillInstructions` broadcasts.
    /// Only [`Self::set_skill_summary`] / [`Self::clear_skill_summary`]
    /// touch this — the per-turn skill-command path writes
    /// [`Self::active_skill`] instead.
    skill_summary: Option<String>,
    /// Per-turn skill instructions selected explicitly by the user (chat
    /// `command` resolved against the agent's `SkillRegistry`). Turn-scoped:
    /// cleared on any message without a command so it cannot leak into the
    /// next turn. Never touches [`Self::skill_summary`] — the two have
    /// different lifecycles and are therefore different fields.
    active_skill: Option<String>,
    /// Reasoning effort level for the LLM request.
    /// Resolved from ModelCapabilitiesInfo.default_reasoning_effort in
    /// `build_chat_request()` each iteration (supports mid-session model switch).
    /// Can also be overridden per-session via `set_reasoning_effort()`.
    reasoning_effort: Option<ReasoningEffort>,
    /// Anthropic thinking mode: "extended" or "adaptive".
    /// Resolved from ModelCapabilitiesInfo.thinking_mode in `build_chat_request()`.
    thinking_mode: Option<String>,
    /// LLM temperature override. `None` means fall through the per-agent chain:
    /// `agent_config.json.temperature` (Layer 1) → `manifest.llm.temperature` (Layer 2) → `DEFAULT_TEMPERATURE` (Layer 3).
    /// Set per-session via `set_temperature()` from AgentLoop before each build.
    temperature: Option<f32>,
    /// Output-token ceiling for this request (ADR-104).
    ///
    /// Layer 1 of the "how many tokens may this request produce" chain:
    /// `agent_config.json.max_output_tokens` (seeded from the manifest's
    /// `[config].max_output_tokens`) → Gateway per-model capability →
    /// conservative 4096. Set per-iteration by `AgentLoop` from
    /// `AgentCore::max_output_tokens_override`.
    max_output_tokens: Option<u32>,
    /// Reusable token counter for system prompt estimation.
    counter: TokenCounter,
}

impl ContextBuilder {
    /// Create a new context builder
    pub fn new(system_prompt: String) -> Self {
        Self {
            system_prompt,
            self_identity: None,
            identity_context: None,
            workspace_context: None,
            workspace_prompt_file: None,
            environment_override: None,
            tool_definitions: None,
            override_model: None,
            retrieved_memory: None,
            ambiguous_confirmation_hint: None,
            abstention_prompt: None,
            task_brief: None,
            operator_presence: None,
            skill_summary: None,
            active_skill: None,
            reasoning_effort: None,
            thinking_mode: None,
            temperature: None,
            max_output_tokens: None,
            counter: TokenCounter::new(),
        }
    }

    /// Set identity context (from Gateway)
    pub fn with_identity(mut self, identity: Option<String>) -> Self {
        self.identity_context = identity;
        self
    }

    /// Set workspace context (from Runtime self-formatting)
    pub fn with_workspace_context(mut self, workspace: Option<String>) -> Self {
        self.workspace_context = workspace;
        self
    }

    /// Set workspace prompt file content (CLAUDE.md / AGENTS.md)
    pub fn with_workspace_prompt_file(mut self, content: Option<String>) -> Self {
        self.workspace_prompt_file = content;
        self
    }

    /// Set tool definitions
    pub fn with_tools(mut self, tools: Vec<serde_json::Value>) -> Self {
        self.tool_definitions = Some(tools);
        self
    }

    /// Set the reasoning effort level for LLM requests.
    ///
    /// Called by `build_chat_request()` each iteration after resolving
    /// from the current model's capabilities (supports mid-session
    /// model switch). Can also be set directly for per-session overrides.
    pub fn set_reasoning_effort(&mut self, effort: Option<ReasoningEffort>) {
        self.reasoning_effort = effort;
    }

    /// Set the Anthropic thinking mode ("extended" or "adaptive").
    pub fn set_thinking_mode(&mut self, mode: Option<String>) {
        self.thinking_mode = mode;
    }

    /// Set the LLM temperature override for this builder. `None` clears the
    /// override and falls back to [`DEFAULT_TEMPERATURE`] when building the
    /// ChatRequest. Called by AgentLoop each iteration from session/core state.
    /// Set the output-token ceiling for this request. `None` = let the
    /// Gateway's per-model capability decide (see [`Self::max_output_tokens`]).
    pub fn set_max_output_tokens(&mut self, max_output_tokens: Option<u32>) {
        self.max_output_tokens = max_output_tokens;
    }

    pub fn set_temperature(&mut self, temperature: Option<f32>) {
        self.temperature = temperature;
    }

    /// Get the current reasoning effort level, if set.
    pub fn reasoning_effort(&self) -> Option<&ReasoningEffort> {
        self.reasoning_effort.as_ref()
    }

    /// Get the current temperature override, if set.
    ///
    /// `None` means the per-agent fallback chain applies at build time
    /// (`agent_config.temperature` → `manifest.llm.temperature` →
    /// [`DEFAULT_TEMPERATURE`]). ADR-054: exposed so the debug snapshot
    /// can report the request params the LLM actually received.
    pub fn temperature(&self) -> Option<f32> {
        self.temperature
    }

    /// Get the current Anthropic thinking mode ("extended" | "adaptive"), if set.
    ///
    /// ADR-054: exposed so the debug snapshot can report the request
    /// params the LLM actually received.
    pub fn thinking_mode(&self) -> Option<&str> {
        self.thinking_mode.as_deref()
    }

    /// Set model override (from `model_switch` or session initialization)
    pub fn with_override_model(mut self, model: String) -> Self {
        self.override_model = Some(model);
        self
    }

    /// Get the override model name, if set
    pub fn override_model(&self) -> Option<&str> {
        self.override_model.as_deref()
    }

    /// Update model override in-place (from model_switch message at runtime)
    pub fn set_override_model(&mut self, model: String) {
        let old = self.override_model.clone();
        tracing::info!(
            old_model = ?old,
            new_model = %model,
            "ContextBuilder model override updated via model_switch"
        );
        self.override_model = Some(model);
    }

    /// Update workspace context in-place (from WorkspaceConfigUpdate push or self-formatting)
    pub fn set_workspace_context(&mut self, context_text: String) {
        tracing::info!(
            context_len = context_text.len(),
            "ContextBuilder workspace context updated"
        );
        self.workspace_context = Some(context_text);
    }

    /// Update workspace prompt file content in-place (from workspace selection)
    pub fn set_workspace_prompt_file(&mut self, content: Option<String>) {
        if let Some(ref text) = content {
            tracing::info!(
                content_len = text.len(),
                "ContextBuilder workspace prompt file updated"
            );
        } else {
            tracing::info!("ContextBuilder workspace prompt file cleared");
        }
        self.workspace_prompt_file = content;
    }

    /// Set environment override (for debug patching).
    /// Takes precedence over auto-detected platform info in build().
    pub fn set_environment_override(&mut self, env_text: String) {
        tracing::info!(
            len = env_text.len(),
            "ContextBuilder environment override set via debug patch"
        );
        if env_text.is_empty() {
            self.environment_override = None;
        } else {
            self.environment_override = Some(env_text);
        }
    }

    /// Clear the environment override, reverting to auto-detection.
    pub fn clear_environment_override(&mut self) {
        self.environment_override = None;
    }

    /// Set the base system prompt (for debug patching).
    pub fn set_system_prompt(&mut self, prompt: String) {
        tracing::info!(
            old_len = self.system_prompt.len(),
            new_len = prompt.len(),
            "ContextBuilder system prompt updated via debug patch"
        );
        self.system_prompt = prompt;
    }

    /// Set the framework-owned `## Self` section (see [`Self::self_identity`]).
    ///
    /// Identity-preserving: a write whose content equals what the builder
    /// already holds is a no-op, so the per-turn refresh cannot churn the
    /// cached prefix (project convention: equal content must not produce a new
    /// object identity). Returns whether anything changed.
    pub fn set_self_identity(&mut self, section: String) -> bool {
        if self.self_identity.as_deref() == Some(section.as_str()) {
            return false;
        }
        tracing::info!(
            old_len = self.self_identity.as_ref().map(|s| s.len()).unwrap_or(0),
            new_len = section.len(),
            "ContextBuilder self identity section updated"
        );
        self.self_identity = Some(section);
        true
    }

    /// The rendered `## Self` section, if one has been set.
    pub fn self_identity(&self) -> Option<&str> {
        self.self_identity.as_deref()
    }

    /// Set tool definitions (for debug patching).
    pub fn set_tool_definitions(&mut self, tools: Vec<serde_json::Value>) {
        tracing::info!(
            tool_count = tools.len(),
            "ContextBuilder tool definitions updated via debug patch"
        );
        self.tool_definitions = Some(tools);
    }

    /// Set identity context in-place (for debug patching).
    pub fn set_identity_context(&mut self, identity: String) {
        if identity.is_empty() {
            tracing::info!(
                old_len = self.identity_context.as_ref().map(|s| s.len()).unwrap_or(0),
                "ContextBuilder identity context cleared"
            );
            self.identity_context = None;
        } else {
            tracing::info!(
                old_len = self.identity_context.as_ref().map(|s| s.len()).unwrap_or(0),
                new_len = identity.len(),
                "ContextBuilder identity context updated via debug patch"
            );
            self.identity_context = Some(identity);
        }
    }

    /// Set the agent-level Progressive-mode skills summary (ADR-094).
    ///
    /// Session-lifetime state: seeded at session creation, replaced by
    /// `UpdateSkillInstructions` broadcasts, overwritten by a debug patch.
    /// Empty string is treated as a clear signal, consistent with
    /// `set_environment_override()`.
    ///
    /// This does NOT touch [`Self::active_skill`] — a per-turn skill
    /// selection survives a summary reload, and clearing the summary
    /// (Manual-mode hot-toggle) does not silently drop a skill the user
    /// explicitly picked for the current turn.
    pub fn set_skill_summary(&mut self, summary: String) {
        if summary.is_empty() {
            self.clear_skill_summary();
        } else {
            tracing::info!(
                len = summary.len(),
                "ContextBuilder skill summary updated"
            );
            self.skill_summary = Some(summary);
        }
    }

    /// Clear the agent-level skills summary (Manual mode). Leaves any
    /// per-turn [`Self::active_skill`] alone.
    pub fn clear_skill_summary(&mut self) {
        if self.skill_summary.is_some() {
            tracing::debug!("ContextBuilder skill summary cleared");
            self.skill_summary = None;
        }
    }

    /// Set or clear the skill instructions explicitly selected for THIS
    /// turn via a chat `command`.
    ///
    /// `None` clears only the turn-scoped slot. The agent-level
    /// [`Self::skill_summary`] is deliberately untouched here: the two
    /// used to share one field, which meant the "don't leak a skill
    /// across turns" clear also destroyed the Progressive-mode summary
    /// seeded at session creation (a turn without a command is the normal
    /// case, so the summary vanished on the first message).
    pub fn set_active_skill(&mut self, instructions: Option<String>) {
        match instructions {
            Some(instructions) if !instructions.is_empty() => {
                tracing::info!(
                    len = instructions.len(),
                    "ContextBuilder active skill set (per-turn)"
                );
                self.active_skill = Some(instructions);
            }
            Some(_) | None => {
                if self.active_skill.is_some() {
                    tracing::debug!("ContextBuilder active skill cleared (per-turn)");
                }
                self.active_skill = None;
            }
        }
    }

    /// The composed text rendered into the `## Skill Instructions` section:
    /// the agent-level summary first, then any skill the user explicitly
    /// selected for this turn. `None` when neither is set.
    fn skill_section(&self) -> Option<String> {
        match (self.skill_summary.as_ref(), self.active_skill.as_ref()) {
            (Some(summary), Some(active)) => {
                Some(format!("{}\n\n### Selected skill\n\n{}", summary, active))
            }
            (Some(summary), None) => Some(summary.clone()),
            (None, Some(active)) => Some(active.clone()),
            (None, None) => None,
        }
    }

    /// Set retrieved memory text in-place (for debug patching).
    /// An empty string clears the section.
    pub fn set_retrieved_memory_patch(&mut self, memory_text: String) {
        if memory_text.is_empty() {
            tracing::debug!("ContextBuilder retrieved memory cleared via debug patch");
            self.retrieved_memory = None;
        } else {
            tracing::debug!(
                len = memory_text.len(),
                "ContextBuilder retrieved memory updated via debug patch"
            );
            self.retrieved_memory = Some(memory_text);
        }
    }

    /// Apply a debug PatchSet to the context builder.
    ///
    /// Only sections present in the patch are applied; sections that are
    /// not patched remain unchanged. Unknown section keys are rejected
    /// (ADR-054 §6 typo safety) and a `TypeMismatch` error is returned if
    /// a patch value's variant doesn't match the section's expected type.
    ///
    /// Per-section patch semantics (type validation, empty-string clearing,
    /// tool_definitions array check) live in [`resolve_patch`] — the SAME
    /// resolution path used by `handle_patch_context` for snapshot preview,
    /// so preview and apply-time behavior can never drift.
    pub fn apply_patches(
        &mut self,
        patches: &crate::middleware::domain::debug::protocol::PatchSet,
    ) -> Result<(), crate::middleware::domain::debug::protocol::PatchError> {
        for (key, value) in &patches.patches {
            match resolve_patch(key, value)? {
                ResolvedPatch::Text(content) => match key.as_str() {
                    "system_prompt" => self.set_system_prompt(content),
                    "workspace_context" => self.set_workspace_context(content),
                    "environment" => self.set_environment_override(content),
                    // Debug patches override the persistent (agent-level)
                    // slot; the turn-scoped active skill is runtime state
                    // the debugger does not address by section key.
                    "skill_instructions" => self.set_skill_summary(content),
                    "workspace_prompt_file" => self.set_workspace_prompt_file(Some(content)),
                    "ambiguous_confirmation_hint" => {
                        self.set_ambiguous_confirmation_hint(content);
                    }
                    _ => unreachable!("resolve_patch only yields Text for text sections"),
                },
                ResolvedPatch::Json(value) => match key.as_str() {
                    "retrieved_memory" => self.set_retrieved_memory_patch(value.to_string()),
                    "identity_context" => self.set_identity_context(value.to_string()),
                    _ => unreachable!("resolve_patch only yields Json for json sections"),
                },
                ResolvedPatch::ToolDefinitions(defs) => {
                    debug_assert_eq!(key, "tool_definitions");
                    self.set_tool_definitions(defs);
                }
                // Empty string clears the section — build() falls back:
                // environment → auto-detect; the three ADR-054 sections → omitted.
                ResolvedPatch::Clear => match key.as_str() {
                    "environment" => self.set_environment_override(String::new()),
                    "workspace_prompt_file" => self.set_workspace_prompt_file(None),
                    "ambiguous_confirmation_hint" => self.clear_ambiguous_confirmation_hint(),
                    _ => unreachable!("resolve_patch only yields Clear for clearable sections"),
                },
            }
        }
        Ok(())
    }

    /// P3-4: Set ambiguous conflict confirmation hint for injection into
    /// the system prompt. When ≥ 3 pending ambiguous conflicts exist,
    /// this hint guides the Agent to naturally ask the user about them.
    pub fn set_ambiguous_confirmation_hint(&mut self, hint: String) {
        self.ambiguous_confirmation_hint = Some(hint);
    }

    /// G9: Set the abstention guidance prompt for injection into the
    /// system prompt. When retrieval returns nothing and abstention is
    /// enabled, this prompt steers the Agent to abstain rather than guess.
    pub fn set_abstention_prompt(&mut self, prompt: String) {
        self.abstention_prompt = Some(prompt);
    }

    /// G9: Clear the abstention guidance prompt.
    pub fn clear_abstention_prompt(&mut self) {
        self.abstention_prompt = None;
    }

    /// G9: Get the abstention guidance prompt text, if set.
    pub fn abstention_prompt(&self) -> Option<&str> {
        self.abstention_prompt.as_deref()
    }

    /// Set the PM task assignment brief (a `task` Intent's wake-up
    /// playbook). Session-lifetime, set once; see the field doc on
    /// [`Self::task_brief`].
    pub fn set_task_brief(&mut self, brief: String) {
        self.task_brief = Some(brief);
    }

    /// Get the task assignment brief, if set.
    pub fn task_brief(&self) -> Option<&str> {
        self.task_brief.as_deref()
    }

    /// Tell the model that a human may be speaking through this session.
    ///
    /// Set once, by the party that knows the fact (the intervention roster is
    /// stamped on the session row at creation). The wording is produced by
    /// [`crate::middleware::domain::agent::session::session_task::operator_presence_note`]; this
    /// method only owns the slot, so the text has one home.
    pub fn set_operator_presence(&mut self, note: String) {
        self.operator_presence = Some(note);
    }

    /// Get the operator-presence note, if set.
    pub fn operator_presence(&self) -> Option<&str> {
        self.operator_presence.as_deref()
    }

    /// Clear the ambiguous-confirmation hint.
    ///
    /// ADR-054: debug patch empty-string clearing semantics — an empty
    /// string patch removes the section so `build()` omits it entirely
    /// (consistent with `workspace_prompt_file`).
    pub fn clear_ambiguous_confirmation_hint(&mut self) {
        self.ambiguous_confirmation_hint = None;
    }

    /// Get the ambiguous-confirmation hint text, if set.
    ///
    /// ADR-054: exposed so the debug snapshot can surface this section
    /// (previously invisible — a common "why is the agent asking
    /// disambiguation questions" blind spot).
    pub fn ambiguous_confirmation_hint(&self) -> Option<&str> {
        self.ambiguous_confirmation_hint.as_deref()
    }

    // ── Section accessors for debug ContextSnapshot ──

    /// Get the base system prompt (before identity/memory/workspace injection).
    pub fn system_prompt(&self) -> &str {
        &self.system_prompt
    }

    /// Get the identity context text, if set.
    pub fn identity_context(&self) -> Option<&str> {
        self.identity_context.as_deref()
    }

    /// Get the tool definitions as JSON values, if set.
    pub fn tool_definitions(&self) -> Option<&[serde_json::Value]> {
        self.tool_definitions.as_deref()
    }

    /// Get the retrieved memory text, if set.
    pub fn retrieved_memory(&self) -> Option<&str> {
        self.retrieved_memory.as_deref()
    }

    /// Get the workspace context text, if set.
    pub fn workspace_context(&self) -> Option<&str> {
        self.workspace_context.as_deref()
    }

    /// Get the workspace prompt file content (e.g. CLAUDE.md / AGENTS.md), if set.
    pub fn workspace_prompt_file(&self) -> Option<&str> {
        self.workspace_prompt_file.as_deref()
    }

    /// Get the environment override text, if set.
    pub fn environment_override(&self) -> Option<&str> {
        self.environment_override.as_deref()
    }

    /// The composed skills text injected under the
    /// "## Skill Instructions" section: agent-level Progressive summary
    /// plus this turn's explicitly selected skill, whichever are set.
    /// Owned because it may concatenate the two lifecycle slots.
    pub fn skill_instructions(&self) -> Option<String> {
        self.skill_section()
    }

    /// Build the complete ChatRequest for the LLM.
    ///
    /// ADR-060 v2 (with §5.5 erratum): output is reorganized into two
    /// cache-friendly blocks:
    /// - Block A: static system kernel (single SystemMessage + ephemeral breakpoint)
    /// - Block B: append-only conversation history — carries real
    ///   `todo_write` tool results, which are the canonical todo state
    ///   source (a full todo list embedded as a Block C tail snapshot
    ///   would shift every turn and never hit the cache).
    ///
    /// The current user message is carried by Block B's tail — `run_inner`
    /// appends it to history before calling `build`. There is NO separate
    /// "Block D" duplicate: a message already in Block B has already been
    /// sent to the LLM, so re-pushing it at the tail is a pure duplicate
    /// (extra tokens + makes the model see the same user turn twice). The
    /// only legitimate "copy from history to tail" case is compaction's
    /// `inject_round_after_marker`, which restores a round the
    /// summary replaced — that is a recovery, not a duplicate, and lives
    /// in `loop_context.rs::compact_history_if_needed`, independent of
    /// `build`.
    pub fn build(
        &self,
        history: &HistoryManager,
        gateway_capabilities: Option<&ModelCapabilitiesInfo>,
        max_output_tokens_limit: u64,
    ) -> ChatRequest {
        let mut messages = Vec::new();

        // ── Block A: static kernel (ADR-060 §5.2) ──
        // Byte-stable across iterations: no dynamic block (retrieved_memory,
        // abstention_prompt) is embedded here. Todo state lives in Block B's
        // history (real `todo_write` tool results); ambiguous_confirmation_hint
        // is intentionally not injected this round.
        // 1. `## Self` — who the agent is (name + role), from
        // `SelfIdentity::render_section`. First, because it is the anchor the
        // package prose below speaks in second person to, and because it is the
        // most byte-stable part of the prompt (it changes on a rename and never
        // otherwise). Framework data: a package may add to it, never delete it.
        //
        // Without this section the model's only self-information is its own
        // model card — measured: an agent that had a name answered "I have no
        // display nickname", and the chat surface answered with its vendor's
        // model name.
        let mut system_content = String::with_capacity(
            self.system_prompt.len()
                + self.self_identity.as_ref().map(String::len).unwrap_or(0)
                + 2,
        );
        if let Some(ref identity) = self.self_identity {
            system_content.push_str(identity);
            system_content.push_str("\n\n");
        }
        system_content.push_str(&self.system_prompt);

        // 2. Identity context (if available)
        if let Some(ref identity) = self.identity_context {
            system_content.push_str(&format!(
                "\n\n## User Identity\n{identity}\n\n\
                 Reply in the language specified by the Language field above."
            ));
        }

        // 2.2 Workspace context (if available, from Gateway push)
        if let Some(ref workspace) = self.workspace_context {
            system_content.push_str(&format!("\n\n{workspace}"));
        }

        // 2.5 Retrieved memory context from Grafeo (long-term memory)
        if let Some(ref memory) = self.retrieved_memory {
            system_content.push_str(&format!("\n\n## Relevant Memories\n{memory}"));
        }

        // 2.5.1 Abstention guidance (G9): injected only when retrieval
        // returned nothing and abstention was enabled. In the abstention
        // case `retrieved_memory` is empty, so this slot is otherwise
        // unused — Block A stays byte-stable on the normal path. Position
        // matches the historical `ambiguous_confirmation_hint` slot.
        if let Some(ref prompt) = self.abstention_prompt {
            system_content.push_str(&format!("\n\n## Memory Abstention Guidance\n{prompt}"));
        }

        // 2.5.2 PM task assignment brief: the claim → work → submit
        // playbook of the `task` that owns this session. Session-lifetime
        // and constant (set once when the task Intent arrives, like
        // `skill_summary`), so Block A stays byte-stable across the task's
        // turns. Never part of the user message, never persisted.
        if let Some(ref brief) = self.task_brief {
            system_content.push_str(&format!("\n\n## Task Assignment\n{brief}"));
        }

        // 2.5.3 Operator presence (plan D3/D6): this session is shared with a
        // human who can append turns. Without this note the model has no way to
        // know that a message voiced as the requester may have been typed by
        // that person — it would read the same words as the requester's own
        // confirmation.
        if let Some(ref note) = self.operator_presence {
            system_content.push_str(&format!("\n\n## Operator Presence\n{note}"));
        }

        // 2.6 Skill instructions: agent-level Progressive summary + this
        // turn's explicitly selected skill (whichever are set). Composed by
        // `skill_section` so the two lifecycle slots render as one section.
        if let Some(skills) = self.skill_section() {
            system_content.push_str(&format!("\n\n## Skill Instructions\n{skills}"));
        }

        // 3. Environment platform info
        // Debug override takes precedence over auto-detected platform info,
        // allowing the debugger to modify environment context without changing
        // the actual runtime environment.
        if let Some(ref env_override) = self.environment_override {
            system_content.push_str(&format!("\n\n{env_override}"));
        } else {
            system_content.push_str(&format!("\n\n{}", detect_environment_text()));
        }

        // 3.2 Workspace prompt file content (CLAUDE.md / AGENTS.md)
        // Injected at the end for maximum visibility.
        if let Some(ref prompt_file) = self.workspace_prompt_file {
            system_content.push_str(&format!("\n\n## Workspace Prompt File\n{prompt_file}"));
        }

        // ADR-060 v2: `todo_context` removed entirely (todos live in Block B
        // history via real `todo_write` tool results); ambiguous_confirmation_hint
        // is not injected this round (ADR-060 §5.2).

        // 3.5 Tool definitions are passed separately in ChatRequest

        // Block A carries the ephemeral cache breakpoint (ADR-060 §5.1/§5.6).
        let mut system_msg = ChatMessage::system(system_content);
        system_msg.cache_control = Some(CacheControl::Ephemeral);
        messages.push(system_msg);

        // Estimate system prompt tokens for observability
        let system_msg = messages.last().unwrap();
        let system_tokens = self.counter.count_message(system_msg, None);
        tracing::debug!(system_tokens, "System prompt token estimation");

        // 7. Conversation history — Block B (ADR-060 §5.3)
        // Filter out System messages from history — only the first system message
        // (created above) should exist. Some LLM providers (e.g. MiniMax) reject
        // system messages at non-first positions.
        messages.extend(
            history
                .messages()
                .iter()
                .filter(|m| !matches!(m.role, MessageRole::System))
                .cloned(),
        );

        // ADR-060 v2: Block C (dynamic todo snapshot at tail) was removed. The
        // full todo list (~hundreds of tokens) embedded as a tail snapshot
        // would shift position every turn as Block B grows, never hitting
        // the prompt cache. Todos now live in Block B (real `todo_write`
        // tool results in history) and survive compaction via the
        // `inject_round_after_marker` post-step.

        // ADR-060 §5.5 erratum: the former "Block D" (a caller-passed
        // duplicate of the current user message pushed at the tail) is
        // removed. The current user message is already at Block B's tail
        // (run_inner appends it to history before build), so the duplicate
        // added no cache value (the stable prefix is A+B, unaffected) and
        // cost tokens + made the model see the same turn twice.

        // 7.5–7.7: the wire preparation, shared with the compaction replay
        // (ADR-131 §3.3) so the two cannot drift.
        prepare_messages_for_wire(&mut messages, gateway_capabilities);

        // Determine the model to use.
        // Model comes from override_model (set by model_switch or session init).
        // When absent, model is empty — the LLM call will fail with a clear error.
        let model = self.override_model.clone().unwrap_or_default();

        // Auto-set max_tokens with the following priority (ADR-104):
        // 1. agent_config.json.max_output_tokens (user- or manifest-seeded
        //    ceiling, injected via `set_max_output_tokens`)
        // 2. Gateway model_capabilities.max_output_tokens
        // 3. Warn + conservative default 4096
        let max_tokens = if let Some(explicit) = self.max_output_tokens {
            tracing::info!(
                max_tokens = explicit,
                source = "agent_config",
                "Using the agent-level max_output_tokens ceiling"
            );
            Some(explicit)
        } else if let Some(caps) = gateway_capabilities {
            let raw = caps.max_output_tokens;

            if raw == 0 {
                // If max_output_tokens is 0, it means the value was not provided
                // (e.g. locally-discovered models without capability info).
                // Don't guess — omit max_tokens entirely and let the model
                // use its own default (typically the full context window).
                tracing::info!(
                    model = %model,
                    "max_output_tokens not configured, omitting max_tokens from request"
                );
                None
            } else {
                // Cap max_output_tokens: it should never exceed context_window.
                // models.dev data or user input may provide inflated values that
                // the actual API rejects (e.g. alibaba-cn proxy limits kimi-k2.6
                // max_tokens to 98304, but models.dev reports 384000).
                let context_window = caps.context_window;
                let recommended = if raw > context_window {
                    tracing::warn!(
                        model = %model,
                        raw_max_output_tokens = raw,
                        context_window = context_window,
                        "max_output_tokens exceeds context_window, capping"
                    );
                    context_window
                } else {
                    raw
                };
                // Hard cap: many provider APIs reject max_tokens above a certain limit.
                // This follows opencode's approach: Math.min(limit.output, 32000).
                // models.dev's limit.output can be inflated (e.g. 384000) but
                // actual API max_tokens parameter is usually capped much lower.
                // The limit is now configurable via Gateway config (max_output_tokens_limit).
                // Set to 0 to disable the limit.
                let hard_cap = if max_output_tokens_limit == 0 {
                    u64::MAX // No limit
                } else {
                    max_output_tokens_limit
                };
                let recommended = if recommended > hard_cap {
                    tracing::warn!(
                        model = %model,
                        requested = recommended,
                        cap = hard_cap,
                        "max_output_tokens exceeds hard cap, capping"
                    );
                    hard_cap
                } else {
                    recommended
                };
                let recommended = recommended.min(u32::MAX as u64) as u32;
                tracing::info!(
                    model = %model,
                    recommended_max_tokens = recommended,
                    source = "gateway",
                    "Auto-setting max_tokens from Gateway model capabilities"
                );
                Some(recommended)
            }
        } else {
            tracing::warn!(
                model = %model,
                "No model capabilities received from Gateway, using conservative default max_tokens=4096. Configure model capabilities in Desktop App settings."
            );
            Some(4096)
        };

        // Safety check: ensure max_tokens does not exceed context window capacity
        let max_tokens = max_tokens.map(|mt| {
            if let Some(caps) = gateway_capabilities {
                let context_window = caps.context_window;
                // Build a combined text from message content + tool_call arguments
                // for model-aware token counting via the unified API.
                let combined: String = messages.iter().fold(String::new(), |mut acc, m| {
                    acc.push_str(&m.content);
                    if let Some(ref tcs) = m.tool_calls {
                        for tc in tcs {
                            acc.push_str(&tc.function.name);
                            acc.push_str(&tc.function.arguments);
                        }
                    }
                    acc
                });
                // Safety margin: +10% overhead for role labels, formatting, and special tokens.
                let approx_msg_tokens =
                    (crate::middleware::domain::token::count_text(&combined) as f64 * 1.1).ceil() as u64;
                if (approx_msg_tokens + mt as u64) > context_window {
                    let safe_max =
                        (context_window.saturating_sub(approx_msg_tokens)).max(256) as u32;
                    tracing::warn!(
                        model = %model,
                        requested_max_tokens = mt,
                        safe_max_tokens = safe_max,
                        approx_msg_tokens = approx_msg_tokens,
                        context_window = context_window,
                        "max_tokens would exceed context window, reducing to safe value"
                    );
                    safe_max
                } else {
                    mt
                }
            } else {
                // No gateway capabilities available — Runtime does not speculate.
                // Trust the max_tokens value already determined above.
                mt
            }
        });

        tracing::info!(
            model = %model,
            max_tokens = ?max_tokens,
            "Final max_tokens for ChatRequest"
        );

        // Block B tail breakpoint (design 29 §6.1) — applied last so it lands
        // on the message that is actually sent, after every sanitize/filter
        // pass above.
        mark_tail_cache_breakpoint(&mut messages);

        ChatRequest {
            model,
            messages,
            temperature: Some(round_temperature(
                self.temperature.unwrap_or(DEFAULT_TEMPERATURE),
            )),
            max_tokens,
            tools: self.tool_definitions.clone(),
            reasoning_effort: self.reasoning_effort,
            thinking_mode: self.thinking_mode.clone(),
        }
    }
}

/// Bring a message list to the exact bytes the provider receives.
///
/// ADR-131 §3.3: a replayed compaction request must stay a byte prefix of the
/// real one, so BOTH paths run this. The sanitize pass, the image strip and the
/// document rule used to live inline in `build`; the replay skipped all three,
/// which is why the compaction call lost the whole prefix cache.
pub(crate) fn prepare_messages_for_wire(
    messages: &mut Vec<ChatMessage>,
    gateway_capabilities: Option<&ModelCapabilitiesInfo>,
) {
    // 7.5 Sanitize messages before sending to LLM
    // This fixes corrupted tool_call data that would cause 400 errors
    HistoryManager::sanitize_messages(messages);

    // 7.6 Filter image content_parts for non-vision models
    // When the model doesn't support image input (modalities known and
    // lacks "image"), strip ImageUrl parts from multimodal content to
    // prevent API 400 errors. This handles the case where a user switches
    // from a vision model to a text-only model mid-session — the session
    // history still contains base64 image data that would otherwise be
    // sent to a model that cannot process it.
    //
    // A deny-list, not a keep-`Text`-only allow-list: a model may declare
    // `pdf` input without `image`, and dropping the document part here
    // would cost the turn its file on a path that has nothing to do with
    // images. Documents are 7.7's business.
    //
    // `model_accepts_image` is the same predicate the *derivation* uses to
    // decide whether to inline at all (`attachment_to_image`), so the
    // delivery verdict the prompt hint states and the filter applied here
    // cannot drift: if this drops the part, the hint already said the
    // pixels never arrived.
    if !crate::middleware::domain::agent::attachment_to_image::model_accepts_image(gateway_capabilities) {
        for msg in messages.iter_mut() {
            if let Some(ref mut parts) = msg.content_parts {
                // Strip ImageUrl parts, leave the rest of the list alone
                parts.retain(|p| !matches!(p, ContentPart::ImageUrl { .. }));
                // If no text parts remain, set content_parts to None
                // to avoid sending an empty array to the API.
                if parts.is_empty() {
                    msg.content_parts = None;
                }
            }
        }
    }

    // 7.7 Filter document content_parts, two ways round from images
    //
    // (a) Capability. A `document` block on an endpoint that does not take
    //     one is a hard 400 that costs the whole turn, so the gate is
    //     `model_accepts_pdf` — the same rule the derivation used to
    //     decide whether to inline, and the one that reads an unknown
    //     capability as "do not send". Images get the opposite treatment
    //     above because a model that cannot see an image still answers.
    // (b) Turn. A document belongs to the turn that attached it and to no
    //     other: `content_parts` live in the session history and are
    //     replayed on every request, so a 30-page PDF would cost ~45k
    //     tokens per call for the rest of the session. Only the current
    //     turn's user message keeps its documents — and the file does not
    //     disappear, because the blob stays on disk and the hint path
    //     names it, so `doc_reader` can still open it on any later round.
    //
    //     "Current turn" is the last `User` message with no `name`, not the
    //     last `User` message. The loop appends several internal
    //     injections with the `User` role (budget warnings, the nudge
    //     after an output-limit cut-off, the compaction marker), all of
    //     which stamp `name`, so keying on the role alone would hand the
    //     slot to an injection and strip the document from the round that
    //     attached it — mid-turn, right after the first tool call. The
    //     role-plus-no-name test is the same discriminator
    //     `loop_session::count_output_budget_nudges` relies on.
    //
    // Stripping is the whole remedy here; the provider layer's own
    // "this format has no document block" warnings would otherwise fire
    // on every replayed round.
    let document_slot =
        if crate::middleware::domain::agent::attachment_to_document::model_accepts_pdf(gateway_capabilities) {
            messages
                .iter()
                .rposition(|m| m.role == MessageRole::User && m.name.is_none())
        } else {
            None
        };
    let has_document = messages.iter().any(|m| {
        m.content_parts.as_deref().is_some_and(|parts| {
            parts
                .iter()
                .any(|p| matches!(p, ContentPart::Document { .. }))
        })
    });
    if has_document {
        for (idx, msg) in messages.iter_mut().enumerate() {
            if Some(idx) == document_slot {
                continue;
            }
            if let Some(ref mut parts) = msg.content_parts {
                parts.retain(|p| !matches!(p, ContentPart::Document { .. }));
                if parts.is_empty() {
                    msg.content_parts = None;
                }
            }
        }
    }
}

/// Place the trailing prompt-cache breakpoint (design 29 §6.1). Block A's
/// system message carries the first one; this puts the second on Block B's
/// last message. Shared by the main execution path and the chat router so the
/// two cannot drift on where the mark lands.
///
/// Walks back to the last message a provider can carry the mark on: Anthropic
/// rejects `cache_control` on a `tool_result`, and the main path's tail is a
/// tool result on every tool round — marking that one would silently drop the
/// breakpoint for exactly the rounds with the longest history.
///
/// Only the mark moves. `messages` is this request's own copy, so the
/// append-only history itself stays byte-identical (ADR-060).
pub(crate) fn mark_tail_cache_breakpoint(messages: &mut [ChatMessage]) {
    if let Some(last) = messages.iter_mut().rev().find(|m| {
        matches!(m.role, MessageRole::User | MessageRole::Assistant) && m.tool_call_id.is_none()
    }) {
        last.cache_control = Some(CacheControl::Ephemeral);
    }
}

/// Widen an `f32` temperature to `f64` for the wire, dropping the binary
/// representation artifacts.
///
/// `ContextBuilder::temperature` is an `f32` (it comes from the `f32`
/// session/agent config), so a plain `as f64` cast exposes the float
/// expansion: `0.1_f32 as f64 == 0.10000000149011612`. Volcengine Ark
/// validates the *decimal places* of `temperature` and rejects anything
/// below 2 — `glm-5.3-flash` returns `400 InvalidParameter` for `0.123`
/// and for the `f32` artifact, while accepting `0.12`. Other models on the
/// very same endpoint (deepseek / doubao) accept the expansion, which is
/// why the bug only showed up on GLM.
///
/// ponytail: 2 decimals is exactly the resolution the Desktop already
/// selects and displays (`toFixed(2)`), so nothing expressible in the UI is
/// lost. If a UI ever offers finer steps, the provider-side limit must be
/// re-probed before widening this.
fn round_temperature(t: f32) -> f64 {
    (f64::from(t) * 100.0).round() / 100.0
}

/// Build a [`PatchError::TypeMismatch`] for a section patch whose value
/// variant doesn't match the section's expected type.
fn patch_type_mismatch(
    key: &str,
    expected: &'static str,
    value: &crate::middleware::domain::debug::protocol::PatchValue,
) -> crate::middleware::domain::debug::protocol::PatchError {
    crate::middleware::domain::debug::protocol::PatchError::TypeMismatch {
        section: key.to_string(),
        expected,
        actual: value.variant_name(),
    }
}

/// Result of resolving a debug patch value against a section key.
///
/// ADR-054: the per-section patch semantics (type validation, empty-string
/// clearing, tool_definitions array check) live in ONE place — [`resolve_patch`]
/// — shared by `ContextBuilder::apply_patches` (actual application at build
/// time) and `handle_patch_context` (snapshot preview at RPC time), so the
/// two can never drift on edge cases (type mismatch, empty string, non-array
/// tool_definitions).
pub enum ResolvedPatch {
    /// String content for text-valued sections.
    Text(String),
    /// JSON value for `retrieved_memory` / `identity_context`.
    Json(serde_json::Value),
    /// Tool definitions — validated as a JSON array.
    ToolDefinitions(Vec<serde_json::Value>),
    /// Section cleared: `build()` falls back (environment → auto-detect;
    /// workspace_prompt_file / ambiguous_confirmation_hint → omitted).
    Clear,
}

/// Resolve a `(section key, patch value)` pair into the final content to
/// apply/store, or [`ResolvedPatch::Clear`] for empty-string clearing.
///
/// Validates the value variant against the section's expected type and
/// rejects mismatches with [`PatchError::TypeMismatch`] (ADR-054 §6 typo
/// safety). Unknown keys are rejected with [`PatchError::UnknownSection`].
pub fn resolve_patch(
    key: &str,
    value: &crate::middleware::domain::debug::protocol::PatchValue,
) -> Result<ResolvedPatch, crate::middleware::domain::debug::protocol::PatchError> {
    use crate::middleware::domain::debug::protocol::{PatchError, PatchValue};

    match key {
        "system_prompt" | "workspace_context" | "skill_instructions" => match value {
            PatchValue::Text { value } => Ok(ResolvedPatch::Text(value.clone())),
            _ => Err(patch_type_mismatch(key, "text", value)),
        },
        // environment: empty string clears the override — build() falls
        // back to auto-detected platform info.
        "environment" => match value {
            PatchValue::Text { value } if value.is_empty() => Ok(ResolvedPatch::Clear),
            PatchValue::Text { value } => Ok(ResolvedPatch::Text(value.clone())),
            _ => Err(patch_type_mismatch(key, "text", value)),
        },
        "tool_definitions" => match value {
            PatchValue::Json { value } => match value.as_array() {
                Some(defs) => Ok(ResolvedPatch::ToolDefinitions(defs.clone())),
                None => Err(PatchError::TypeMismatch {
                    section: key.to_string(),
                    expected: "json array",
                    actual: "json non-array",
                }),
            },
            _ => Err(patch_type_mismatch(key, "json", value)),
        },
        "retrieved_memory" | "identity_context" => match value {
            PatchValue::Json { value } => Ok(ResolvedPatch::Json(value.clone())),
            _ => Err(patch_type_mismatch(key, "json", value)),
        },
        // ADR-054 step 3 sections: empty string clears (consistent clearing
        // semantics across all three — previously ambiguous_confirmation_hint
        // had none).
        "workspace_prompt_file" | "ambiguous_confirmation_hint" => match value {
            PatchValue::Text { value } if value.is_empty() => Ok(ResolvedPatch::Clear),
            PatchValue::Text { value } => Ok(ResolvedPatch::Text(value.clone())),
            _ => Err(patch_type_mismatch(key, "text", value)),
        },
        _ => Err(PatchError::UnknownSection(key.to_string())),
    }
}

/// Cached environment text — computed once per process (ADR-060 §6.4).
///
/// Environment info is static within a process lifetime; caching it makes
/// every `build()` call cheaper and guarantees byte stability across
/// iterations (a cache-friendly Block A requirement).
static CACHED_ENV_TEXT: OnceLock<String> = OnceLock::new();

/// Detect and format the environment info text that gets injected into
/// the system prompt. Used by debug snapshot capture and ContextBuilder::build().
///
/// ADR-060 §6.4: result is memoized in a process-global [`OnceLock`]; the
/// first call formats the text, subsequent calls return the cached `&str`.
pub fn detect_environment_text() -> &'static str {
    CACHED_ENV_TEXT.get_or_init(|| {
        let shell_info = crate::middleware::domain::dispatch::platform::detected_shell();
        let available_shells = crate::middleware::domain::dispatch::platform::detected_shells();
        let shell_tools_desc: Vec<String> = available_shells
            .iter()
            .map(|s| {
                let primary = if s.is_primary {
                    " (primary)"
                } else {
                    " (fallback)"
                };
                format!("{}{}", s.tool_name, primary)
            })
            .collect();
        format!(
            "## Environment\n- Operating System: {}\n- Architecture: {}\n- Shell: {}\n- Available Shell Tools: {}",
            std::env::consts::OS,
            std::env::consts::ARCH,
            shell_info.display_name,
            shell_tools_desc.join(", ")
        )
    })
}

#[allow(clippy::items_after_test_module)]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_context_builder_basic() {
        let mut history = HistoryManager::new(10000);
        history.append(ChatMessage::user("Hello"));

        let builder = ContextBuilder::new("You are a helpful assistant.".to_string())
            .with_override_model("gpt-4".to_string());
        let request = builder.build(&history, None, 32_768);

        assert_eq!(request.model, "gpt-4");
        assert_eq!(request.messages.len(), 2); // system + user
        assert_eq!(request.messages[0].role, MessageRole::System);
        assert_eq!(request.messages[1].role, MessageRole::User);
        // ADR-060: Block A carries the ephemeral cache breakpoint.
        assert_eq!(
            request.messages[0].cache_control,
            Some(acowork_core::providers::traits::CacheControl::Ephemeral)
        );
    }

    /// The agent's own identity is the head of Block A: without it the model's
    /// only self-information is its model card (the measured defect — see
    /// `crate::middleware::domain::agent::self_identity`), and the role prose that follows speaks in
    /// second person to something it was never introduced to.
    ///
    /// A package `system.md` names a role and never a name, so the section
    /// carries the name line here (`include_name = true`); a base that already
    /// names the agent would get the rule only, which is what keeps one prompt
    /// from stating the same identity twice.
    #[test]
    fn self_identity_leads_block_a_and_is_identity_preserving() {
        let mut history = HistoryManager::new(10000);
        history.append(ChatMessage::user("Who are you?"));

        let identity = crate::middleware::domain::agent::self_identity::SelfIdentity::new(
            "FE.Rel",
            Some("Frontend Application Engineer"),
            "Builds UI.",
        );
        let mut builder = ContextBuilder::new("## system\n\nPackage prose.".to_string());
        let include_name = !identity.is_named_in(builder.system_prompt());
        assert!(include_name, "a package base does not name the agent");
        assert!(builder.set_self_identity(identity.render_section(include_name)));

        let request = builder.build(&history, None, 32_768);
        let system = &request.messages[0].content;
        assert!(system.starts_with("## Self\n"), "identity leads: {system}");
        assert!(system.contains("- Your name: FE.Rel\n"));
        // The package prose still follows the identity section, unchanged.
        assert!(system.contains("## system\n\nPackage prose."));
        assert!(
            system.find("## Self").unwrap() < system.find("## system").unwrap(),
            "identity precedes the package prose"
        );

        // A same-content write is a no-op, so the per-turn refresh cannot churn
        // the cached prefix.
        assert!(!builder.set_self_identity(identity.render_section(include_name)));

        // A rename is the one write that changes it.
        let renamed = crate::middleware::domain::agent::self_identity::SelfIdentity::new(
            "FE.Next",
            Some("Frontend Application Engineer"),
            "Builds UI.",
        );
        assert!(builder.set_self_identity(renamed.render_section(true)));
        let request = builder.build(&history, None, 32_768);
        assert!(request.messages[0]
            .content
            .contains("- Your name: FE.Next\n"));
        assert!(!request.messages[0].content.contains("FE.Rel"));
    }

    /// A base that already names the agent gets the rule without a second name.
    #[test]
    fn self_identity_does_not_restate_a_name_the_base_already_has() {
        let identity = crate::middleware::domain::agent::self_identity::SelfIdentity::new(
            "FE.Rel",
            Some("Frontend Application Engineer"),
            "Builds UI.",
        );
        let base = "## system\n\nYou are FE.Rel, a frontend engineer.";
        let include_name = !identity.is_named_in(base);
        assert!(!include_name);

        let mut builder = ContextBuilder::new(base.to_string());
        builder.set_self_identity(identity.render_section(include_name));
        let mut history = HistoryManager::new(10000);
        history.append(ChatMessage::user("Hi"));
        let system = builder.build(&history, None, 32_768).messages[0]
            .content
            .clone();
        assert_eq!(
            system.matches("FE.Rel").count(),
            1,
            "the name appears exactly once: {system}"
        );
        assert!(system.contains("not the model behind it"));
    }

    /// Plan D3/D6: the operator-presence note is a Block A section — set once
    /// for the session, present on every turn, absent when no human can speak.
    ///
    /// The ordering half of this test matters as much as the presence half: the
    /// note must not land in the user turn, because a session whose *first*
    /// message carries "a human may be typing" would make every later turn look
    /// like an operator's too.
    #[test]
    fn operator_presence_is_a_session_section_not_a_turn() {
        let mut history = HistoryManager::new(10000);
        history.append(ChatMessage::user("hello"));

        let mut builder = ContextBuilder::new("kernel".to_string())
            .with_override_model("gpt-4".to_string());
        builder.set_operator_presence("voice follows presence".to_string());
        let request = builder.build(&history, None, 32_768);

        let system = request.messages[0].content.clone();
        assert!(system.contains("## Operator Presence"), "{system}");
        assert!(system.contains("voice follows presence"), "{system}");
        assert_eq!(request.messages[1].content, "hello");

        // Unset ⇒ no trace of the section, byte-identical to the pre-existing
        // shape (a session nobody can intervene in).
        let plain = ContextBuilder::new("kernel".to_string())
            .with_override_model("gpt-4".to_string())
            .build(&history, None, 32_768);
        assert!(!plain.messages[0].content.contains("Operator Presence"));
    }

    /// Regression test: the built request's temperature must not carry the
    /// `f32`→`f64` expansion artifacts, and must stay within the 2 decimal
    /// places Volcengine Ark's `glm-5.3-flash` accepts (`0.123` → 400,
    /// `0.12` → 200).
    #[test]
    fn test_build_chat_request_rounds_temperature_for_wire() {
        let history = HistoryManager::new(10000);

        for (input, expected) in [
            (0.1_f32, "0.1"),
            (0.3, "0.3"),
            (0.7, "0.7"),
            (0.15, "0.15"),
            // Would be rejected verbatim; must go out as 0.12.
            (0.123, "0.12"),
        ] {
            let mut builder = ContextBuilder::new("You are a helper.".to_string());
            builder.set_temperature(Some(input));
            let request = builder.build(&history, None, 32_768);
            let wire = serde_json::json!(request.temperature);
            assert_eq!(wire.to_string(), expected, "input {input}");
        }
    }

    #[test]
    fn test_context_builder_with_identity() {
        let history = HistoryManager::new(10000);

        let builder = ContextBuilder::new("You are a helper.".to_string())
            .with_identity(Some("Name: Alice, City: Shanghai".to_string()));

        let request = builder.build(&history, None, 32_768);
        assert!(request.messages[0].content.contains("Alice"));
    }

    /// Sentinel test: when identity context contains a Language field, the
    /// built system prompt must include the language directive so the LLM
    /// replies in the user's preferred language. Guards against accidental
    /// removal during future refactors of `ContextBuilder::build()`.
    #[test]
    fn test_context_builder_injects_language_directive_when_identity_has_language() {
        let history = HistoryManager::new(10000);

        let identity =
            "- Display Name: Alice\n- Language: zh-CN\n- Timezone: Asia/Shanghai".to_string();
        let builder =
            ContextBuilder::new("You are a helper.".to_string()).with_identity(Some(identity));

        let request = builder.build(&history, None, 32_768);
        let system = &request.messages[0].content;
        assert!(
            system.contains("Language field above"),
            "system prompt must instruct the LLM to follow the Language field; got:\n{system}"
        );
        assert!(
            system.contains("zh-CN"),
            "system prompt must contain the raw Language value so the directive is resolvable; got:\n{system}"
        );
    }

    // ── apply_patches / resolve_patch (ADR-054 single-source semantics) ──

    #[test]
    fn apply_patches_empty_string_clears_adr054_sections() {
        use crate::middleware::domain::debug::protocol::{PatchSet, PatchValue};
        use std::collections::HashMap;

        let mut builder =
            ContextBuilder::new("base".to_string()).with_override_model("gpt-4".to_string());
        builder.set_ambiguous_confirmation_hint("hint".to_string());
        builder.set_workspace_prompt_file(Some("CLAUDE.md content".to_string()));

        // Empty string clears the ADR-054 step-3 sections consistently.
        // ADR-060 v2: `todo_context` removed — Block C is gone.
        let patches = PatchSet {
            patches: HashMap::from([
                (
                    "ambiguous_confirmation_hint".to_string(),
                    PatchValue::Text {
                        value: String::new(),
                    },
                ),
                (
                    "workspace_prompt_file".to_string(),
                    PatchValue::Text {
                        value: String::new(),
                    },
                ),
            ]),
        };
        builder.apply_patches(&patches).expect("clear must succeed");

        assert!(
            builder.ambiguous_confirmation_hint().is_none(),
            "ambiguous_confirmation_hint cleared"
        );
        assert!(
            builder.workspace_prompt_file().is_none(),
            "workspace_prompt_file cleared"
        );

        // build() must omit the cleared sections entirely.
        let history = HistoryManager::new(10000);
        let request = builder.build(&history, None, 32_768);
        let system = &request.messages[0].content;
        assert!(
            !system.contains("Memory Conflicts Needing Confirmation"),
            "ambiguous hint omitted"
        );
        assert!(
            !system.contains("Workspace Prompt File"),
            "prompt file omitted"
        );
    }

    // ── ADR-060: Block A/B/C/D layout ──

    #[test]
    fn test_build_block_layout_a_b_current_in_b_tail() {
        // ADR-060 v2 + §5.5 erratum: Block C and Block D are both removed.
        // Output is A/B only; the current user message lives at Block B's
        // tail (run_inner appends it to history before build) and appears
        // EXACTLY ONCE — no tail duplicate.
        let mut history = HistoryManager::new(10000);
        history.append(ChatMessage::user("First turn"));
        history.append(ChatMessage::assistant("First reply"));

        let builder =
            ContextBuilder::new("Kernel".to_string()).with_override_model("gpt-4".to_string());

        // Current user message is part of history (Block B), not a separate arg.
        let current = ChatMessage::user("Second turn");
        history.append(current.clone());
        let request = builder.build(&history, None, 32_768);

        // [0] Block A (System + ephemeral breakpoint)
        assert_eq!(request.messages[0].role, MessageRole::System);
        assert_eq!(
            request.messages[0].cache_control,
            Some(acowork_core::providers::traits::CacheControl::Ephemeral)
        );
        // Block A must NOT contain todo content (todo lives in Block B history).
        assert!(!request.messages[0].content.contains("Todo Task List"));
        // Block A must NOT contain the ambiguous hint section.
        assert!(!request.messages[0].content.contains("Memory Conflicts"));

        // [1..3] Block B: history turns (user + assistant + current user)
        assert_eq!(request.messages[1].role, MessageRole::User);
        assert_eq!(request.messages[1].content, "First turn");
        assert_eq!(request.messages[2].role, MessageRole::Assistant);
        assert_eq!(request.messages[2].content, "First reply");
        assert_eq!(request.messages[3].role, MessageRole::User);
        assert_eq!(request.messages[3].content, "Second turn");

        // The current user message appears exactly ONCE (Block B tail), not
        // duplicated as a trailing Block D.
        assert_eq!(request.messages.len(), 4);
        assert_eq!(
            request
                .messages
                .iter()
                .filter(|m| m.role == MessageRole::User && m.content == "Second turn")
                .count(),
            1,
            "current user message must appear exactly once (Block B tail, no Block D duplicate)"
        );
    }

    #[test]
    fn test_build_no_duplicate_in_tool_iteration() {
        use acowork_core::providers::traits::{FunctionCall, ToolCall};

        // Tool-loop iterations: history tail is a Tool message; the earlier
        // user turn appears once (in Block B), no tail duplicate.
        let mut history = HistoryManager::new(10000);
        history.append(ChatMessage::user("Turn"));
        // A REAL tool_call on the assistant turn keeps the tool result
        // from being classified as orphaned by sanitize_messages.
        history.append(ChatMessage::assistant_with_tools(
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
        history.append(ChatMessage::tool("toolu_1", "ok"));

        let builder =
            ContextBuilder::new("Kernel".to_string()).with_override_model("gpt-4".to_string());

        let request = builder.build(&history, None, 32_768);
        // [0] A, [1..3] B — no D, no C (ADR-060 v2 + §5.5 erratum).
        assert_eq!(request.messages.len(), 4);
        assert_eq!(request.messages[3].role, MessageRole::Tool);
        assert_eq!(request.messages[3].content, "ok");
        // The user turn appears exactly once (in Block B), no tail duplicate.
        assert_eq!(
            request
                .messages
                .iter()
                .filter(|m| m.role == MessageRole::User && m.content == "Turn")
                .count(),
            1
        );
    }

    /// design 29 §6.1: Block A and Block B's tail each carry one ephemeral
    /// breakpoint, and the tail one follows the history as it grows. The
    /// history itself is never rewritten (ADR-060 append-only).
    #[test]
    fn test_block_b_tail_breakpoint_moves_with_history() {
        let eph = Some(acowork_core::providers::traits::CacheControl::Ephemeral);
        let breakpoints = |r: &ChatRequest| {
            r.messages
                .iter()
                .filter(|m| m.cache_control == eph)
                .count()
        };

        let mut history = HistoryManager::new(10000);
        history.append(ChatMessage::user("First turn"));
        history.append(ChatMessage::assistant("First reply"));
        history.append(ChatMessage::user("Second turn"));

        let builder =
            ContextBuilder::new("Kernel".to_string()).with_override_model("gpt-4".to_string());
        let first = builder.build(&history, None, 32_768);
        assert_eq!(breakpoints(&first), 2, "Block A + Block B tail, exactly two");
        assert_eq!(first.messages[0].cache_control, eph);
        assert_eq!(first.messages[3].cache_control, eph, "tail is the breakpoint");
        // ADR-060: the stored history is untouched — only the request copy
        // carries the mark.
        assert!(history.messages().iter().all(|m| m.cache_control.is_none()));

        history.append(ChatMessage::assistant("Second reply"));
        history.append(ChatMessage::user("Third turn"));
        let second = builder.build(&history, None, 32_768);
        assert_eq!(breakpoints(&second), 2);
        assert_eq!(second.messages[3].cache_control, None, "old tail mark released");
        assert_eq!(
            second.messages.last().unwrap().cache_control,
            eph,
            "mark moved to the new tail"
        );
    }

    /// A tool round's tail is a `tool_result`, which Anthropic rejects
    /// `cache_control` on — the mark steps back to the assistant turn instead
    /// of being dropped for the round with the longest history.
    #[test]
    fn test_block_b_tail_breakpoint_skips_tool_result() {
        use acowork_core::providers::traits::{FunctionCall, ToolCall};

        let mut history = HistoryManager::new(10000);
        history.append(ChatMessage::user("Turn"));
        history.append(ChatMessage::assistant_with_tools(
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
        history.append(ChatMessage::tool("toolu_1", "ok"));

        let builder =
            ContextBuilder::new("Kernel".to_string()).with_override_model("gpt-4".to_string());
        let request = builder.build(&history, None, 32_768);

        assert_eq!(request.messages[3].role, MessageRole::Tool);
        assert_eq!(request.messages[3].cache_control, None);
        assert_eq!(
            request.messages[2].cache_control,
            Some(acowork_core::providers::traits::CacheControl::Ephemeral),
            "breakpoint lands on the last cacheable message"
        );
    }

    // ── G9: Abstention guidance injection ──

    #[test]
    fn test_build_injects_abstention_prompt_when_set() {
        // G9: when abstention triggers (empty retrieval + enabled), the
        // prompt is injected into the system prompt (Block A) after the
        // retrieved-memory slot. On the normal path it is absent.
        let history = HistoryManager::new(10000);

        // Normal path: no abstention prompt set → Block A unchanged.
        let builder =
            ContextBuilder::new("Kernel".to_string()).with_override_model("gpt-4".to_string());
        let request = builder.build(&history, None, 32_768);
        assert!(
            !request.messages[0]
                .content
                .contains("Memory Abstention Guidance")
        );

        // Abstention path: prompt set → injected into Block A.
        let mut builder =
            ContextBuilder::new("Kernel".to_string()).with_override_model("gpt-4".to_string());
        builder
            .set_abstention_prompt("When you are not confident, say you're not sure.".to_string());
        let request = builder.build(&history, None, 32_768);
        assert!(
            request.messages[0]
                .content
                .contains("## Memory Abstention Guidance"),
            "Block A must contain the abstention guidance section"
        );
        assert!(
            request.messages[0].content.contains("not confident"),
            "Block A must contain the abstention prompt text"
        );

        // clear_abstention_prompt removes it.
        let mut builder =
            ContextBuilder::new("Kernel".to_string()).with_override_model("gpt-4".to_string());
        builder.set_abstention_prompt("prompt".to_string());
        builder.clear_abstention_prompt();
        let request = builder.build(&history, None, 32_768);
        assert!(
            !request.messages[0]
                .content
                .contains("Memory Abstention Guidance"),
            "abstention prompt must be cleared by clear_abstention_prompt"
        );
    }

    // ADR-060 v2: Block C removed — todo snapshot byte-stability test no longer
    // applies. Block A byte-stability is already covered by existing tests.

    #[test]
    fn apply_patches_rejects_type_mismatch_and_non_array_tools() {
        use crate::middleware::domain::debug::protocol::{PatchError, PatchSet, PatchValue};
        use std::collections::HashMap;

        let mut builder = ContextBuilder::new("base".to_string());

        // JSON patch on a text section → TypeMismatch.
        let err = builder
            .apply_patches(&PatchSet {
                patches: HashMap::from([(
                    "system_prompt".to_string(),
                    PatchValue::Json {
                        value: serde_json::json!({ "not": "text" }),
                    },
                )]),
            })
            .expect_err("json patch for text section must error");
        assert!(matches!(
            err,
            PatchError::TypeMismatch { section, .. } if section == "system_prompt"
        ));

        // Non-array JSON on tool_definitions → TypeMismatch.
        let err = builder
            .apply_patches(&PatchSet {
                patches: HashMap::from([(
                    "tool_definitions".to_string(),
                    PatchValue::Json {
                        value: serde_json::json!({ "not": "an array" }),
                    },
                )]),
            })
            .expect_err("non-array tool_definitions must error");
        assert!(matches!(
            err,
            PatchError::TypeMismatch { section, .. } if section == "tool_definitions"
        ));
    }

    #[test]
    fn apply_patches_empty_environment_falls_back_to_detect() {
        use crate::middleware::domain::debug::protocol::{PatchSet, PatchValue};
        use std::collections::HashMap;

        let mut builder = ContextBuilder::new("base".to_string());
        builder.set_environment_override("custom env".to_string());
        assert!(builder.environment_override().is_some());

        builder
            .apply_patches(&PatchSet {
                patches: HashMap::from([(
                    "environment".to_string(),
                    PatchValue::Text {
                        value: String::new(),
                    },
                )]),
            })
            .expect("clear environment must succeed");
        assert!(
            builder.environment_override().is_none(),
            "empty string clears the override — build() falls back to auto-detect"
        );
    }

    /// Helper: build a simple ModelCapabilitiesInfo for testing.
    fn test_caps(context_window: u64, max_output_tokens: u64) -> ModelCapabilitiesInfo {
        ModelCapabilitiesInfo {
            context_window,
            max_output_tokens,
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

    // ── ADR-104: output-token ceiling resolution ──────────────────────

    /// The agent-level ceiling wins over the Gateway capability — this is
    /// what replaced the old manifest-level `max_tokens` read inside build().
    #[test]
    fn test_agent_level_max_output_tokens_wins_over_gateway_caps() {
        let mut history = HistoryManager::new(10000);
        history.append(ChatMessage::user("hi"));

        let mut builder = ContextBuilder::new("sys".to_string())
            .with_override_model("gpt-4".to_string())
            .with_tools(vec![]);
        builder.set_max_output_tokens(Some(1234));

        let caps = test_caps(200_000, 16_384);
        let request = builder.build(&history, Some(&caps), 32_768);
        assert_eq!(request.max_tokens, Some(1234));
    }

    /// No agent-level opinion => the Gateway per-model capability decides.
    #[test]
    fn test_gateway_caps_used_when_no_agent_ceiling() {
        let mut history = HistoryManager::new(10000);
        history.append(ChatMessage::user("hi"));

        let builder = ContextBuilder::new("sys".to_string())
            .with_override_model("gpt-4".to_string())
            .with_tools(vec![]);

        let caps = test_caps(200_000, 16_384);
        let request = builder.build(&history, Some(&caps), 32_768);
        assert_eq!(request.max_tokens, Some(16_384));
    }

    /// Clearing the ceiling falls back to auto-detection — the "user cleared
    /// the field in the Setup panel" path.
    #[test]
    fn test_clearing_agent_ceiling_falls_back_to_gateway_caps() {
        let mut history = HistoryManager::new(10000);
        history.append(ChatMessage::user("hi"));

        let mut builder = ContextBuilder::new("sys".to_string())
            .with_override_model("gpt-4".to_string())
            .with_tools(vec![]);
        builder.set_max_output_tokens(Some(512));
        builder.set_max_output_tokens(None);

        let caps = test_caps(200_000, 8_192);
        let request = builder.build(&history, Some(&caps), 32_768);
        assert_eq!(request.max_tokens, Some(8_192));
    }

    #[test]
    fn test_build_context_usage_from_persisted_matches_compute() {
        let caps = test_caps(128_000, 16_384);
        let max_output_limit = 32_768u64;

        // Via compute_context_usage with real UsageInfo
        let usage = acowork_core::providers::traits::UsageInfo {
            prompt_tokens: 45_000,
            completion_tokens: 1_200,
            total_tokens: 46_200,
            ..Default::default()
        };
        let fresh = compute_context_usage(&caps, &usage, max_output_limit, None);

        // Via build_context_usage_from_persisted with same numbers (no cumulative)
        let persisted = build_context_usage_from_persisted(
            &caps,
            45_000,
            1_200,
            max_output_limit,
            None,
            None,
            None,
            None,
        );

        assert_eq!(fresh.context_window, persisted.context_window);
        assert_eq!(fresh.input_tokens, persisted.input_tokens);
        assert_eq!(fresh.output_tokens, persisted.output_tokens);
        assert_eq!(fresh.total_tokens, persisted.total_tokens);
        assert_eq!(fresh.max_input_tokens, persisted.max_input_tokens);
        assert_eq!(fresh.usable_context, persisted.usable_context);
        assert_eq!(fresh.usage_percent, persisted.usage_percent);
        // Without cumulative tokens supplied, the new fields stay None.
        assert_eq!(persisted.total_input_tokens, None);
        assert_eq!(persisted.total_output_tokens, None);
    }

    #[test]
    fn test_build_context_usage_from_persisted_zero_tokens() {
        // New session with no token data yet → should produce 0 input/output
        let caps = test_caps(200_000, 8_192);
        let info = build_context_usage_from_persisted(&caps, 0, 0, 32_768, None, None, None, None);
        assert_eq!(info.input_tokens, 0);
        assert_eq!(info.output_tokens, 0);
        assert_eq!(info.total_tokens, 0);
        assert_eq!(info.usage_percent, 0);
        assert_eq!(info.total_input_tokens, None);
        assert_eq!(info.total_output_tokens, None);
    }

    #[test]
    fn test_build_context_usage_from_persisted_populates_cumulative_totals() {
        // When SessionTokens is supplied, the resulting ContextUsageInfo must
        // carry the cumulative total_input_tokens / total_output_tokens.
        // This is the path used by session_task.rs on resume to give the
        // frontend both per-turn (last) and cumulative (total) figures.
        use crate::middleware::domain::conversation::SessionTokens;

        let caps = test_caps(128_000, 16_384);
        let cumulative = SessionTokens {
            last_input: 45_000,
            last_output: 1_200,
            total_input: 250_000,
            total_output: 7_500,
            // ADR-066: cache fields default to 0 (this test focuses
            // on the in/out cumulative code path).
            ..Default::default()
        };

        let info = build_context_usage_from_persisted(
            &caps,
            cumulative.last_input,
            cumulative.last_output,
            32_768,
            None,
            Some(&cumulative),
            Some(9),
            None,
        );

        // Per-turn fields populated from last_input/last_output scalars.
        assert_eq!(info.input_tokens, 45_000);
        assert_eq!(info.output_tokens, 1_200);
        assert_eq!(info.total_tokens, 46_200);

        // Cumulative fields populated from SessionTokens.total_*.
        assert_eq!(info.total_input_tokens, Some(250_000));
        assert_eq!(info.total_output_tokens, Some(7_500));

        // Cumulative totals must be distinct from per-turn values (the
        // whole point of having both sets of fields).
        assert_ne!(
            info.total_input_tokens.unwrap(),
            info.input_tokens,
            "cumulative total_input_tokens must NOT equal per-turn input_tokens",
        );
        assert!(info.total_input_tokens.unwrap() > info.input_tokens);
        // Persisted per-session iteration count carried through.
        assert_eq!(info.iteration, Some(9));
    }

    #[test]
    fn test_context_usage_with_override_caps_window() {
        // Model has 200K window. User overrides to 100K TOTAL.
        let caps = test_caps(200_000, 16_384);
        let usage = acowork_core::providers::traits::UsageInfo {
            prompt_tokens: 60_000,
            completion_tokens: 5_000,
            total_tokens: 65_000,
            ..Default::default()
        };
        let info = compute_context_usage(&caps, &usage, 32_768, Some(100_000));
        // Display window stays the user-configured TOTAL (100K).
        assert_eq!(info.context_window, 100_000);
        // Usable input (compaction denominator only) = cap − output reserve
        // inside the cap = 83_616.
        assert_eq!(info.usable_context, 83_616);
        // UI percent = total (input + output) / window TOTAL = 65 000/100 000 = 65.
        // (Decoupled from usable_context — see compute_context_usage doc.)
        assert_eq!(info.usage_percent, 65);
    }

    #[test]
    fn test_context_usage_with_zero_override_uses_model_window() {
        // Defensive path only: the resolution chain never emits Some(0)
        // (ADR-074 §6 — 0 invalid → skip layer), but the low-level function
        // still treats Some(0) like None → model's full window.
        let caps = test_caps(128_000, 8_192);
        let usage = acowork_core::providers::traits::UsageInfo {
            prompt_tokens: 50_000,
            completion_tokens: 2_000,
            total_tokens: 52_000,
            ..Default::default()
        };
        let info = compute_context_usage(&caps, &usage, 32_768, Some(0));
        assert_eq!(info.context_window, 128_000);
    }

    #[test]
    fn test_context_usage_none_override_uses_model_window() {
        let caps = test_caps(128_000, 8_192);
        let usage = acowork_core::providers::traits::UsageInfo {
            prompt_tokens: 30_000,
            completion_tokens: 1_000,
            total_tokens: 31_000,
            ..Default::default()
        };
        let info = compute_context_usage(&caps, &usage, 32_768, None);
        assert_eq!(info.context_window, 128_000);
    }

    // ── compute_section_sizes (ADR-067) ────────────────────────────────
    //
    // The input-box context-usage popup aggregates byte sizes from these
    // sections to render the 5-category percentage breakdown (system /
    // tools / messages / connectors / skills).  These tests pin the
    // section ordering and sizes so the always-on observability path
    // matches what `DebugObserverImpl::on_context_built` used to emit
    // when DevMode was enabled.

    fn lookup(sections: &[acowork_core::protocol::ContextUsageSection], key: &str) -> u64 {
        sections
            .iter()
            .find(|s| s.key == key)
            .map(|s| s.size_bytes)
            .unwrap_or_else(|| panic!("section {key} missing; got: {:?}", sections))
    }

    #[test]
    fn compute_section_sizes_emits_mandatory_sections_on_empty_builder() {
        let history = HistoryManager::new(10_000);
        let builder = ContextBuilder::new("Base prompt".to_string());
        let mcp_tools: Vec<serde_json::Value> = vec![];

        let sections = compute_section_sizes(&builder, &history, &mcp_tools, "gpt-4");

        assert_eq!(
            lookup(&sections, "system_prompt"),
            "Base prompt".len() as u64
        );
        assert!(
            sections.iter().any(|s| s.key == "environment"),
            "environment section must always be present"
        );
        assert!(lookup(&sections, "messages") >= 2);
        for optional in [
            "identity_context",
            "workspace_context",
            "retrieved_memory",
            "ambiguous_confirmation_hint",
            "abstention_prompt",
            "skill_instructions",
            "workspace_prompt_file",
            "tool_definitions",
        ] {
            assert!(
                !sections.iter().any(|s| s.key == optional),
                "{optional} must not appear when its field is unset"
            );
        }
    }

    #[test]
    fn compute_section_sizes_separates_builtin_and_mcp_tools() {
        let mut history = HistoryManager::new(10_000);
        history.append(ChatMessage::user("hi"));

        let identity = "Name: Alice";
        let workspace = "Working dir: /tmp";
        let retrieved = "Memory: previous chat about X";
        let skills = "Skill: do_thing — read README first";
        let hint = "Confirm ambiguous file path";
        let abstention = "Refuse if blocked";
        let prompt_file = "# AGENTS.md\nbe terse";

        let builtin_tool = serde_json::json!({
            "type": "function",
            "function": { "name": "read_file" }
        });
        let mcp_tool = serde_json::json!({
            "type": "function",
            "function": { "name": "mcp_github_list_issues" }
        });

        let mut builder = ContextBuilder::new("Base prompt".to_string())
            .with_identity(Some(identity.into()))
            .with_workspace_context(Some(workspace.into()))
            .with_workspace_prompt_file(Some(prompt_file.into()))
            .with_tools(vec![builtin_tool.clone()]);
        builder.set_retrieved_memory_patch(retrieved.into());
        builder.set_skill_summary(skills.into());
        builder.set_ambiguous_confirmation_hint(hint.into());
        builder.set_abstention_prompt(abstention.into());

        let mcp_tools = vec![mcp_tool.clone()];
        let sections = compute_section_sizes(&builder, &history, &mcp_tools, "gpt-4");

        assert_eq!(
            lookup(&sections, "system_prompt"),
            "Base prompt".len() as u64
        );
        assert_eq!(lookup(&sections, "identity_context"), identity.len() as u64);
        assert_eq!(
            lookup(&sections, "workspace_context"),
            workspace.len() as u64
        );
        assert_eq!(
            lookup(&sections, "retrieved_memory"),
            retrieved.len() as u64
        );
        assert_eq!(
            lookup(&sections, "ambiguous_confirmation_hint"),
            hint.len() as u64
        );
        assert_eq!(
            lookup(&sections, "abstention_prompt"),
            abstention.len() as u64
        );
        assert_eq!(lookup(&sections, "skill_instructions"), skills.len() as u64);
        assert_eq!(
            lookup(&sections, "workspace_prompt_file"),
            prompt_file.len() as u64
        );

        assert_eq!(
            lookup(&sections, "tool_definitions"),
            serde_json::to_string(&vec![builtin_tool]).unwrap().len() as u64
        );
        assert_eq!(
            lookup(&sections, "connector_tool_definitions"),
            serde_json::to_string(&vec![mcp_tool]).unwrap().len() as u64
        );

        assert!(lookup(&sections, "messages") > 0);
    }

    #[test]
    fn compute_section_sizes_reports_skill_bodies_separately_from_the_summary() {
        // The attribution gap this section exists to close: a `load_skill`
        // result is a Tool message, so before `skills_loaded` its bytes were
        // billed to *messages* and the popover's *skills* category stayed
        // flat no matter how much SKILL.md the model pulled in.
        use acowork_core::providers::traits::ChatMessage;
        let mut history = HistoryManager::new(10_000);
        history.append(ChatMessage::user("review this PR"));

        let mut load = ChatMessage::tool("tc_1", "{\"instructions\":\"step 1\nstep 2\"}");
        load.name = Some("load_skill".to_string());
        let load_json_len = serde_json::to_string(&load).unwrap().len() as u64;
        history.append(load);

        let mut read = ChatMessage::tool("tc_2", "x".repeat(900));
        read.name = Some("file_read".to_string());
        history.append(read);

        let mut builder = ContextBuilder::new("Kernel".to_string());
        // Progressive summary present at the same time — the two keys must
        // stay separate and both non-zero.
        builder.set_skill_summary("## Available Skills\n- **code-review**: review".to_string());
        let mcp_tools: Vec<serde_json::Value> = vec![];

        let sections = compute_section_sizes(&builder, &history, &mcp_tools, "gpt-4");

        assert_eq!(
            lookup(&sections, "skills_loaded"),
            load_json_len,
            "only the load_skill result counts, not the file_read one"
        );
        assert!(lookup(&sections, "skill_instructions") > 0);
        assert!(
            lookup(&sections, "messages") > load_json_len,
            "the body is still billed to messages too — skills_loaded is an \
             attribution view, not a re-partition"
        );
    }

    #[test]
    fn compute_section_sizes_omits_skills_loaded_when_nothing_was_pulled() {
        // Matches the convention of every other optional section: absent,
        // not zero, so the frontend's skills bucket doesn't grow a phantom
        // sub-row in the common case.
        let mut history = HistoryManager::new(10_000);
        history.append(ChatMessage::user("hi"));
        let builder = ContextBuilder::new("Kernel".to_string());
        let mcp_tools: Vec<serde_json::Value> = vec![];

        let sections = compute_section_sizes(&builder, &history, &mcp_tools, "gpt-4");
        assert!(
            !sections.iter().any(|s| s.key == "skills_loaded"),
            "no load_skill in history must emit no skills_loaded section"
        );
    }

    // ── ADR-094: skills summary vs per-turn skill are separate slots ──
    //
    // They used to share one `ContextBuilder` field, so the per-turn
    // "don't leak a skill across turns" clear also destroyed the
    // Progressive-mode summary seeded at session creation. A turn without
    // a selected skill is the NORMAL case, so the summary vanished on the
    // first message and the LLM never saw the skill list.

    #[test]
    fn per_turn_clear_keeps_agent_skill_summary() {
        let mut builder = ContextBuilder::new("Base prompt".to_string());
        builder.set_skill_summary("## Available Skills\n- **ponytail**: lazy dev".into());

        // A plain chat message (no skill command) clears only the turn slot.
        builder.set_active_skill(None);

        let skills = builder.skill_instructions().expect("summary survives a turn without a skill");
        assert!(skills.contains("ponytail"), "summary text lost: {skills:?}");
    }

    #[test]
    fn per_turn_skill_composes_with_summary_then_leaves_it_intact() {
        let mut builder = ContextBuilder::new("Base prompt".to_string());
        builder.set_skill_summary("SUMMARY".into());
        builder.set_active_skill(Some("SKILL BODY".into()));

        let both = builder.skill_instructions().unwrap();
        assert!(both.contains("SUMMARY"), "summary missing while a skill is active");
        assert!(both.contains("SKILL BODY"), "active skill missing");

        // Next turn selects nothing: the body goes, the summary stays.
        builder.set_active_skill(None);
        assert_eq!(builder.skill_instructions().as_deref(), Some("SUMMARY"));
    }

    #[test]
    fn clearing_summary_leaves_active_skill_and_vice_versa() {
        let mut builder = ContextBuilder::new("Base prompt".to_string());
        builder.set_skill_summary("SUMMARY".into());
        builder.set_active_skill(Some("SKILL BODY".into()));

        // Manual-mode hot toggle must not silently drop a skill the user
        // explicitly picked for this turn.
        builder.clear_skill_summary();
        assert_eq!(builder.skill_instructions().as_deref(), Some("SKILL BODY"));
    }

    #[test]
    fn empty_active_skill_clears_the_turn_slot_only() {
        let mut builder = ContextBuilder::new("Base prompt".to_string());
        builder.set_skill_summary("SUMMARY".into());
        builder.set_active_skill(Some(String::new()));
        assert_eq!(builder.skill_instructions().as_deref(), Some("SUMMARY"));
    }

    #[test]
    fn no_skill_state_emits_no_skill_section() {
        let builder = ContextBuilder::new("Base prompt".to_string());
        assert!(builder.skill_instructions().is_none());
    }

    // ── regression t-83afab47 ─────────────────────────────────────────
    //
    // The live `context_usage` push path has TWO independent builders:
    //
    //   - `compute_context_usage`         (fresh UsageInfo, all cumulative
    //                                       fields left at None)
    //   - `build_context_usage_from_persisted` (resume / session_state,
    //                                       session totals patched via
    //                                       `patch_session_totals`)
    //
    // Every caller must follow up with `patch_agent_totals` so the four
    // `agent_total_*` fields land on the wire. Without that, the
    // frontend's `mergeContextUsage` wipes them on every `session_state`
    // re-emit and the Agent Status panel flickers between the live LLM
    // value and a stale `agentStore` fallback.

    #[test]
    fn patch_agent_totals_fills_all_four_fields_on_fresh_compute() {
        let caps = test_caps(200_000, 16_384);
        let usage = acowork_core::providers::traits::UsageInfo {
            prompt_tokens: 12_345,
            completion_tokens: 678,
            ..Default::default()
        };
        // `compute_context_usage` is the path the config-change /
        // post-compaction pushers use; it never fills agent_total_*.
        let mut info = compute_context_usage(&caps, &usage, 32_768, None);
        assert_eq!(info.agent_total_input_tokens, None);
        assert_eq!(info.agent_total_output_tokens, None);
        assert_eq!(info.agent_total_cache_read_tokens, None);
        assert_eq!(info.agent_total_cache_write_tokens, None);

        patch_agent_totals(&mut info, (1_000, 200, 300, 50));

        assert_eq!(info.agent_total_input_tokens, Some(1_000));
        assert_eq!(info.agent_total_output_tokens, Some(200));
        assert_eq!(info.agent_total_cache_read_tokens, Some(300));
        assert_eq!(info.agent_total_cache_write_tokens, Some(50));
    }

    #[test]
    fn patch_agent_totals_does_not_touch_session_totals() {
        let caps = test_caps(200_000, 16_384);
        let mut info = build_context_usage_from_persisted(
            &caps,
            10_000,
            500,
            32_768,
            None,
            None,
            None,
            None,
        );
        // Pretend the session has accumulated something via a
        // SessionTokens snapshot.
        let persisted = crate::middleware::domain::conversation::SessionTokens {
            last_input: 10_000,
            last_output: 500,
            total_input: 25_000,
            total_output: 2_300,
            last_cache_read: 0,
            last_cache_write: 0,
            total_cache_read: 0,
            total_cache_write: 0,
        };
        patch_session_totals(&mut info, &persisted);
        patch_agent_totals(&mut info, (123_456, 7_890, 11_111, 222));

        // Session totals preserved.
        assert_eq!(info.total_input_tokens, Some(25_000));
        assert_eq!(info.total_output_tokens, Some(2_300));
        assert_eq!(info.total_cache_read_tokens, Some(0));
        assert_eq!(info.total_cache_write_tokens, Some(0));
        // Agent totals filled in.
        assert_eq!(info.agent_total_input_tokens, Some(123_456));
        assert_eq!(info.agent_total_output_tokens, Some(7_890));
        assert_eq!(info.agent_total_cache_read_tokens, Some(11_111));
        assert_eq!(info.agent_total_cache_write_tokens, Some(222));
    }

    // ── 7.7: document content parts ─────────────────────────────────

    fn pdf_modality_caps() -> ModelCapabilitiesInfo {
        let mut caps = test_caps(200_000, 8_192);
        caps.modalities = Some(acowork_core::protocol::ModelModalities {
            input: vec!["text".into(), "image".into(), "pdf".into()],
            output: vec!["text".into()],
        });
        caps
    }

    fn text_only_caps() -> ModelCapabilitiesInfo {
        let mut caps = test_caps(200_000, 8_192);
        caps.modalities = Some(acowork_core::protocol::ModelModalities {
            input: vec!["text".into()],
            output: vec!["text".into()],
        });
        caps
    }

    #[test]
    fn injected_tool_image_is_filtered_for_text_only_model() {
        let mut history = HistoryManager::new(10_000);
        let mut injected = ChatMessage::user_multimodal(
            "<tool_image path=\"/tmp/shot.png\"/>",
            vec![ContentPart::image_url("data:image/png;base64,AAAA")],
        );
        injected.name = Some("tool_image".into());
        history.append(injected);

        let builder = ContextBuilder::new("You are a helper.".to_string());
        let request = builder.build(&history, Some(&text_only_caps()), 32_768);
        let image = request.messages.last().unwrap();
        assert_eq!(image.content, "<tool_image path=\"/tmp/shot.png\"/>");
        assert!(image.content_parts.is_none());
    }

    fn document_turn(text: &str) -> ChatMessage {
        ChatMessage::user_multimodal(
            text,
            vec![ContentPart::document("JVBERi0=", "a.pdf", Some(2))],
        )
    }

    /// A model with no declared `pdf` input must not be handed the document it
    /// would reject with a 400 — the words of the message survive, because they
    /// never lived in the part list.
    #[test]
    fn test_build_strips_documents_when_the_model_declares_no_pdf_input() {
        let mut history = HistoryManager::new(10_000);
        history.append(document_turn("read this"));

        let builder = ContextBuilder::new("You are a helper.".to_string());
        let request = builder.build(&history, Some(&text_only_caps()), 32_768);
        let user = request.messages.last().unwrap();
        assert!(
            user.content_parts.is_none(),
            "an empty part list is dropped, not sent as []"
        );
        assert_eq!(user.content, "read this");

        // No capability info at all is the same answer: an unverifiable model
        // is not a model we may push a document to.
        let blind = ContextBuilder::new("You are a helper.".to_string());
        let blind_request = blind.build(&history, None, 32_768);
        assert!(
            blind_request
                .messages
                .last()
                .unwrap()
                .content_parts
                .is_none()
        );
    }

    /// The same PDF must not ride along on every later request of the session:
    /// `content_parts` come from history, so without this rule a 30-page PDF is
    /// re-sent — and re-counted — for the rest of the conversation. Only the
    /// turn that attached it keeps the bytes.
    #[test]
    fn test_build_keeps_documents_on_the_current_turn_only() {
        let mut history = HistoryManager::new(10_000);
        history.append(document_turn("first question"));
        history.append(ChatMessage::assistant("first answer"));
        history.append(document_turn("second question"));

        let builder = ContextBuilder::new("You are a helper.".to_string());
        let request = builder.build(&history, Some(&pdf_modality_caps()), 32_768);
        // system, user(1), assistant, user(2)
        assert_eq!(request.messages.len(), 4);
        assert!(
            request.messages[1].content_parts.is_none(),
            "the earlier round loses its document"
        );
        assert_eq!(request.messages[1].content, "first question");
        let current = request.messages.last().unwrap();
        assert!(
            matches!(
                current.content_parts.as_deref(),
                Some([ContentPart::Document { .. }])
            ),
            "the turn that attached the PDF keeps it"
        );
    }

    /// The turn that attached the PDF is still the current turn when the loop
    /// has since injected one of its own `User`-role messages (budget warning,
    /// output-limit nudge, deferred tool warning). Keying the slot on the role
    /// alone handed it to the injection and stripped the document mid-turn — so
    /// the model lost the file exactly after the first tool call, which is when
    /// it most needed it.
    #[test]
    fn test_build_keeps_the_document_when_an_internal_injection_follows_it() {
        use acowork_core::providers::traits::{FunctionCall, ToolCall};

        let mut history = HistoryManager::new(10_000);
        history.append(document_turn("what does page 3 say"));
        history.append(ChatMessage::assistant_with_tools(
            "",
            vec![ToolCall {
                id: "toolu_1".to_string(),
                call_type: "function".to_string(),
                function: FunctionCall {
                    name: "read_file".to_string(),
                    arguments: "{}".to_string(),
                },
            }],
        ));
        history.append(ChatMessage::tool("toolu_1", "ok"));
        // The loop's own warning, appended after the tool result: `User` role,
        // but named — it is not a real user turn.
        let mut injection = ChatMessage::user("[System Warning] Daily token limit".to_string());
        injection.name = Some("system".to_string());
        history.append(injection);

        let builder = ContextBuilder::new("You are a helper.".to_string());
        let request = builder.build(&history, Some(&pdf_modality_caps()), 32_768);
        let attaching = &request.messages[1];
        assert!(
            matches!(
                attaching.content_parts.as_deref(),
                Some([ContentPart::Document { .. }])
            ),
            "the round that attached the PDF keeps it across an injection, got {:?}",
            attaching.content_parts
        );
        // The injection stays in the request with its own text — it is not
        // silently swallowed, and it never claimed the document.
        let tail = request.messages.last().unwrap();
        assert_eq!(tail.content, "[System Warning] Daily token limit");
        assert!(tail.content_parts.is_none());
    }

    /// The two filters must not trip over each other: a model that declares
    /// `pdf` but no `image` (7.6 strips, 7.7 keeps) should lose the screenshot
    /// and keep the document. A keep-`Text`-only allow-list in 7.6 used to eat
    /// the document on that path.
    #[test]
    fn test_build_strips_images_but_keeps_documents_for_a_pdf_only_model() {
        let mut caps = pdf_modality_caps();
        caps.modalities = Some(acowork_core::protocol::ModelModalities {
            input: vec!["text".into(), "pdf".into()],
            output: vec!["text".into()],
        });
        let mut msg = ChatMessage::user_multimodal(
            "the chart on page 4, beside this screenshot",
            vec![ContentPart::document("JVBERi0=", "a.pdf", Some(2))],
        );
        msg.content_parts
            .as_mut()
            .unwrap()
            .push(ContentPart::image_url("data:image/png;base64,AAAA"));
        let mut history = HistoryManager::new(10_000);
        history.append(msg);

        let builder = ContextBuilder::new("You are a helper.".to_string());
        let request = builder.build(&history, Some(&caps), 32_768);
        let user = request.messages.last().unwrap();
        assert!(
            matches!(
                user.content_parts.as_deref(),
                Some([ContentPart::Document { .. }])
            ),
            "the document must outlive the image filter, got {:?}",
            user.content_parts
        );
    }
}

/// Compute the total character count of a ChatRequest for token ratio calibration.
///
/// Counts ALL text that the LLM will receive in the prompt:
/// - Message content + name + tool_call function name/arguments
/// - Tool definitions JSON (see [ADR about including tool_defs])
///
/// This total is used with API `prompt_tokens` to calibrate the chars/token ratio:
/// ```text
/// ratio = count_chat_request_chars(request) / prompt_tokens
/// ```
pub fn count_chat_request_chars(request: &ChatRequest) -> usize {
    // 1. Count message text
    let msg_chars: usize = request
        .messages
        .iter()
        .map(|m| {
            let mut chars = m.content.len();
            if let Some(ref name) = m.name {
                chars += name.len();
            }
            if let Some(ref tool_calls) = m.tool_calls {
                for tc in tool_calls {
                    chars += tc.function.name.len();
                    chars += tc.function.arguments.len();
                }
            }
            chars
        })
        .sum();

    // 2. Count tool definition JSON text
    let tool_chars: usize = request
        .tools
        .as_ref()
        .map(|tools| {
            tools
                .iter()
                .map(|t| serde_json::to_string(t).map(|s| s.len()).unwrap_or(0))
                .sum()
        })
        .unwrap_or(0);

    msg_chars + tool_chars
}

// ── compute_section_sizes (ADR-067) ──────────────────────────────────
//
// This helper is the single source of truth for the "section byte sizes"
// payload that drives the input-box context-usage popup (5-category
// percentage breakdown: system / tools / messages / connectors / skills).
//
// ADR-067 separated it from the DevMode-only debug snapshot path so the
// frontend always has a populated breakdown regardless of whether the
// Debug Panel is open. Both consumers — the always-on
// `process_llm_response_usage` push and the DevMode
// `DebugObserverImpl::on_context_built` snapshot — must call
// `compute_section_sizes` rather than rolling their own ordering. The
// helper returns `Vec<ContextUsageSection>` (one entry per populated
// section) — see `acowork_core::protocol::ContextUsageSection` for the
// wire contract (the frontend `contextUsageBreakdown.ts` groups by
// `.key`).
//
// The `messages` byte size is read from `HistoryManager::messages_json_bytes()`
// (O(1) incremental counter) — the always-on path deliberately avoids
// re-serializing the full history on every LLM call.

/// Build the section-byte-sizes list for the current context.
///
/// Returns an empty `Vec` when the builder has no fields set — the
/// frontend treats empty as "no composition data yet" and falls back
/// to the 5 zero-percent rows.
pub fn compute_section_sizes(
    builder: &ContextBuilder,
    history: &HistoryManager,
    mcp_tools: &[serde_json::Value],
    _model: &str,
) -> Vec<acowork_core::protocol::ContextUsageSection> {
    use acowork_core::protocol::ContextUsageSection;

    let mut out: Vec<ContextUsageSection> = Vec::with_capacity(11);

    // 1. Base system prompt — always present (required by `ContextBuilder::new`).
    // The `## Self` section is counted here, not as a row of its own: it is the
    // head of the same system message (see `build`), and a separate key would
    // render as an unknown group in the usage popover for one constant ~200
    // bytes.
    out.push(ContextUsageSection {
        key: "system_prompt".to_string(),
        size_bytes: (builder.system_prompt().len()
            + builder.self_identity().map(str::len).unwrap_or(0)) as u64,
    });

    // 2. Identity context
    if let Some(identity) = builder.identity_context() {
        out.push(ContextUsageSection {
            key: "identity_context".to_string(),
            size_bytes: identity.len() as u64,
        });
    }

    // 2.2 Workspace context
    if let Some(ws) = builder.workspace_context() {
        out.push(ContextUsageSection {
            key: "workspace_context".to_string(),
            size_bytes: ws.len() as u64,
        });
    }

    // 2.5 Retrieved memory
    if let Some(mem) = builder.retrieved_memory() {
        out.push(ContextUsageSection {
            key: "retrieved_memory".to_string(),
            size_bytes: mem.len() as u64,
        });
    }

    // 2.5b Ambiguous-confirmation hint (P3-4)
    if let Some(hint) = builder.ambiguous_confirmation_hint() {
        out.push(ContextUsageSection {
            key: "ambiguous_confirmation_hint".to_string(),
            size_bytes: hint.len() as u64,
        });
    }

    // 2.5c Abstention guidance (G9)
    if let Some(prompt) = builder.abstention_prompt() {
        out.push(ContextUsageSection {
            key: "abstention_prompt".to_string(),
            size_bytes: prompt.len() as u64,
        });
    }

    // 2.6 Skill instructions
    if let Some(skills) = builder.skill_instructions() {
        out.push(ContextUsageSection {
            key: "skill_instructions".to_string(),
            size_bytes: skills.len() as u64,
        });
    }

    // 2.6b Skill bodies pulled in by the `load_skill` tool this session.
    //
    // Separate key rather than folded into `skill_instructions`: the two
    // have different lifecycles (system-prompt section vs. Tool messages in
    // history) and the Debug panel can only render a section whose content
    // it can re-materialize as one string. The frontend groups both keys
    // into the *skills* category (`contextUsageBreakdown.ts`
    // SKILL_SECTION_KEYS), so the user-visible number is the sum.
    //
    // O(1): reads the incremental counter maintained by `HistoryManager`.
    // This function runs on every LLM request, so it MUST NOT scan history
    // — see the accounting contract on
    // [`HistoryManager::skills_loaded_bytes`].
    let skills_loaded = history.skills_loaded_bytes() as u64;
    if skills_loaded > 0 {
        out.push(ContextUsageSection {
            key: "skills_loaded".to_string(),
            size_bytes: skills_loaded,
        });
    }

    // 3. Environment (override wins, else auto-detect). Memoized
    // string in detect_environment_text so the `.len()` is O(1).
    let env_size = builder
        .environment_override()
        .map(|s| s.len() as u64)
        .unwrap_or_else(|| detect_environment_text().len() as u64);
    out.push(ContextUsageSection {
        key: "environment".to_string(),
        size_bytes: env_size,
    });

    // 3.2 Workspace prompt file (CLAUDE.md / AGENTS.md)
    if let Some(prompt_file) = builder.workspace_prompt_file() {
        out.push(ContextUsageSection {
            key: "workspace_prompt_file".to_string(),
            size_bytes: prompt_file.len() as u64,
        });
    }

    // 3.5 Tool definitions (passed separately in ChatRequest.tools).
    // Keep MCP definitions separate so the usage popup can distinguish
    // connector-provided tools from Runtime built-ins.
    if let Some(defs) = builder.tool_definitions().filter(|defs| !defs.is_empty()) {
        let size = serde_json::to_string(defs)
            .map(|s| s.len())
            .unwrap_or(0) as u64;
        out.push(ContextUsageSection {
            key: "tool_definitions".to_string(),
            size_bytes: size,
        });
    }
    if !mcp_tools.is_empty() {
        let size = serde_json::to_string(mcp_tools)
            .map(|s| s.len())
            .unwrap_or(0) as u64;
        out.push(ContextUsageSection {
            key: "connector_tool_definitions".to_string(),
            size_bytes: size,
        });
    }

    // 3.6 Messages — ADR-054 step 4.
    //
    // ADR-067: byte size comes from `HistoryManager::messages_json_bytes()`
    // — an O(1) incrementally-maintained counter — instead of re-serializing
    // the whole history on every LLM call. The value is exactly
    // `serde_json::to_string(&history.messages()).len()`.
    out.push(ContextUsageSection {
        key: "messages".to_string(),
        size_bytes: history.messages_json_bytes() as u64,
    });

    out
}

/// Compute context usage info from model capabilities and API usage response.
///
/// Usable input context is derived from
/// [`ModelCapabilitiesInfo::input_budget_with_cap`]: when a cap is set it is
/// treated as a **total** window and the output reserve is subtracted inside
/// it (250K cap + 32K reserve → 218K input); without a cap the provider's own
/// `max_input_tokens` is authoritative, else `window − reserve`.
///
/// `context_window_cap` is the per-agent context window override (ADR-026):
/// - `None` — not set, use model's full `context_window`.
/// - `Some(0)` — defensive only (ADR-074 §6 abolished the "0 = no limit"
///   sentinel; the resolution chain never emits it) — treated like `None`.
/// - `Some(n)` where `n > 0` — cap the effective window at `min(n, model_window)`.
///
/// `context_window` in the output reflects the effective (capped) window for
/// display and stays the **user-configured total** (e.g. 250K).
/// `usable_context` is the runtime input budget (218K) used by compaction
/// thresholds — NOT the UI denominator.
///
/// The UI-facing `usage_percent` is deliberately decoupled from the
/// compaction threshold (2026-09-06 review): the frontend reads it as
/// "used / total window" (including input AND output of the reported turn),
/// while automatic compaction fires on PROJECTED input vs `usable_context`.
/// So the denominator here is `context_window` (total), not the input
/// budget — the two never move together.
pub fn compute_context_usage(
    caps: &ModelCapabilitiesInfo,
    usage: &acowork_core::providers::traits::UsageInfo,
    max_output_tokens_limit: u64,
    context_window_cap: Option<u64>,
) -> acowork_core::protocol::ContextUsageInfo {
    let model_window = caps.context_window;
    let effective_window = match context_window_cap {
        Some(0) | None => model_window,
        Some(cap) => cap.min(model_window),
    };
    let effective_usable = caps.input_budget_with_cap(context_window_cap, max_output_tokens_limit);
    let total = usage.prompt_tokens + usage.completion_tokens;
    // UI percent = total (input + output) / window total. The compaction
    // line lives on the PROJECTED input vs usable_context and is NOT the
    // number displayed here.
    let percent = if effective_window > 0 {
        ((total as f64 / effective_window as f64) * 100.0).min(100.0) as u8
    } else {
        0
    };
    acowork_core::protocol::ContextUsageInfo {
        context_window: effective_window,
        input_tokens: usage.prompt_tokens,
        output_tokens: usage.completion_tokens,
        total_tokens: total,
        max_input_tokens: caps.max_input_tokens,
        usable_context: effective_usable,
        usage_percent: percent,
        // compute_context_usage only sees per-turn UsageInfo. Cumulative
        // session totals (total_input_tokens / total_output_tokens) must
        // be patched by the caller after consulting SessionTokens. They
        // default to None here so per-turn callers (e.g. loop_context.rs
        // fallback path) don't accidentally surface a stale cumulative
        // figure from a previous round.
        total_input_tokens: None,
        total_output_tokens: None,
        // ADR-028: agent-scoped cumulative tokens (patched by caller).
        agent_total_input_tokens: None,
        agent_total_output_tokens: None,
        // ADR-066: per-turn cache breakdown — set here so callers
        // computing from a fresh `UsageInfo` see the right numbers.
        // Cumulative session / agent cache totals remain `None`
        // (patched by the caller, mirroring the in/out policy above).
        cache_read_tokens: Some(usage.cache_read_tokens),
        cache_write_tokens: Some(usage.cache_write_tokens),
        total_cache_read_tokens: None,
        total_cache_write_tokens: None,
        agent_total_cache_read_tokens: None,
        agent_total_cache_write_tokens: None,
        // ADR-067: see compute_section_sizes; populated by callers with a ContextBuilder
        sections: None,
        // LLM-call iteration count is patched by the caller
        // (process_llm_response_usage) before push, so this builder
        // doesn't need to know the counter.
        iteration: None,
        // Session speed / latency averages are session-level, never
        // derivable from a single `UsageInfo` — same caller-patch
        // policy as the cumulative counters above.
        avg_tps: None,
        avg_ttft_ms: None,
    }
}

/// Build a [`ContextUsageInfo`] from persisted last-token counts.
///
/// This produces the same structure as [`compute_context_usage`] but from
/// the raw `last_input_tokens` / `last_output_tokens` values stored in
/// JSONL metadata.  Per-turn cache/reasoning breakdown fields are sourced
/// from the `last_*` halves of `SessionTokens` (the last LLM call's
/// provider-reported figures), and cumulative fields from the `total_*`
/// halves — see [`patch_session_totals`] for the centralised patcher.
///
/// Callers must supply the *current* [`ModelCapabilitiesInfo`] because
/// window-derived fields (`context_window`, `usable_context`, `usage_percent`)
/// are model-dependent and become stale if the user switched models between
/// sessions.
///
/// `context_window_cap` mirrors the same parameter on [`compute_context_usage`].
///
/// `cumulative_tokens` optionally carries the full [`crate::middleware::domain::conversation::SessionTokens`]
/// so the cumulative `total_input_tokens` / `total_output_tokens` /
/// `total_cache_read_tokens` / `total_cache_write_tokens` fields can be
/// populated on the resulting [`ContextUsageInfo`]. Pass `None` when only the
/// last-turn snapshot is available (e.g. unit tests exercising the legacy
/// scalar path).
///
/// `perf` does the same for `avg_tps` / `avg_ttft_ms` — the session speed
/// and first-token-latency means. Project convention for a pure builder
/// whose parameter list mirrors the persisted meta's field groups.
#[allow(clippy::too_many_arguments)]
pub fn build_context_usage_from_persisted(
    caps: &ModelCapabilitiesInfo,
    last_input_tokens: u64,
    last_output_tokens: u64,
    max_output_tokens_limit: u64,
    context_window_cap: Option<u64>,
    cumulative_tokens: Option<&crate::middleware::domain::conversation::SessionTokens>,
    llm_call_counter: Option<u32>,
    perf: Option<&crate::middleware::domain::conversation::SessionPerf>,
) -> acowork_core::protocol::ContextUsageInfo {
    let mut info = {
        let usage = acowork_core::providers::traits::UsageInfo {
            prompt_tokens: last_input_tokens,
            completion_tokens: last_output_tokens,
            total_tokens: last_input_tokens + last_output_tokens,
            ..Default::default()
        };
        compute_context_usage(caps, &usage, max_output_tokens_limit, context_window_cap)
    };
    if let Some(t) = cumulative_tokens {
        // ADR-066: patch from the persisted SessionTokens snapshot —
        // both per-turn (last) and cumulative (total) views.  Per-turn
        // cache is included even though the resume path doesn't have
        // a fresh UsageInfo, because the last LLM call's cache figures
        // were already recorded into `last_cache_read` /
        // `last_cache_write` and are a meaningful per-turn indicator
        // after a restart.
        info.cache_read_tokens = Some(t.last_cache_read);
        info.cache_write_tokens = Some(t.last_cache_write);
        patch_session_totals(&mut info, t);
    }
    // Per-session lifetime LLM-call count ("Iterations" display),
    // persisted in `SessionMeta.llm_call_counter`. Mirrors the live
    // `ContextUsage` push so the retained `session_state` snapshot and
    // the `fetchSessionState` pull carry the same count as the push.
    info.iteration = llm_call_counter;
    // Same for the session speed / latency averages — persisted in
    // `SessionMeta.perf` so a resumed session shows the figures its live
    // panel had.
    patch_perf(&mut info, perf);
    info
}

/// Orchestrate the full "persisted SessionTokens → wire-ready
/// ContextUsageInfo" build for the three non-LLM push sites that
/// used to duplicate the same 12-line template by hand:
///
///   - `SessionManager::build_initial_session_state` (writes the
///     snapshot only — caller serialises to JSON for the retained
///     session_state payload)
///   - `SessionManager::usage_recompute` (writes the snapshot AND
///     broadcasts a `ChunkEvent::ContextUsage`)
///   - `SessionTask` resume-context initial push (broadcasts a
///     `ChunkEvent::ContextUsage` so the resumed agent lands in the
///     UI with non-empty counters before the first LLM call)
///
/// All three previously called, in order:
///   1. `AgentCore::model_caps(model_name, provider)`
///   2. `AgentCore::max_output_tokens_limit(model_name, provider)`
///   3. `session_config::resolve_effective_context_window(...)`
///   4. `build_context_usage_from_persisted(...)`
///   5. `patch_agent_totals(&mut ctx, core.agent_token_totals())`
///
/// with `model_name = conv.model().unwrap_or("unknown")` and the
/// `last_input` / `last_output` straight from `persisted`. Steps 1–3
/// are pure caps resolution; steps 4–5 already have their own helpers,
/// so this function is the single entry point that ties them together.
///
/// Returns `None` when:
///   - the conversation has no persisted `SessionTokens` yet
///     (`conv.tokens()` is None — fresh session pre-first-LLM)
///   - the model's capabilities are not registered (legacy Runtime
///     without models.dev data)
///
/// Both are legitimate "skip the push" cases — the next live
/// `ChunkEvent::ContextUsage` will fill the gap once the first LLM
/// call completes, so callers MUST treat `None` as "no-op" rather
/// than as an error.
///
/// `emit_session_state` (the status-transition path) deliberately does
/// NOT use this helper: it needs the `live_tokens` override (uses
/// `history.token_count()` over `persisted.last_input` to avoid showing
/// a stale PRE-restart value after cold-start resume, incident
/// 2026-09-06) and the cached `sections` merge for the input-box
/// breakdown popover. Folding them in here would force 3 `Option` flags
/// onto the signature for one caller — net negative readability.
pub(crate) fn build_persisted_ctx_usage(
    core: &crate::middleware::domain::agent::agent_core::AgentCore,
    conv: &crate::middleware::domain::conversation::ConversationSession,
) -> Option<acowork_core::protocol::ContextUsageInfo> {
    let persisted = conv.tokens()?;
    build_persisted_ctx_usage_from(
        core,
        &persisted,
        conv.model().as_deref(),
        conv.provider().as_deref(),
        conv.context_window(),
        conv.llm_call_counter(),
        conv.perf().as_ref(),
    )
}

/// The same build from the pieces a session's persisted meta row already
/// carries — the shape a NON-RESIDENT session has. `GET /sessions/{sid}` uses
/// it for a chat/worker host that this process does not hold open (after a
/// restart, before the next turn): the snapshot map has no entry to read, and
/// answering `live_state: null` left the composer ring at 0 forever.
///
/// Same caps-resolution + cumulative-patch sequence as the live path, so a
/// cold-read number and a resumed session's number cannot disagree.
pub(crate) fn build_persisted_ctx_usage_from(
    core: &crate::middleware::domain::agent::agent_core::AgentCore,
    persisted: &crate::middleware::domain::conversation::SessionTokens,
    model: Option<&str>,
    provider: Option<&str>,
    context_window: Option<u64>,
    llm_call_counter: Option<u32>,
    perf: Option<&crate::middleware::domain::conversation::SessionPerf>,
) -> Option<acowork_core::protocol::ContextUsageInfo> {
    let model_name = model.unwrap_or("unknown");
    // The session's provider names WHICH provider's row to read: the same
    // model id can be served by several providers with different windows.
    let caps = core.model_caps(model_name, provider)?;
    let max_output = core.max_output_tokens_limit(model_name, provider);
    let resolved = crate::middleware::domain::agent::session_config::resolve_effective_context_window(
        context_window,
        core.context_window_override,
        core.manifest_context_window,
        Some(&caps),
    );
    let mut ctx = build_context_usage_from_persisted(
        &caps,
        persisted.last_input,
        persisted.last_output,
        max_output,
        Some(resolved),
        Some(persisted),
        llm_call_counter,
        perf,
    );
    patch_agent_totals(&mut ctx, core.agent_token_totals());
    Some(ctx)
}

/// Patch session-level cumulative fields on a [`ContextUsageInfo`].
///
/// ADR-066 §2 commits to a strict split between per-turn (filled by
/// [`compute_context_usage`] from a fresh `UsageInfo`) and cumulative
/// (filled here from a [`SessionTokens`] snapshot).  All three call
/// sites that build a `ContextUsageInfo` for push delivery now go
/// through this helper, which guarantees:
///
///   - `total_input_tokens` / `total_output_tokens` come from
///     `tokens.total_input` / `tokens.total_output` (saturating sums).
///   - `total_cache_read_tokens` / `total_cache_write_tokens` come
///     from the matching cumulative cache fields.
///
/// Centralising the patch prevents the original ADR-066 P0 bug
/// (`total_cache_read_tokens` left at `None` because the caller
/// forgot to copy it from `SessionTokens` after `accumulate_llm_usage`)
/// from recurring in any of the three push sites in `loop_context.rs`.
pub fn patch_session_totals(
    info: &mut acowork_core::protocol::ContextUsageInfo,
    tokens: &crate::middleware::domain::conversation::SessionTokens,
) {
    info.total_input_tokens = Some(tokens.total_input);
    info.total_output_tokens = Some(tokens.total_output);
    info.total_cache_read_tokens = Some(tokens.total_cache_read);
    info.total_cache_write_tokens = Some(tokens.total_cache_write);
}

/// Patch the session-level speed / latency averages onto a
/// [`ContextUsageInfo`].
///
/// Same centralised-patcher policy as [`patch_session_totals`]: the five
/// `ContextUsageInfo` push sites (one per LLM response, plus the
/// resume / compaction / config-change pushes) must not each decide how to
/// source the averages, or a resumed session starts showing "—" for a
/// session whose live panel had a number.
pub fn patch_perf(
    info: &mut acowork_core::protocol::ContextUsageInfo,
    perf: Option<&crate::middleware::domain::conversation::SessionPerf>,
) {
    let Some(perf) = perf else {
        return;
    };
    info.avg_tps = perf.avg_tps();
    info.avg_ttft_ms = perf.avg_ttft_ms();
}

/// Patch agent-scoped cumulative fields on a [`ContextUsageInfo`].
///
/// Mirror of [`patch_session_totals`] for the ADR-028 / ADR-066 agent
/// counters that live on `AgentCore` (AtomicU64), not on the per-session
/// `SessionTokens`. Every call site that builds a `ContextUsageInfo`
/// from a non-LLM path (`emit_session_state`, resume snapshot, initial
/// session-state push, etc.) MUST invoke this after constructing the
/// per-turn + session-cumulative figures — otherwise the resulting
/// push drops the four `agent_total_*` fields, the frontend's
/// `mergeContextUsage` wipes them to `None`, and the Agent Status
/// panel's "累计输入 Token" row flickers between the live value
/// (from the LLM-call `ContextUsage` push) and the stale fallback
/// (`agentStore.agents[id].agentTokenTotals`, refreshed only on
/// session-list fetch) every time `session_state` is re-emitted.
///
/// The four-tuple mirrors `AgentCore::agent_token_totals()`:
/// `(input, output, cache_read, cache_write)`.
pub fn patch_agent_totals(
    info: &mut acowork_core::protocol::ContextUsageInfo,
    agent_totals: (u64, u64, u64, u64),
) {
    info.agent_total_input_tokens = Some(agent_totals.0);
    info.agent_total_output_tokens = Some(agent_totals.1);
    info.agent_total_cache_read_tokens = Some(agent_totals.2);
    info.agent_total_cache_write_tokens = Some(agent_totals.3);
}

