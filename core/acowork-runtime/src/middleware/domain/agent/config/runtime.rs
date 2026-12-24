//! Per-agent runtime config (`agent_config.json`) — knobs, chat router,
//! session defaults, and manifest seeding.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Per-agent configuration persisted to workspace/config/agent_config.json.
///
/// On first start, defaults are generated from manifest.toml and AgentHelloResult.
/// User modifications via the Desktop App are persisted here by the Runtime
/// when Gateway pushes a RuntimeConfigUpdate.
///
/// MCP server configurations are stored separately in agent_mcp.json
/// (see `load_agent_mcp_config` / `save_agent_mcp_config`) per the
/// `agent_*.json` naming convention for per-agent config snapshots.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AgentConfig {
    // ── Identity (owned by the instance, not by the package) ──────────
    /// The instance's **name** — the one name this agent has.
    ///
    /// This is the only name a human ever sees for this instance, and the
    /// only name the agent is told about itself (`{{agent_name}}` in the
    /// system prompt, the memory identity node, group-chat attribution).
    /// One value, one writer (this file), so "what the human calls me" and
    /// "what I call myself" cannot diverge.
    ///
    /// `None` means **not materialized yet**: the instance has never
    /// booted, so there is no user choice to record. The Runtime
    /// materializes it from the package name on first start
    /// (`startup::session_init`), and after that nothing but an explicit
    /// rename writes it — an upgrade does not, because this file lives in
    /// `workspace/` and the package cannot reach it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    /// User-picked avatar: a packaged image path relative to the instance
    /// dir (`"assets/avatar-02.png"`). Takes priority over
    /// [`Self::builtin_avatar`]... except the two are mutually exclusive
    /// on write, so at most one is ever set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,

    /// User-picked builtin avatar icon id (e.g. `"icon-05"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builtin_avatar: Option<String>,

    /// Max output tokens per request (None = use global default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,

    /// Max LLM iterations per run (None = use global default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_iterations: Option<u32>,

    /// LLM sampling temperature (0.0 = deterministic, 2.0 = max creative).
    ///
    /// Resolution chain at runtime (Layer 1 = highest priority):
    /// 1. **this field** — user's agent-level setting (set via Agent Setup panel)
    /// 2. `manifest.llm.temperature` — package author default (shipped with agent)
    /// 3. `crate::model::config::DEFAULT_TEMPERATURE` — hardcoded final fallback (0.3)
    ///
    /// `None` means "I don't have an opinion" — fall through to the next level.
    /// The user can clear this value in the UI to revert to the manifest default
    /// (analogous to how `avatar` reverts when cleared).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,

    /// Per-agent context window size limit in tokens.
    ///
    /// Resolution chain at runtime (Layer 1 = highest priority):
    /// 1. **this field** — user's agent-level setting (set via Agent Setup panel)
    /// 2. `manifest.llm.context_window` — package author default
    /// 3. `crate::model::config::DEFAULT_CONTEXT_WINDOW` — hardcoded final fallback (200K)
    ///
    /// `None` means "I don't have an opinion" — fall through to the next level.
    /// `Some(0)` is invalid under ADR-074 §6 (the old "no limit" sentinel is
    /// abolished) — the resolution chain skips this layer. Existing `0` in a
    /// config file is tolerated on load (not repaired, see ADR-074 §9) but
    /// never treated as an effective value.
    /// The user can clear this value in the UI to revert to the manifest default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,

    /// System prompt override (None = use manifest-compiled prompt).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt_override: Option<String>,

    /// Shell command approval threshold ("low" | "medium" | "high" | "auto_approve"; legacy "never" accepted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_approval_threshold: Option<String>,

    /// Maximum number of conversation sessions to keep on disk.
    /// When exceeded at session creation, the oldest sessions are archived.
    /// None = use system default (1000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_sessions: Option<usize>,

    /// Approval timeout in seconds for loop approval. None = use system default (300).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_timeout_secs: Option<u64>,

    /// ADR-061 compression ratio target, used when retention is planned
    /// (§19.2): levels 1-4 must remove at least this share of the history,
    /// level 5 is the fit-the-budget floor and is exempt. `None` →
    /// `compression_constants::MIN_COMPRESSION_RATIO` (0.90).
    ///
    /// Not to be confused with `CONTEXT_COMPACT_PERCENT` (90%), which is the
    /// trigger that fires compaction at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compression_ratio_threshold: Option<f64>,

    // ADR-101: the distiller schedule and the episodic-decay policy belong to
    // the memory service (its own `consolidation.json` is the write target), so
    // the ten `distiller_*` / `memory_forgetting_*` fields that used to sit here
    // are gone. `agent_config.json` files written before the move still parse —
    // serde drops the unknown keys and the next save rewrites the file clean.

    // ── Per-agent NEW-session defaults (ADR-110) ──────────────────────
    //
    // These three fields are a **seed, not an override**. A session's own
    // (model, provider, reasoning_effort) still lives in the session's
    // meta/JSONL and is still the only thing an in-flight session reads
    // (ADR-012 — "model selection is per-session"). What the fields below
    // decide is what the NEXT session starts with, replacing the pre-ADR-110
    // "inherit whatever the last session happened to use" rule.
    //
    // Resolution chain at creation time (only for a session that has no
    // value of its own yet — see `SessionManager::build_initial_session_state`):
    //   model/provider      default_model(+default_provider) -> last-active
    //                       session's pair -> first global provider entry
    //   reasoning_effort    session meta -> default_reasoning_effort ->
    //                       model capability default -> Auto -> None
    /// Default model for a **new** session. `None` = no opinion — a new
    /// session inherits the most recently active session's model (the
    /// pre-ADR-110 behaviour). The value is a model id as it appears in the
    /// provider list (`ModelInfo::id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,

    /// Provider that serves [`Self::default_model`]. `None` = resolve the
    /// first provider in the global inventory that exposes the model. Kept
    /// as its own field (not folded into `default_model` as `provider::model`)
    /// because the Setup panel's dropdown is the (provider, model) pair the
    /// composer's model menu selects — the same id can be served by two
    /// configured providers, and the pair is what makes the choice
    /// unambiguous.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_provider: Option<String>,

    /// Default reasoning effort for a **new** session, in the same spellings
    /// the composer offers (`auto` / `off` / `minimal` / `low` / `medium` /
    /// `high` / `xhigh` / `max` — see `ReasoningEffort::from_str_loose`).
    /// `None` = no opinion — fall through to the model's capability default
    /// (then Auto for a reasoning-capable model, then "no control" for a
    /// model that cannot reason). An unparsable value is treated as `None`
    /// rather than rejected, matching how a per-session value is read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<String>,

    /// Per-agent LLM session language override (e.g. `"zh-CN"`, `"en"`).
    ///
    /// When `Some(_)`, this value replaces `UserProfile.language` in the
    /// identity-context text block handed to the LLM (see
    /// `SessionManager::format_user_profile_context`), so the agent
    /// answers in the user's chosen language *for this agent only* —
    /// independent of the global UI language set in
    /// `Settings → Profile`. `None` = fall through to
    /// `UserProfile.language` (the existing default behaviour).
    ///
    /// This only affects the language hint baked into the system prompt;
    /// it does NOT change the desktop UI language (i18n stays bound to
    /// `UserProfile.language`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_language: Option<String>,

    // ── Global-search retrieval config (ADR-095) ─────────────────────
    //
    // Layer 1 of the search retrieval policy chain, same convention as the
    // distiller/forgetting fields above. `None` (the default, and what every
    // pre-ADR-095 `agent_config.json` contains) means "use the ADR-specified
    // starting points", which are today's production behaviour for
    // conversation and the `memory_recall` 4:1 tendency for memory. The
    // analyzer is inert unless `analyzer_mode` is set — shipping this code
    // must not change retrieval (ADR-095 D6 / §7 rollback).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<crate::middleware::domain::search::policy::SearchPolicyConfig>,

    // ── Chat Router (ADR-099 / design 29) ────────────────────────────
    //
    // Layer 1 of the router config chain; `None` = the ADR-099 defaults
    // (enabled, compact model, 60 s timeout, 8,000-token history window,
    // 10 candidates). Every field is optional so an existing
    // `agent_config.json` keeps working untouched, and tests can switch
    // the router off without touching a code path.
    /// Chat Router tuning knobs. `None` = design defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_router: Option<ChatRouterConfig>,

    /// ADR-135 D17–D24 chat / execute normalization gate.
    ///
    /// `None` / `false` = today's behaviour (chat router, execution blocks).
    /// Only when `true` does a chat turn become an ordinary session turn on
    /// the package's `subagents/chat/` agent. Default is **off** so a running
    /// agent is byte-identical until the switch is flipped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_agent: Option<ChatAgentConfig>,
}

/// ADR-135 §9 chat agent gate (`agent_config.json` → `chat_agent`).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct ChatAgentConfig {
    /// Master switch. `None` = **disabled** (the ADR-135 rollout default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// Chat Router configuration (ADR-099 / design 29).
///
/// Model resolution chain: `model` when set, otherwise the session's current
/// model; the session's model again as the first fallback when `model` is
/// pinned, then the user's `default_fallback_models` chain as the last resort
/// (capped at 3 candidates). `enabled = false` is the kill switch: a Chat message is
/// routed by the deterministic rule of ADR-098 §6.1 (registry key → mapped
/// session → create-on-miss) inline on the inbound task, never queued, which
/// is what the E2E suites rely on. It is not byte-identical to that era:
/// T3 (config-conflict rotation) is retired by ADR-099 D3, so an incoming
/// `session_config` now updates the mapped session — effective from its next
/// turn — instead of forcing a new one.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ChatRouterConfig {
    /// Master switch. `None` = enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Explicit router model id. `None` = compact model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Explicit router provider. `None` = whichever provider serves `model`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Router call timeout in ms. `None` = 60,000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Output ceiling for one router turn. `None` = 8,192.
    ///
    /// This bounds the *generated* side, and it is the one knob a router turn
    /// needs that the answering agent's own `[config].max_output_tokens` does
    /// not supply: the router may run a different (cheaper, faster) model than
    /// the execution session, so inheriting the agent's number would be wrong
    /// exactly when the two models differ.
    ///
    /// Why it exists at all: `exec_session_create` is the only act that asks the
    /// model for long-form output — a self-contained brief for a session that starts with
    /// no history. The original hardcoded 2,048 was hit exactly by a brief that
    /// ran long, the response was truncated mid-tool-call, and the turn fell
    /// back to a plain chat reply: the user got an "answer" and no session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    /// Token budget for the chat history projected into the router
    /// context (`Block B`). `None` = 8,000.
    ///
    /// This is the window's *primary* trimming criterion: what the router
    /// may read back is bounded by how much context it costs, not by a
    /// count of rows. A fixed row count treats one-word acknowledgements
    /// and 2 KB incident reports as the same amount of context, so it is
    /// simultaneously too generous for chatty transcripts and too tight
    /// for dense ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_max_tokens: Option<usize>,
    /// Row ceiling for the history window. `None` = the projection's own
    /// page-derived ceiling (the Gateway serves at most one page, so the
    /// window can never exceed it anyway).
    ///
    /// Deprecated as a *sizing* knob: [`Self::history_max_tokens`] is what
    /// decides how much history the router reads. The field survives for
    /// hand-edited configs that want a hard cap on rows (e.g. to keep the
    /// per-turn Gateway read small) and is deliberately not on the
    /// `PUT /agents/{id}/config` wire — no UI surface sets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_window: Option<usize>,
    /// Maximum candidates shown to the router. `None` = 10.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_candidates: Option<usize>,
}

impl ChatRouterConfig {
    pub const DEFAULT_TIMEOUT_MS: u64 = 60_000;
    /// Worst-case context the router turn may project as history. Matches
    /// the pre-token-budget design's *upper* bound (32 rows × the 2 KB
    /// per-row cap is ~18k tokens) while being a hard, single number.
    ///
    /// It also sits just under the transport ceiling: the Gateway serves at
    /// most 32 KiB per history page (`intent_api.rs::MAX_BYTES`), which at
    /// the default 3.5 chars/token ratio is ≈ 9.1k tokens — a larger budget
    /// could not be filled from one page anyway.
    pub const DEFAULT_HISTORY_MAX_TOKENS: usize = 8_000;
    pub const DEFAULT_MAX_CANDIDATES: usize = 10;
    /// Output ceiling for one router turn, used when the config says nothing.
    ///
    /// Sized for `exec_session_create`: the brief is the only long-form output a router
    /// turn produces, and it has to fit *inside* the same budget as the tool
    /// call's JSON envelope. 8,192 matches the `max_output_tokens` the shipped
    /// agent manifests allow their own execution sessions, so the router is no
    /// longer the narrowest pipe in the agent.
    pub const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 8_192;
    /// Floor: below this an `exec_session_create` brief cannot be written at all, so a
    /// hand-edited config cannot silently reintroduce the truncation bug.
    pub const MIN_MAX_OUTPUT_TOKENS: u32 = 1_024;
    /// Ceiling: keeps one router turn affordable regardless of the config.
    pub const MAX_MAX_OUTPUT_TOKENS: u32 = 32_768;

    /// Master switch, defaulting to on.
    pub fn is_enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }

    /// Clamped call timeout; a zero / absurd value must never disable the
    /// router by making every call time out instantly. The ceiling stays
    /// strictly below `provider_request_timeout_ms` (default 600s,
    /// `timeouts` in runtime.toml) so a slow provider surfaces as a
    /// provider error — the router's own deadline firing first would erase
    /// that distinction.
    pub fn timeout_ms(&self) -> u64 {
        self.timeout_ms
            .unwrap_or(Self::DEFAULT_TIMEOUT_MS)
            .clamp(1_000, 300_000)
    }

    /// Clamped output ceiling for one router turn. The lower bound keeps an
    /// `exec_session_create` brief writable; the upper bound keeps a single turn
    /// affordable no matter what a hand-edited config says.
    pub fn max_output_tokens(&self) -> u32 {
        self.max_output_tokens
            .unwrap_or(Self::DEFAULT_MAX_OUTPUT_TOKENS)
            .clamp(
                Self::MIN_MAX_OUTPUT_TOKENS,
                Self::MAX_MAX_OUTPUT_TOKENS,
            )
    }

    /// Clamped history token budget. The lower bound keeps enough context
    /// for a follow-up to be recognisable; the upper bound keeps one router
    /// turn affordable regardless of what a hand-edited config says.
    pub fn history_max_tokens(&self) -> usize {
        self.history_max_tokens
            .unwrap_or(Self::DEFAULT_HISTORY_MAX_TOKENS)
            .clamp(1_000, 64_000)
    }

    /// Optional row ceiling for the window (`None` = no opinion — the
    /// projection caps at what one Gateway page can hold). See
    /// [`Self::history_window`].
    pub fn history_rows(&self) -> Option<usize> {
        self.history_window.map(|rows| rows.clamp(1, 500))
    }

    /// Clamped candidate count.
    pub fn max_candidates(&self) -> usize {
        self.max_candidates
            .unwrap_or(Self::DEFAULT_MAX_CANDIDATES)
            .clamp(1, 50)
    }
}

// ADR-094 note: there is no `skills_auto_load` field on
// `AgentConfig` any more. The Progressive/Manual mode decision
// is driven entirely by `agent_tools.json::load_skill.enabled`
// — see `cli::resolve_skill_mode` for the priority chain.

impl AgentConfig {
    /// Effective Chat Router config: the stored block or the design defaults.
    pub fn chat_router_config(&self) -> ChatRouterConfig {
        self.chat_router.clone().unwrap_or_default()
    }

    /// ADR-135: whether a chat turn is handled by the chat agent (a normal
    /// session) instead of the chat router. On since 2026-12-25 — the switch
    /// stays so one agent can opt back into the router while it is retired.
    pub fn chat_agent_enabled(&self) -> bool {
        self.chat_agent.and_then(|c| c.enabled).unwrap_or(true)
    }
}

/// Filename for per-agent config in the workspace config directory.
const AGENT_CONFIG_FILE: &str = "agent_config.json";

/// Build the path to the agent config file.
fn config_path(work_dir: &Path) -> PathBuf {
    work_dir.join("config").join(AGENT_CONFIG_FILE)
}

/// Load per-agent config from workspace/config/agent_config.json.
///
/// Returns `None` if the file does not exist (first start).
/// Returns an error if the file exists but cannot be read or parsed.
pub fn load_agent_config(work_dir: &Path) -> Result<Option<AgentConfig>, String> {
    let path = config_path(work_dir);
    if !path.exists() {
        return Ok(None);
    }

    let raw = std::fs::read_to_string(&path)
        .map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;

    let cfg: AgentConfig = serde_json::from_str(&raw)
        .map_err(|e| format!("Failed to parse {}: {}", path.display(), e))?;

    tracing::info!(
        work_dir = %work_dir.display(),
        "Loaded agent config from workspace"
    );

    Ok(Some(cfg))
}

/// Save per-agent config to workspace/config/agent_config.json.
///
/// Uses atomic write-tmp-rename to prevent corruption on crash.
pub fn save_agent_config(work_dir: &Path, cfg: &AgentConfig) -> Result<(), String> {
    let config_dir = work_dir.join("config");
    std::fs::create_dir_all(&config_dir).map_err(|e| {
        format!(
            "Failed to create config dir {}: {}",
            config_dir.display(),
            e
        )
    })?;

    let path = config_path(work_dir);
    let tmp_path = path.with_extension("tmp");

    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("Failed to serialize agent config: {}", e))?;

    std::fs::write(&tmp_path, &json)
        .map_err(|e| format!("Failed to write {}: {}", tmp_path.display(), e))?;

    std::fs::rename(&tmp_path, &path).map_err(|e| {
        format!(
            "Failed to rename {} -> {}: {}",
            tmp_path.display(),
            path.display(),
            e
        )
    })?;

    tracing::info!(
        work_dir = %work_dir.display(),
        "Saved agent config to workspace"
    );

    Ok(())
}

/// Read-modify-write `agent_config.json` — the way to change it.
///
/// This owns the two ways a writer can destroy fields it never meant to touch:
///
/// - **lost update** — a snapshot taken before someone else's write, written
///   back afterwards, silently reverting their field;
/// - **the worse one** — a *failed* read treated as "no config" and written
///   back as defaults, i.e. the user's whole config replaced by a blank one.
///
/// Both doors (the `avatar-config` route and the identity use case, ADR-111
/// "one field, one writer") change the config through here, so both treat an
/// unreadable file the same way: report it, change nothing. `mutate` runs
/// *before* the write, which is also what keeps a rejected value from
/// reaching the disk.
///
/// `mutate`'s error is the caller's own type; the read/serialize failures are
/// converted into it through `From<String>` (for the identity use case:
/// `IdentityError::Persist`).
pub fn update_agent_config<T, E>(
    work_dir: &Path,
    mutate: impl FnOnce(&mut AgentConfig) -> Result<T, E>,
) -> Result<T, E>
where
    E: From<String>,
{
    let mut cfg = load_agent_config(work_dir)?.unwrap_or_default();
    let out = mutate(&mut cfg)?;
    save_agent_config(work_dir, &cfg)?;
    Ok(out)
}

// ── Per-agent NEW-session defaults (ADR-110) ───────────────────────────

/// The per-agent defaults a **new** session is initialised from (ADR-110).
///
/// A derived value object, deliberately **not** a second store: it is
/// computed from [`AgentConfig`] where it is needed and never cached.
///
/// Why not cache it next to the other per-agent overrides
/// ([`crate::middleware::domain::agent::session::session_manager::RuntimeConfigOverrides`])?
/// That cache exists to hot-reload *running* sessions and is
/// "`Some` replaces, `None` preserves" by design — it cannot express
/// "cleared". A default that the user removed in the Setup panel would
/// therefore keep seeding new sessions until the process restarted. The
/// only consumer here is session creation, a user-triggered event that
/// already pays a read of this same file (`SessionManager::
/// create_frontend_session` reads it for `max_sessions`), so reading it
/// fresh is both cheaper than the bug and simpler than a tri-state cache.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentSessionDefaults {
    /// Model a new session starts on. `None` = inherit the last-active one.
    pub model: Option<String>,
    /// Provider for [`Self::model`]. `None` = resolve from the inventory.
    pub provider: Option<String>,
    /// Reasoning effort a new session starts on. `None` = model capability
    /// default.
    pub reasoning_effort: Option<String>,
}

impl AgentSessionDefaults {
    /// Project the three persisted fields out of an [`AgentConfig`].
    ///
    /// Empty strings are normalised to `None`: the Setup panel clears a
    /// dropdown by writing `null`, but a hand-edited or legacy file can carry
    /// `""` and "the empty model" is not a model.
    pub fn from_agent_config(cfg: &AgentConfig) -> Self {
        let norm = |v: &Option<String>| {
            v.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        Self {
            model: norm(&cfg.default_model),
            provider: norm(&cfg.default_provider),
            reasoning_effort: norm(&cfg.default_reasoning_effort),
        }
    }

    /// Load the defaults from `{work_dir}/config/agent_config.json`.
    ///
    /// Never fails: a missing file (fresh install), an empty `work_dir`
    /// (standalone/tests) and an unreadable or corrupt file all degrade to
    /// "no opinion", which is exactly the pre-ADR-110 behaviour. A corrupt
    /// file must not be able to block session creation — the same reason
    /// `create_frontend_session` reads it with `unwrap_or_default`.
    pub fn load(work_dir: &Path) -> Self {
        if work_dir.as_os_str().is_empty() {
            return Self::default();
        }
        match load_agent_config(work_dir) {
            Ok(Some(cfg)) => Self::from_agent_config(&cfg),
            Ok(None) => Self::default(),
            Err(e) => {
                tracing::warn!(
                    work_dir = %work_dir.display(),
                    error = %e,
                    "agent session defaults: unreadable agent_config.json, using no defaults"
                );
                Self::default()
            }
        }
    }
}

// ── Manifest → agent_config.json seeding (ADR-104) ─────────────────────

impl AgentConfig {
    /// Apply a manifest's declared defaults to every field this file owns.
    ///
    /// **The only place a manifest value enters `agent_config.json`.** The
    /// manifest is a *seed*, not a second source of truth: a field the file
    /// already sets is never touched, so the user's choice always wins and
    /// this function is idempotent (calling it twice changes nothing the
    /// second time).
    ///
    /// Returns `true` when at least one field was filled, i.e. the caller
    /// should persist.
    pub fn seed_from_manifest(
        &mut self,
        defaults: &acowork_core::manifest::ManifestConfigDefaults,
    ) -> bool {
        let mut changed = false;
        fill_if_empty(&mut self.temperature, defaults.temperature, &mut changed);
        fill_if_empty(
            &mut self.context_window,
            defaults.context_window,
            &mut changed,
        );
        fill_if_empty(
            &mut self.max_output_tokens,
            defaults.max_output_tokens,
            &mut changed,
        );
        fill_if_empty(
            &mut self.max_iterations,
            defaults.max_iterations,
            &mut changed,
        );
        fill_if_empty(
            &mut self.compression_ratio_threshold,
            defaults.compression_ratio_threshold,
            &mut changed,
        );
        changed
    }
}

/// The "manifest never overwrites a user value" invariant, in one place.
fn fill_if_empty<T: Copy>(slot: &mut Option<T>, value: Option<T>, changed: &mut bool) {
    if slot.is_none()
        && let Some(v) = value
    {
        *slot = Some(v);
        *changed = true;
    }
}

/// Load `agent_config.json`, seed it from the manifest, persist when the
/// seed changed anything. Mirrors `seed_agent_config_from_manifest` for
/// call sites that do not already hold a loaded config (install, package
/// upgrade). The startup path calls [`AgentConfig::seed_from_manifest`]
/// directly because it also resolves the non-manifest fallbacks.
pub fn seed_agent_config_from_manifest(
    work_dir: &Path,
    manifest: &acowork_core::manifest::AgentManifest,
) -> Result<bool, String> {
    let defaults = manifest.config_defaults();
    if defaults.is_empty() {
        return Ok(false);
    }
    let mut cfg = load_agent_config(work_dir)?.unwrap_or_default();
    if !cfg.seed_from_manifest(&defaults) {
        return Ok(false);
    }
    save_agent_config(work_dir, &cfg)?;
    tracing::info!(
        work_dir = %work_dir.display(),
        "Seeded agent_config.json from manifest [config]"
    );
    Ok(true)
}
#[cfg(test)]
mod agent_session_defaults_tests {
    use super::*;

    #[test]
    fn projects_the_three_fields_and_normalises_empties() {
        let cfg = AgentConfig {
            default_model: Some("claude-sonnet-4".into()),
            default_provider: Some("anthropic".into()),
            default_reasoning_effort: Some("high".into()),
            temperature: Some(0.5),
            ..Default::default()
        };
        let d = AgentSessionDefaults::from_agent_config(&cfg);
        assert_eq!(d.model.as_deref(), Some("claude-sonnet-4"));
        assert_eq!(d.provider.as_deref(), Some("anthropic"));
        assert_eq!(d.reasoning_effort.as_deref(), Some("high"));
        assert!(d.model.is_some());
    }

    #[test]
    fn empty_strings_are_no_opinion() {
        let cfg = AgentConfig {
            default_model: Some("   ".into()),
            default_provider: Some(String::new()),
            default_reasoning_effort: Some(String::new()),
            ..Default::default()
        };
        assert_eq!(AgentSessionDefaults::from_agent_config(&cfg), AgentSessionDefaults::default());
    }

    #[test]
    fn load_is_total_for_missing_file_and_empty_work_dir() {
        // Empty work dir (standalone/tests) short-circuits before any fs call.
        assert_eq!(
            AgentSessionDefaults::load(Path::new("")),
            AgentSessionDefaults::default()
        );
        // A directory with no config/agent_config.json is "no opinion".
        let dir = std::env::temp_dir().join(format!("acw-defaults-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(AgentSessionDefaults::load(&dir), AgentSessionDefaults::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_reads_persisted_config_and_survives_a_corrupt_file() {
        let dir = std::env::temp_dir().join(format!("acw-defaults-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("config")).unwrap();
        let cfg = AgentConfig {
            default_model: Some("model-x".into()),
            default_provider: Some("provider-y".into()),
            default_reasoning_effort: Some("low".into()),
            ..Default::default()
        };
        save_agent_config(&dir, &cfg).unwrap();
        let loaded = AgentSessionDefaults::load(&dir);
        assert_eq!(loaded.model.as_deref(), Some("model-x"));
        assert_eq!(loaded.provider.as_deref(), Some("provider-y"));
        assert_eq!(loaded.reasoning_effort.as_deref(), Some("low"));

        std::fs::write(dir.join("config").join(AGENT_CONFIG_FILE), "{not json").unwrap();
        assert_eq!(AgentSessionDefaults::load(&dir), AgentSessionDefaults::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
