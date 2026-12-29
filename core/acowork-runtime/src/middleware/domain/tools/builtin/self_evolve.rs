//! `self_evolve` — the agent's one tool for changing its own instance state
//! (ADR-124).
//!
//! Seven actions, closed set, one function each:
//!
//! ```text
//! find              { query, kind? }              read  — MCP rows + skill rows
//! rename            { name }                      write — instance_identity::apply_name
//! install_mcp       { name?, spec? }              write — mcp_install_service
//! uninstall_mcp     { name }                      write — agent_mcp.json#local
//! install_skill     { path, name? }               write — {work_dir}/skills/<name>/SKILL.md
//! uninstall_skill   { name }                      write — delete the instance-layer dir
//! install_subagent  { name, path }                write — {work_dir}/subagents/<name>/
//! ```
//!
//! Everything writable lands in the **instance layer** ([`Self::agent_home`]):
//! `config/agent_config.json`, `config/agent_mcp.json`, `skills/`,
//! `subagents/<name>/` (ADR-135 D16). The `.bot` package directory is
//! read-only here — a package upgrade replaces it wholesale (ADR-124 fact 13),
//! so writing there would silently lose the agent's own work.
//!
//! `find` is the only read action and has **no list-all mode**: skills are
//! already in the system prompt (Progressive summary) and the tool list is
//! already in the request, so re-listing them is pure context waste. A blank
//! query is refused rather than answered with everything.
//!
//! Effects take the existing hot-reload path — `UpdateSkillInstructions`
//! through the agent-level dispatch channel, the same one
//! `POST /agents/{id}/prompts/reload` uses. No restart, no change to how
//! sessions are created.
//!
//! No re-implementation: MCP resolution is `usecases::mcp_install_service`,
//! matching is `agent_config::find_matches`, the name write is
//! `usecases::instance_identity::apply_name`, skills are read through the
//! merged two-layer registry. This file only decides *which* pipeline runs and
//! what the model is told about it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use acowork_core::tools::traits::{Tool, ToolResult, ToolSpec};
use async_trait::async_trait;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::middleware::domain::agent::level_config::{SharedAgentCore, SharedDispatchSender};
use crate::middleware::domain::package::subagent_host::SubagentHostManager;
use crate::middleware::domain::agent::config::{self as agent_config, FindKind, FIND_MATCH_LIMIT};
use crate::middleware::domain::dispatch::instance_change::InstanceChangeRef;
use crate::middleware::domain::tools::mcp::mcp_notify::McpNotifyRef;
use crate::middleware::domain::security::self_change;
use crate::middleware::domain::skills::{
    parser::{parse_skill_md, SkillParseError},
    SkillLayers, SkillOrigin,
};
use crate::service::instance_identity::{self, IdentityError, NameApplyOutcome};
use crate::service::mcp_install_service::{
    InstallMcpRequest, InstallMcpSpec, McpInstallError, McpInstallErrorKind, McpInstallService,
};

/// Largest `SKILL.md` this tool will install, in bytes.
///
/// Half the tool-output cap, not all of it: the body is echoed back inside the
/// same result as the metadata, so a file that filled the cap could not be
/// returned verbatim — and "usable this turn" is the whole point of the echo.
/// Skills are prompt text; 16 KB is already an enormous one.
const MAX_SKILL_BYTES: usize = crate::middleware::domain::tools::output::MAX_OUTPUT_BYTES / 2;

// ── Failure shape ────────────────────────────────────────────────────

/// One refused call, in the shape ADR-124 §4.5 asks for: a stable `code` the
/// model can branch on, a `message` a human can read, and a `hint` naming the
/// next step. Never a silent downgrade and never a guess at intent.
#[derive(Debug, Clone, Serialize)]
struct StructuredError {
    code: String,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<String>,
    /// The installer's or server's own last words, when it produced any.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    stderr_tail: Vec<String>,
}

impl StructuredError {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            hint: None,
            stderr_tail: Vec::new(),
        }
    }

    fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// A refusal already classified by the MCP install pipeline, forwarded
    /// as-is: its `kind`/`hint`/`stderr_tail` are the vocabulary S3 defined,
    /// and re-spelling them here would create a second one.
    fn from_install(err: McpInstallError) -> Self {
        Self {
            code: kind_code(err.kind).to_string(),
            message: err.message,
            hint: err.hint,
            stderr_tail: err.stderr_tail,
        }
    }
}

/// The stable `code` of an installer refusal — one name per variant, in S3's
/// own vocabulary.
///
/// Spelled as a `match` rather than round-tripped through `serde_json`, so the
/// list is compiler-checked: a new variant fails the build here instead of
/// silently degrading to a code the model was never told about.
fn kind_code(kind: McpInstallErrorKind) -> &'static str {
    match kind {
        McpInstallErrorKind::MissingInput => "missing_input",
        McpInstallErrorKind::UnknownServer => "unknown_server",
        McpInstallErrorKind::InterpreterRejected => "interpreter_rejected",
        McpInstallErrorKind::VerificationFailed => "verification_failed",
        McpInstallErrorKind::ConfigUnavailable => "config_unavailable",
    }
}

// ── The tool ─────────────────────────────────────────────────────────

/// `self_evolve` — see the module docs for the action set.
pub struct SelfEvolveTool {
    /// Instance id, for the agent-level dispatch log lines.
    agent_id: String,
    /// The agent home (Runtime `work_dir`), never a session's project dir.
    /// Every path this tool writes is relative to it.
    agent_home: PathBuf,
    /// The `.bot` package root — read-only here, used to resolve the package
    /// skill layer.
    package_dir: PathBuf,
    /// MCP config-change signal; wakes the main loop's reconnect.
    mcp_notifier: McpNotifyRef,
    /// Instance-state change signal; wakes the main loop's retained-config
    /// re-publish, which is how the Desktop panel learns a skill was installed
    /// without a remount (ADR-124 §6).
    instance_changes: InstanceChangeRef,
    /// Agent-level dispatch channel (the one `dispatch_agent_level_config`
    /// uses), so a skill install takes effect this turn.
    dispatch: SharedDispatchSender,
    /// Late-bind `AgentCore` slot, so a rename also reaches the live
    /// `{{agent_name}}` (ADR-111: one field, one writer).
    core_slot: SharedAgentCore,
    /// ADR-135 D16: refresh the in-process subagent registry after install.
    subagent_host: Option<Arc<Mutex<SubagentHostManager>>>,
    /// ADR-134 §5.8: what an MCP catalogue entry is resolved with before it is
    /// dialled — the Node-injected machine credential and this Runtime's path
    /// to the Gateway. Forwarded to [`McpInstallService`] so its probe dials a
    /// Gateway-hosted entry the same way the connect funnel does.
    node_token: Option<String>,
    gateway_http_base: Option<String>,
}

/// Everything `self_evolve` needs from the runtime that is not a plain path:
/// the three hot-reload endpoints — the MCP reconnect signal, the instance-state
/// signal (retained config re-publish, so the Desktop panel refreshes) — and the
/// agent-level dispatch channel (ADR-124 D9).
///
/// One struct rather than five more parameters on `all_builtin_tools`, so the
/// registry facade stays readable — the same shape as `IntentSendConfig`.
pub struct SelfEvolveDeps {
    /// Instance id, for the agent-level dispatch log lines.
    pub agent_id: String,
    /// MCP config-change signal; wakes the main loop's reconnect.
    pub notifier: McpNotifyRef,
    /// Instance-state change signal; wakes the main loop's re-publish of the
    /// retained config snapshot the Desktop panels subscribe to.
    pub changes: InstanceChangeRef,
    /// Agent-level dispatch channel (the one `dispatch_agent_level_config`
    /// uses), so a skill install takes effect this turn.
    pub dispatch: SharedDispatchSender,
    /// Late-bind `AgentCore` slot, so a rename also reaches the live
    /// `{{agent_name}}` (ADR-111: one field, one writer).
    pub core_slot: SharedAgentCore,
    /// ADR-135 D16: optional host manager for live catalog refresh.
    pub subagent_host: Option<Arc<Mutex<SubagentHostManager>>>,
    /// Node-injected machine credential (`--mqtt-password`), `None` standalone.
    /// Only [`SelfEvolveTool`]'s MCP probe needs it (ADR-134 §5.8).
    pub node_token: Option<String>,
    /// How this Runtime reaches the Gateway (`--gateway-http-base`).
    pub gateway_http_base: Option<String>,
}

impl SelfEvolveTool {
    pub fn new(
        agent_home: impl Into<PathBuf>,
        package_dir: impl Into<PathBuf>,
        deps: SelfEvolveDeps,
    ) -> Self {
        Self {
            agent_id: deps.agent_id,
            agent_home: agent_home.into(),
            package_dir: package_dir.into(),
            mcp_notifier: deps.notifier,
            instance_changes: deps.changes,
            dispatch: deps.dispatch,
            core_slot: deps.core_slot,
            subagent_host: deps.subagent_host,
            node_token: deps.node_token,
            gateway_http_base: deps.gateway_http_base,
        }
    }

    fn spec_value() -> ToolSpec {
        ToolSpec {
            name: self_change::SELF_EVOLVE_TOOL.to_string(),
            description: "Change this agent's own instance state: its name, its MCP \
                servers, its own skills, and instance-layer subagents (ADR-135). \
                One tool, dispatched by 'action'. \
                'find' searches MCP servers and skills by keyword and reports, per \
                hit, whether it is installed, where it came from, whether it is \
                active and whether it can be uninstalled; it takes a required \
                'query' and has no list-everything mode. 'rename' sets the instance \
                name and reports the projection state (not_applicable / projected / \
                pending). 'install_mcp' resolves a server by 'name' from the \
                catalogue or the machine's PATH, or installs an explicit 'spec', \
                then reports the tools the server exposed; failures roll the config \
                back. 'uninstall_mcp' removes an agent-installed server. \
                'install_skill' installs a local 'SKILL.md' file into this agent's \
                own skills layer and returns its instructions so they can be used \
                immediately; reinstalling the same name overwrites it, and \
                overriding a skill the package ships is reported as such. \
                'uninstall_skill' deletes a skill this agent installed. \
                'install_subagent' copies a local agent directory (with \
                manifest.toml) into {work_dir}/subagents/<name>/ so it overrides \
                any package subagent of the same name. Nothing \
                here writes the shipped .bot package, and all writes take effect \
                without a restart."
                .to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": [
                            "find",
                            "rename",
                            "install_mcp",
                            "uninstall_mcp",
                            "install_skill",
                            "uninstall_skill",
                            "install_subagent"
                        ],
                        "description": "Which operation to run"
                    },
                    "query": {
                        "type": "string",
                        "description": "find: keyword to search MCP server names and skill names/descriptions/triggers. Required and non-empty — there is no list-all mode."
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["mcp", "skill"],
                        "description": "find: restrict the search to one kind. Omit to search both."
                    },
                    "name": {
                        "type": "string",
                        "description": "rename: the new instance name. install_mcp: server name to resolve. uninstall_mcp / uninstall_skill: the target to remove. install_skill: the expected skill name — when present it must match the file's frontmatter `name`. install_subagent: addressing name (a-z0-9_-, ≤32)."
                    },
                    "path": {
                        "type": "string",
                        "description": "install_skill: local path to an existing SKILL.md file (UTF-8, at most 16 KB). install_subagent: local directory containing manifest.toml. Relative paths resolve against the agent home."
                    },
                    "spec": {
                        "type": "object",
                        "description": "install_mcp: explicit server definition, used only when 'name' is not a known server. Never carries secrets — a server that needs a key reports `requires_secrets` and the key is configured in the panel.",
                        "properties": {
                            "name": { "type": "string" },
                            "display_name": { "type": "string" },
                            "transport": {
                                "type": "string",
                                "enum": ["stdio", "sse", "http"]
                            },
                            "command": { "type": "string" },
                            "args": {
                                "type": "array",
                                "items": { "type": "string" }
                            },
                            "url": { "type": "string" }
                        }
                    }
                },
                "required": ["action"]
            }),
        }
    }

    fn mcp_service(&self) -> McpInstallService {
        McpInstallService::new(
            &self.agent_home,
            self.mcp_notifier.clone(),
            self.node_token.clone(),
            self.gateway_http_base.clone(),
        )
    }

    fn skill_layers(&self) -> SkillLayers {
        SkillLayers::new(&self.package_dir, &self.agent_home)
    }

    /// Rebuild the Progressive-mode skills summary and push it to every live
    /// session — the same pipeline `load_skill` toggling and
    /// `POST /prompts/reload` use (ADR-124 D9).
    async fn dispatch_skill_instructions(&self) -> bool {
        crate::middleware::domain::agent::level_config::rebuild_and_dispatch_skill_instructions(
            &self.skill_layers(),
            &self.dispatch,
            &self.agent_id,
        )
        .await
    }

    /// A required non-empty string parameter. `hint` names the next step for
    /// this particular action, so three actions can share one refusal shape
    /// without sharing their advice.
    fn require_name(params: &Value, action: &str, hint: &str) -> Result<String, StructuredError> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if name.is_empty() {
            return Err(StructuredError::new(
                "missing_name",
                format!("{action} needs a non-empty 'name'"),
            )
            .hint(hint));
        }
        Ok(name.to_string())
    }

    /// Resolve an input path: absolute as given, relative against the agent
    /// home (that is where the agent's own drafts live).
    fn resolve_input_path(&self, raw: &str) -> PathBuf {
        let path = Path::new(raw);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.agent_home.join(path)
        }
    }

    // ── find (read) ──────────────────────────────────────────────────

    /// Search MCP servers and skills by keyword.
    ///
    /// Wasted context is the failure mode this schema exists to prevent, so a
    /// blank query is an error, not "everything". MCP rows come from the
    /// resolution chain (catalogue + local + recommended, plus one bounded
    /// PATH probe for an exact name); skill rows come from the merged
    /// two-layer registry. No network, no install side effect.
    async fn find(&self, params: &Value) -> Result<Value, StructuredError> {
        let query = params
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if query.is_empty() {
            return Err(StructuredError::new(
                "empty_query",
                "find needs a non-empty 'query'",
            )
            .hint(
                "pass a keyword. Installed skills are already in your system prompt and \
                 your tool list is already in the request, so there is nothing to list here",
            ));
        }

        let kind = match params.get("kind").and_then(Value::as_str).map(str::trim) {
            None | Some("") => None,
            Some("mcp") => Some(FindKind::Mcp),
            Some("skill") => Some(FindKind::Skill),
            Some(other) => {
                return Err(StructuredError::new(
                    "invalid_kind",
                    format!("unknown 'kind' {other:?}"),
                )
                .hint("omit 'kind', or pass \"mcp\" or \"skill\""));
            }
        };

        let mut rows: Vec<Value> = Vec::new();
        let mut truncated = false;

        if kind != Some(FindKind::Skill) {
            let found = self.mcp_service().find(&query, kind).await;
            truncated |= found.truncated;
            rows.extend(found.matches.iter().map(|m| {
                let mut row = serde_json::to_value(m).unwrap_or(Value::Null);
                if let Some(obj) = row.as_object_mut() {
                    obj.insert("kind".to_string(), json!("mcp"));
                }
                row
            }));
        }

        if kind != Some(FindKind::Mcp) {
            rows.extend(self.match_skills(&query));
        }

        // One cap for the whole answer, both kinds included: two sources must
        // not add up to twenty rows.
        truncated |= rows.len() > FIND_MATCH_LIMIT;
        rows.truncate(FIND_MATCH_LIMIT);

        Ok(json!({
            "query": query,
            "matches": rows,
            "truncated": truncated,
        }))
    }

    /// Skill rows for `query`: name / description / trigger match, merged
    /// layers, origin and uninstallability reported per row.
    fn match_skills(&self, query: &str) -> Vec<Value> {
        let needle = query.to_lowercase();
        self.skill_layers()
            .load_or_default()
            .entries()
            .into_iter()
            .filter(|(skill, _)| {
                skill.name.to_lowercase().contains(&needle)
                    || skill.description.to_lowercase().contains(&needle)
                    || skill
                        .triggers
                        .iter()
                        .any(|t| t.to_lowercase().contains(&needle))
            })
            .map(|(skill, origin)| {
                json!({
                    "kind": "skill",
                    "name": skill.name,
                    "description": skill.description,
                    // A skill is only ever present when it resolves; `active`
                    // is an MCP notion and is deliberately absent here.
                    "installed": true,
                    "source": origin,
                    "uninstallable": origin == SkillOrigin::Instance,
                })
            })
            .collect()
    }

    // ── rename (write) ───────────────────────────────────────────────

    /// Rename the instance through the one writer (ADR-111), reporting the
    /// projection state **unchanged and uncollapsed**: `pending` is not a
    /// failure, the fact is already on disk and self-heals on the next
    /// republish.
    async fn rename(&self, params: &Value) -> Result<Value, StructuredError> {
        let name = Self::require_name(params, "rename", "pass the name this agent should adopt")?;

        let outcome = instance_identity::apply_name(
            &self.agent_home,
            &self.core_slot,
            instance_identity::node_projection(),
            &name,
        )
        .await
        .map_err(|e| match e {
            IdentityError::Invalid(message) => StructuredError::new("invalid_name", message).hint(
                "the name is trimmed, must not be empty, must not contain control characters, \
                 and is at most 100 characters",
            ),
            IdentityError::Persist(message) => {
                StructuredError::new("config_unavailable", message)
                    .hint("agent_config.json could not be read or written; nothing changed")
            }
        })?;

        let mut row = json!({
            "name": name,
            "projection": outcome.projection(),
        });
        if let NameApplyOutcome::Pending { reason, attempts } = &outcome {
            // Not an error: the name took effect. The sidebar catches up on
            // the next republish, so say so instead of failing the call.
            row["projection_detail"] = json!(format!(
                "the name is in effect; the sidebar will catch up once the node is reachable \
                 ({attempts} attempts, last reason: {reason})"
            ));
            row["reason"] = json!(reason);
            row["attempts"] = json!(attempts);
        }
        Ok(row)
    }

    // ── install_mcp (write) ──────────────────────────────────────────

    /// Resolve-or-install one MCP server; the resolution tier is reported.
    /// Input validation, the interpreter blacklist and rollback all belong to
    /// the service — including the "neither name nor spec" refusal.
    async fn install_mcp(&self, params: &Value) -> Result<Value, StructuredError> {
        let spec = match params.get("spec") {
            None | Some(Value::Null) => None,
            Some(raw) => Some(serde_json::from_value::<InstallMcpSpec>(raw.clone()).map_err(
                |e| {
                    StructuredError::new(
                        "invalid_spec",
                        format!("'spec' is not a usable MCP definition: {e}"),
                    )
                    .hint(
                        "a spec needs 'command' (stdio) or 'url' (sse/http); secrets are not \
                         accepted here — configure the key in the panel",
                    )
                },
            )?),
        };

        let request = InstallMcpRequest {
            name: params
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_string),
            spec,
        };

        let outcome = self
            .mcp_service()
            .install(request)
            .await
            .map_err(StructuredError::from_install)?;

        Ok(json!({
            "name": outcome.name,
            "resolved_by": outcome.resolved_by,
            "activated": outcome.activated,
            "tools": outcome.tools,
        }))
    }

    // ── uninstall_mcp (write) ────────────────────────────────────────

    /// Remove an agent-installed MCP server: out of `local`, and out of
    /// `active_names` (the name no longer exists for this agent). Catalogue
    /// and package-recommended servers are someone else's resource — refusing
    /// is the honest answer, and "switch it off in the panel" is the way.
    async fn uninstall_mcp(&self, params: &Value) -> Result<Value, StructuredError> {
        let name = Self::require_name(
            params,
            "uninstall_mcp",
            "call find with a keyword to see which servers this agent installed",
        )?;

        let mut cfg = agent_config::load_agent_mcp_config(&self.agent_home)
            .map_err(|e| {
                StructuredError::new(
                    "config_unavailable",
                    format!("agent_mcp.json could not be read: {e}"),
                )
            })?
            .unwrap_or_default();

        if !cfg.local.iter().any(|def| def.name == name) {
            if cfg.is_catalog(&name) {
                return Err(StructuredError::new(
                    "not_uninstallable",
                    format!("'{name}' comes from the Gateway catalogue and cannot be uninstalled"),
                )
                .hint("switch it off in the agent's tools panel instead — the entry belongs to the Gateway"));
            }
            if cfg
                .recommended
                .iter()
                .any(|decl| decl.key() == Some(name.as_str()))
            {
                return Err(StructuredError::new(
                    "not_uninstallable",
                    format!("'{name}' is recommended by this agent's package and cannot be uninstalled"),
                )
                .hint("switch it off in the agent's tools panel instead — the declaration belongs to the package"));
            }
            return Err(StructuredError::new(
                "not_found",
                format!("'{name}' is not installed by this agent"),
            )
            .hint("call find with a keyword to see what is installed"));
        }

        cfg.local.retain(|def| def.name != name);
        if let Some(active) = cfg.active_names.as_mut() {
            active.retain(|n| n != &name);
        }
        agent_config::save_agent_mcp_config(&self.agent_home, &cfg).map_err(|e| {
            StructuredError::new(
                "config_unavailable",
                format!("agent_mcp.json could not be written: {e}"),
            )
            .hint("nothing changed; the server is still installed")
        })?;

        if let Some(notifier) = &self.mcp_notifier {
            notifier.notify();
        }

        Ok(json!({
            "name": name,
            "uninstalled": true,
            "note": "removed from this agent's own MCP list; the server's tools disappear after the next config reload",
        }))
    }

    // ── install_skill (write) ────────────────────────────────────────

    /// Install (or overwrite) a skill from a local `SKILL.md`.
    ///
    /// Validation runs before anything is written: exists, is a file, under
    /// the size cap, UTF-8, and parses through the one parser. The bytes are
    /// copied verbatim — an agent iterating on its own skill gets back exactly
    /// what it wrote, including `author: agent` for traceability.
    ///
    /// `overwrote_existing` / `shadowed_package` report which copy this write
    /// replaced: the agent's own earlier revision, a shipped one (allowed, and
    /// the packaged file is left untouched), or nothing at all.
    async fn install_skill(&self, params: &Value) -> Result<Value, StructuredError> {
        let raw = params
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if raw.is_empty() {
            return Err(
                StructuredError::new("missing_path", "install_skill needs a non-empty 'path'")
                    .hint("pass the path of an existing SKILL.md file (relative paths resolve against the agent home)"),
            );
        }

        let source = self.resolve_input_path(raw);
        let meta = std::fs::metadata(&source).map_err(|e| {
            StructuredError::new(
                "path_not_found",
                format!("cannot read {}: {e}", source.display()),
            )
            .hint("write the file first, then pass its path — this action does no download and no discovery")
        })?;
        if !meta.is_file() {
            return Err(StructuredError::new(
                "not_a_file",
                format!("{} is not a regular file", source.display()),
            )
            .hint("pass the SKILL.md file itself, not its directory"));
        }

        let bytes = std::fs::read(&source).map_err(|e| {
            StructuredError::new(
                "path_not_found",
                format!("cannot read {}: {e}", source.display()),
            )
        })?;
        // Checked on the bytes actually read, not on the earlier `metadata`:
        // the cap is about what this process holds in memory.
        if bytes.len() > MAX_SKILL_BYTES {
            return Err(StructuredError::new(
                "too_large",
                format!(
                    "{} is {} bytes; the cap is {MAX_SKILL_BYTES}",
                    source.display(),
                    bytes.len()
                ),
            )
            .hint("a skill is prompt text and must fit in one tool result — trim it"));
        }
        let content = String::from_utf8(bytes).map_err(|_| {
            StructuredError::new(
                "not_utf8",
                format!("{} is not valid UTF-8", source.display()),
            )
            .hint("SKILL.md is text; re-save it as UTF-8")
        })?;

        let parsed = parse_skill_md(&content).map_err(|e| match e {
            // The parser is the one place that decides what a skill name may
            // be (it doubles as the directory name), so this refusal is worth
            // its own code rather than a generic parse error.
            SkillParseError::InvalidName(name) => StructuredError::new(
                "invalid_skill_name",
                format!("'{}' cannot be a skill name", name),
            )
            .hint(
                "the name is also the directory name: no '/', '\\', ':' or control characters, \
                 and not '.' or '..'",
            ),
            other => StructuredError::new(
                "invalid_skill_md",
                format!("{} did not parse: {other}", source.display()),
            )
            .hint(
                "the file needs YAML frontmatter with 'name' and 'description' and a non-empty body",
            ),
        })?;

        if let Some(expected) = params
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|n| !n.is_empty())
            && expected != parsed.name
        {
            return Err(StructuredError::new(
                    "name_mismatch",
                    format!(
                        "'name' says '{expected}' but the frontmatter says '{}'",
                        parsed.name
                    ),
                )
                .hint("the frontmatter name is the skill's identity in both layers — drop 'name' or fix the file"));
        }

        let layers = self.skill_layers();
        let dir = layers.instance_skills_dir().join(&parsed.name);
        let target = dir.join("SKILL.md");
        let overwrote = target.exists();
        // What this name resolved to *before* the write. Overriding a shipped
        // skill is the point of the instance layer (the package file is left
        // untouched), but it does change what this agent is, so the answer
        // says so instead of looking like a fresh install (ADR-124 §4.3).
        let shadowed_package = layers
            .load()
            .ok()
            .and_then(|r| r.resolve(&parsed.name).map(|(_, o)| o))
            == Some(SkillOrigin::Package);

        std::fs::create_dir_all(&dir).map_err(|e| {
            StructuredError::new(
                "write_failed",
                format!("cannot create {}: {e}", dir.display()),
            )
        })?;
        std::fs::write(&target, &content).map_err(|e| {
            StructuredError::new(
                "write_failed",
                format!("cannot write {}: {e}", target.display()),
            )
        })?;

        // Re-read through the merged registry, not the bytes we just had in
        // hand: that is the surface every other reader uses, so a skill it
        // cannot see is not installed, whatever the file says.
        match layers.load().ok().and_then(|r| r.resolve(&parsed.name).map(|(_, o)| o)) {
            Some(SkillOrigin::Instance) => {}
            other => {
                // Leave no half-installed skill behind: an unreadable file in
                // the instance layer is worse than none (it shadows a shipped
                // skill of the same name from the merge).
                let _ = std::fs::remove_file(&target);
                let _ = std::fs::remove_dir(&dir);
                return Err(StructuredError::new(
                    "skill_not_visible",
                    format!(
                        "'{}' was written but the merged skill registry does not resolve it (got {other:?})",
                        parsed.name
                    ),
                )
                .hint("nothing was installed; check the file's frontmatter"));
            }
        }

        let summary_updated = self.dispatch_skill_instructions().await;

        Ok(json!({
            "name": parsed.name,
            "path": target.display().to_string(),
            "origin": "instance",
            "overwrote_existing": overwrote,
            "shadowed_package": shadowed_package,
            "author": parsed.author,
            "summary_updated": summary_updated,
            // Verbatim body: usable in this very turn, without a second
            // `load_skill` round-trip.
            "instructions": parsed.instructions,
        }))
    }

    // ── install_subagent (write) ─────────────────────────────────────

    /// Install (or overwrite) an instance-layer subagent definition
    /// under `{agent_home}/subagents/<name>/` (ADR-135 D16). Does not
    /// touch the package layer; same-name instance wins at scan time.
    async fn install_subagent(&self, params: &Value) -> Result<Value, StructuredError> {
        let name = Self::require_name(
            params,
            "install_subagent",
            "pass a valid addressing name (a-z, 0-9, _, -, max 32)",
        )?;
        let name = crate::middleware::domain::package::subagents::normalize_subagent_name(&name)
            .map_err(|e| {
                StructuredError::new("invalid_subagent_name", e).hint(
                    "subagent names are case-folded to lowercase and must match [a-z0-9_-]{1,32}",
                )
            })?;

        let raw = params
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if raw.is_empty() {
            return Err(StructuredError::new(
                "missing_path",
                "install_subagent needs a non-empty 'path' to a directory with manifest.toml",
            )
            .hint("relative paths resolve against the agent home"));
        }

        let source = self.resolve_input_path(raw);
        // Path-escape guard: refuse if the resolved path escapes agent_home
        // when the caller passed a relative path with `..`. Absolute paths
        // are allowed (same contract as install_skill).
        if !Path::new(raw).is_absolute() {
            let home = self
                .agent_home
                .canonicalize()
                .unwrap_or_else(|_| self.agent_home.clone());
            let cand = source.canonicalize().unwrap_or_else(|_| source.clone());
            if !cand.starts_with(&home) {
                return Err(StructuredError::new(
                    "path_escape",
                    format!("{} is outside the agent home", source.display()),
                )
                .hint("relative paths must stay under the agent home"));
            }
        }

        let meta = std::fs::metadata(&source).map_err(|e| {
            StructuredError::new(
                "path_not_found",
                format!("cannot read {}: {e}", source.display()),
            )
        })?;
        if !meta.is_dir() {
            return Err(StructuredError::new(
                "not_a_directory",
                format!("{} is not a directory", source.display()),
            )
            .hint("pass a full agent directory (manifest.toml + prompts/skills)"));
        }
        if !source.join("manifest.toml").is_file() {
            return Err(StructuredError::new(
                "missing_manifest",
                format!("{} has no manifest.toml", source.display()),
            ));
        }

        // Validate before write.
        let manifest = crate::middleware::domain::package::loader::load_manifest(&source)
            .map_err(|e| StructuredError::new("invalid_manifest", e.to_string()))?;
        manifest
            .validate()
            .map_err(|e| StructuredError::new("invalid_manifest", e.to_string()))?;

        let dest = crate::middleware::domain::package::subagents::subagent_instance_definition_dir(
            &self.agent_home,
            &name,
        );

        let overwrote = dest.join("manifest.toml").is_file();
        // Preserve existing workspace/ across reinstall.
        let workspace = dest.join("workspace");
        let workspace_stash = if workspace.is_dir() {
            let stash = self.agent_home.join(format!(".subagent-ws-stash-{name}"));
            let _ = std::fs::remove_dir_all(&stash);
            std::fs::rename(&workspace, &stash).ok();
            Some(stash)
        } else {
            None
        };

        let tmp = self.agent_home.join(format!(".subagent-installing-{name}"));
        let _ = std::fs::remove_dir_all(&tmp);
        if let Err(e) = copy_subagent_definition(&source, &tmp) {
            let _ = std::fs::remove_dir_all(&tmp);
            if let Some(stash) = workspace_stash {
                let _ = std::fs::rename(&stash, &workspace);
            }
            return Err(StructuredError::new("write_failed", e));
        }
        if let Some(parent) = dest.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::remove_dir_all(&dest);
        if let Err(e) = std::fs::rename(&tmp, &dest) {
            let _ = std::fs::remove_dir_all(&tmp);
            if let Some(stash) = workspace_stash {
                let _ = std::fs::rename(&stash, &workspace);
            }
            return Err(StructuredError::new(
                "write_failed",
                format!("cannot finalize {}: {e}", dest.display()),
            ));
        }
        if let Some(stash) = workspace_stash {
            let _ = std::fs::rename(&stash, dest.join("workspace"));
        }

        let mut registry_refreshed = false;
        if let Some(host) = &self.subagent_host {
            let mut mgr = host.lock().await;
            mgr.refresh_registry(&self.package_dir, &self.agent_home);
            registry_refreshed = true;
        }

        Ok(json!({
            "name": name,
            "path": dest.display().to_string(),
            "origin": "instance",
            "overwrote_existing": overwrote,
            "agent_id": manifest.agent_id,
            "display_name": manifest.name,
            "registry_refreshed": registry_refreshed,
        }))
    }

    // ── uninstall_skill (write) ──────────────────────────────────────

    /// Delete a skill this agent installed. A packaged skill is not
    /// deletable — it is shipped content, and the instance layer can only
    /// override it by name.
    async fn uninstall_skill(&self, params: &Value) -> Result<Value, StructuredError> {
        let name = Self::require_name(
            params,
            "uninstall_skill",
            "call find with a keyword to see which skills this agent installed",
        )?;

        let layers = self.skill_layers();
        let registry = layers.load().map_err(|e| {
            StructuredError::new("skills_unreadable", format!("cannot read the skill layers: {e}"))
        })?;

        // The winnowing layer decides: a package skill is not the agent's to
        // delete, and saying so is more useful than pretending it is gone.
        let (source_path, origin) = match registry.resolve(&name) {
            Some((skill, origin)) => (skill.source_path.clone(), origin),
            None => {
                return Err(StructuredError::new(
                    "not_found",
                    format!("no skill named '{name}' in either layer"),
                )
                .hint("call find with a keyword to see which skills exist"));
            }
        };

        if origin != SkillOrigin::Instance {
            return Err(StructuredError::new(
                "not_uninstallable",
                format!("'{name}' is shipped in this agent's package and cannot be deleted"),
            )
            .hint(
                "install an instance-layer skill of the same name to override it; the packaged \
                 file is replaced by the next package upgrade and cannot be removed",
            ));
        }

        let instance_root = layers.instance_skills_dir();
        let dir = source_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| instance_root.join(&name));

        // Safety: only ever delete inside the instance layer. Deleting the
        // shipped copy would be data loss that no later package upgrade undoes.
        if !dir.starts_with(&instance_root) {
            return Err(StructuredError::new(
                "refused",
                format!(
                    "'{name}' resolves to {}, outside this agent's own skills layer",
                    dir.display()
                ),
            )
            .hint("a packaged skill cannot be deleted; report this instead of forcing it"));
        }

        std::fs::remove_dir_all(&dir).map_err(|e| {
            StructuredError::new(
                "write_failed",
                format!("cannot delete {}: {e}", dir.display()),
            )
        })?;

        let summary_updated = self.dispatch_skill_instructions().await;

        Ok(json!({
            "name": name,
            "uninstalled": true,
            "path": dir.display().to_string(),
            "summary_updated": summary_updated,
        }))
    }
}

// ── Result shapes ────────────────────────────────────────────────────

fn ok_result(body: Value) -> ToolResult {
    ToolResult {
        content_parts: None,
        ok: true,
        content: serde_json::to_string_pretty(&body).unwrap_or_else(|_| body.to_string()),
        error: None,
        token_usage: None,
    }
}

fn error_result(err: &StructuredError) -> ToolResult {
    let body = json!({ "ok": false, "error": err });
    let mut message = err.message.clone();
    if let Some(hint) = &err.hint {
        message.push_str(" Hint: ");
        message.push_str(hint);
    }
    ToolResult {
        content_parts: None,
        ok: false,
        content: serde_json::to_string_pretty(&body).unwrap_or_else(|_| message.clone()),
        error: Some(message),
        token_usage: None,
    }
}

/// Copy a subagent definition directory, skipping nested `workspace/` and
/// nested `subagents/` (ADR-135 D6 — no subagent-of-subagent).
fn copy_subagent_definition(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("create {}: {e}", dst.display()))?;
    let read = std::fs::read_dir(src).map_err(|e| format!("read {}: {e}", src.display()))?;
    for entry in read {
        let entry = entry.map_err(|e| format!("read entry: {e}"))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == "workspace" || name_str == "subagents" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        let ft = entry
            .file_type()
            .map_err(|e| format!("stat {}: {e}", from.display()))?;
        if ft.is_dir() {
            copy_subagent_definition(&from, &to)?;
        } else if ft.is_file() {
            std::fs::copy(&from, &to)
                .map_err(|e| format!("copy {} -> {}: {e}", from.display(), to.display()))?;
        }
    }
    Ok(())
}

/// The audit line's `projection` column: `Some("failed")` when a rename left
/// the node projection pending (ADR-124 §10.2), `None` for every other action.
///
/// Read off the result rather than threaded through six signatures — the
/// result already carries the fact, and `self_change::log` stays the only
/// writer of that file.
fn audit_projection(result: &Value) -> Option<&'static str> {
    matches!(
        result.get("projection").and_then(Value::as_str),
        Some("pending")
    )
    .then_some("failed")
}

#[async_trait]
impl Tool for SelfEvolveTool {
    fn spec(&self) -> ToolSpec {
        Self::spec_value()
    }

    async fn execute(
        &self,
        params: Value,
        _work_dir: Option<&str>,
    ) -> acowork_core::error::Result<ToolResult> {
        // `_work_dir` is the session's project workspace and is deliberately
        // unused: instance state lives under the agent home, and a session
        // must not be able to redirect it.
        let action = params
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();

        let outcome = match action.as_str() {
            "find" => self.find(&params).await,
            "rename" => self.rename(&params).await,
            "install_mcp" => self.install_mcp(&params).await,
            "uninstall_mcp" => self.uninstall_mcp(&params).await,
            "install_skill" => self.install_skill(&params).await,
            "uninstall_skill" => self.uninstall_skill(&params).await,
            "install_subagent" => self.install_subagent(&params).await,
            other => Err(StructuredError::new(
                "unknown_action",
                format!("unknown action {other:?}"),
            )
            .hint(
                "the action set is closed: find, rename, install_mcp, uninstall_mcp, \
                 install_skill, uninstall_skill, install_subagent",
            )),
        };

        // Audit every *write* attempt, refused or not: an audit that only
        // records successes cannot show an injection loop trying to write.
        // `find` and an unknown action are not writes, so they log nothing.
        let audited = self_change::write_action(&params).map(str::to_string);
        if let Some(write_action) = audited.as_deref() {
            let (result, projection) = match &outcome {
                Ok(body) => ("ok".to_string(), audit_projection(body)),
                Err(err) => (format!("error:{}", err.code), None),
            };
            if let Err(e) =
                self_change::log(&self.agent_home, write_action, &params, &result, projection)
            {
                // Never fail the call over the audit trail — but never be
                // silent about it either.
                tracing::warn!(
                    action = write_action,
                    error = %e,
                    "self_evolve: could not append to self_change_log.jsonl"
                );
            }
        }

        // ADR-124 §6: a successful write has to reach the panels, not just the
        // disk. The Desktop learns "this agent changed" from the retained
        // `acowork/agents/{id}/config` snapshot it already subscribes to, and
        // this signal is what makes the runtime re-publish it — the same
        // mechanism the MCP-reconnect path uses for `/tools`, and the reason a
        // skill installed mid-conversation shows up without a remount.
        //
        // One place, keyed on `write_action` rather than on the action name, so
        // a write added later cannot forget to ring it. `find` and an unknown
        // action ring nothing; a failed write rings nothing either — nothing
        // changed on disk, and a re-publish would only confirm the old state.
        if let (true, Some(changes)) = (audited.is_some() && outcome.is_ok(), &self.instance_changes)
        {
            changes.notify();
        }

        Ok(match outcome {
            Ok(body) => ok_result(body),
            Err(err) => error_result(&err),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, RwLock};

    use crate::middleware::domain::agent::level_config::SharedDispatchSender;

    /// A tool pointed at a fresh instance home and package dir.
    fn tool(tag: &str) -> (SelfEvolveTool, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let package = dir.path().join("package");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&package).unwrap();
        let dispatch: SharedDispatchSender = Arc::new(tokio::sync::Mutex::new(None));
        let core_slot: SharedAgentCore = Arc::new(RwLock::new(None));
        (
            SelfEvolveTool::new(
                &home,
                &package,
                SelfEvolveDeps {
                    agent_id: format!("instance-{tag}"),
                    notifier: None,
                    changes: None,
                    dispatch,
                    core_slot,
                    subagent_host: None,
                    node_token: None,
                    gateway_http_base: None,
                },
            ),
            dir,
        )
    }

    /// The same tool, with the instance-change channel a live runtime wires in
    /// — plus the receiver the runtime's main loop would hold, so a test can
    /// assert *whether* the panel was told to re-read (ADR-124 §6).
    fn tool_with_changes(
        tag: &str,
    ) -> (
        SelfEvolveTool,
        tempfile::TempDir,
        tokio::sync::watch::Receiver<()>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let package = dir.path().join("package");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&package).unwrap();
        let (changes, rx) = crate::middleware::domain::dispatch::instance_change::InstanceChangeNotifier::new();
        (
            SelfEvolveTool::new(
                &home,
                &package,
                SelfEvolveDeps {
                    agent_id: format!("instance-{tag}"),
                    notifier: None,
                    changes: Some(Arc::new(changes)),
                    dispatch: Arc::new(tokio::sync::Mutex::new(None)),
                    core_slot: Arc::new(RwLock::new(None)),
                    subagent_host: None,
                    node_token: None,
                    gateway_http_base: None,
                },
            ),
            dir,
            rx,
        )
    }

    fn skill_md(name: &str, body: &str) -> String {
        format!(
            "---\nname: {name}\ndescription: {name} handles {body}\ntriggers:\n  - {name}\nauthor: agent\n---\n\n{body} steps\n"
        )
    }

    /// A server that answers the MCP handshake and lists one tool. Same
    /// fixture shape as `usecases::mcp_install_service` tests — an inline
    /// script is the only way to get a speaking server without a binary, and
    /// it is only reachable through the catalogue tier.
    #[cfg(windows)]
    fn fake_server(name: &str) -> acowork_core::protocol::McpServerConfigDef {
        use acowork_core::protocol::McpServerConfigDef;
        const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","capabilities":{},"serverInfo":{"name":"fake","version":"0"}}}"#;
        const LIST: &str = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"fake_tool","description":"x","inputSchema":{"type":"object"}}]}}"#;
        let script = format!(
            "while ($line = [Console]::In.ReadLine()) {{ \
               if ($line -match '\"id\":1') {{ [Console]::Out.Write('{INIT}'); [Console]::Out.Write(\"`n\"); [Console]::Out.Flush() }} \
               elseif ($line -match '\"id\":2') {{ [Console]::Out.Write('{LIST}'); [Console]::Out.Write(\"`n\"); [Console]::Out.Flush() }} }}"
        );
        McpServerConfigDef {
            name: name.into(),
            command: "powershell".into(),
            args: vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-Command".into(),
                script,
            ],
            ..Default::default()
        }
    }

    fn payload(result: &ToolResult) -> Value {
        serde_json::from_str(&result.content).expect("tool content is JSON")
    }

    // ── find ─────────────────────────────────────────────────────────

    #[tokio::test]
    async fn find_refuses_an_empty_query() {
        let (tool, _dir) = tool("find-empty");
        for params in [
            json!({ "action": "find", "query": "" }),
            json!({ "action": "find", "query": "   " }),
            json!({ "action": "find" }),
        ] {
            let result = tool.execute(params, None).await.unwrap();
            assert!(!result.ok, "a blank query must be refused, not answered");
            assert_eq!(payload(&result)["error"]["code"], "empty_query");
            assert!(
                result.error.as_deref().unwrap_or("").contains("no list-all")
                    || result.error.as_deref().unwrap_or("").contains("nothing to list"),
                "the refusal must say why there is no listing: {:?}",
                result.error
            );
        }
    }

    #[tokio::test]
    async fn find_returns_an_empty_array_when_nothing_matches() {
        let (tool, _dir) = tool("find-miss");
        let result = tool
            .execute(json!({ "action": "find", "query": "zzz-not-here" }), None)
            .await
            .unwrap();
        assert!(result.ok, "a miss is not an error");
        let body = payload(&result);
        assert_eq!(body["matches"], json!([]));
        assert_eq!(body["truncated"], json!(false));
    }

    #[tokio::test]
    async fn find_reports_skill_rows_with_origin_and_caps_the_answer() {
        let (tool, _dir) = tool("find-skills");
        // 12 instance skills, all matching "report".
        for i in 0..12 {
            let name = format!("report-{i:02}");
            let dir = tool.skill_layers().instance_skills_dir().join(&name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("SKILL.md"), skill_md(&name, "report")).unwrap();
        }
        // A packaged skill: reported, but not uninstallable.
        let packaged = tool.skill_layers().package_skills_dir().join("shipped");
        std::fs::create_dir_all(&packaged).unwrap();
        std::fs::write(packaged.join("SKILL.md"), skill_md("shipped", "report")).unwrap();

        let result = tool
            .execute(json!({ "action": "find", "query": "report" }), None)
            .await
            .unwrap();
        assert!(result.ok);
        let body = payload(&result);
        let rows = body["matches"].as_array().unwrap();
        assert_eq!(rows.len(), FIND_MATCH_LIMIT, "one cap for the whole answer");
        assert_eq!(body["truncated"], json!(true), "13 hits must flag truncation");
        for row in rows {
            assert_eq!(row["kind"], "skill");
            assert_eq!(row["installed"], json!(true));
        }

        // Narrowed to the packaged one: origin + uninstallability are the
        // answer to "why can't I remove this?".
        let shipped = tool
            .execute(
                json!({ "action": "find", "query": "shipped", "kind": "skill" }),
                None,
            )
            .await
            .unwrap();
        let body = payload(&shipped);
        assert_eq!(body["matches"][0]["source"], "package");
        assert_eq!(body["matches"][0]["uninstallable"], json!(false));
    }

    #[tokio::test]
    async fn find_reports_an_mcp_row_from_the_catalogue() {
        let (tool, _dir) = tool("find-mcp");
        agent_config::save_agent_mcp_config(
            tool.agent_home.as_path(),
            &agent_config::AgentMcpConfig {
                catalog: vec![acowork_core::protocol::McpServerConfigDef {
                    name: "docling".into(),
                    command: "uvx".into(),
                    args: vec!["docling-mcp-server".into()],
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .unwrap();

        let result = tool
            .execute(
                json!({ "action": "find", "query": "docl", "kind": "mcp" }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok, "{:?}", result.error);
        let body = payload(&result);
        let row = &body["matches"][0];
        assert_eq!(row["kind"], "mcp");
        assert_eq!(row["name"], "docling");
        assert_eq!(row["installed"], json!(true));
        assert_eq!(row["source"], "catalog");
        // Installed but not activated — the "installed yet unusable" state the
        // row exists to expose.
        assert_eq!(row["active"], json!(false));
        assert_eq!(
            row["uninstallable"],
            json!(false),
            "a catalogue entry is the Gateway's, not the agent's"
        );
        // A secret value must never ride along — only names, and here none.
        assert!(row.get("requires_secrets").is_none() || row["requires_secrets"] == json!([]));
    }

    // ── rename ───────────────────────────────────────────────────────

    #[tokio::test]
    async fn rename_writes_the_name_and_reports_a_not_applicable_projection() {
        let (tool, _dir) = tool("rename");
        let result = tool
            .execute(json!({ "action": "rename", "name": "  Ada  " }), None)
            .await
            .unwrap();
        assert!(result.ok, "{:?}", result.error);

        let body = payload(&result);
        assert_eq!(body["name"], "Ada", "the name is trimmed");
        // No node spawned this runtime in a test: complete success, silently.
        assert_eq!(body["projection"], "not_applicable");
        assert!(
            body.get("reason").is_none(),
            "standalone must produce no warning: {body}"
        );

        let cfg = agent_config::load_agent_config(tool.agent_home.as_path())
            .unwrap()
            .unwrap();
        assert_eq!(cfg.name.as_deref(), Some("Ada"));
    }

    #[tokio::test]
    async fn rename_refuses_a_blank_name() {
        let (tool, _dir) = tool("rename-blank");
        let result = tool
            .execute(json!({ "action": "rename", "name": "   " }), None)
            .await
            .unwrap();
        assert!(!result.ok);
        assert_eq!(payload(&result)["error"]["code"], "missing_name");
        assert!(payload(&result)["error"]["hint"].is_string());
    }

    // ── install_mcp / uninstall_mcp ───────────────────────────────────

    #[cfg(windows)]
    #[tokio::test]
    async fn install_mcp_activates_a_catalogue_server_and_lists_its_tools() {
        let (tool, _dir) = tool("install-mcp");
        agent_config::save_agent_mcp_config(
            tool.agent_home.as_path(),
            &agent_config::AgentMcpConfig {
                catalog: vec![fake_server("fake-catalog")],
                ..Default::default()
            },
        )
        .unwrap();

        let result = tool
            .execute(
                json!({ "action": "install_mcp", "name": "fake-catalog" }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok, "{:?}", result.error);

        let body = payload(&result);
        assert_eq!(body["resolved_by"], "catalog");
        assert_eq!(body["activated"], json!(true));
        assert_eq!(body["tools"], json!(["fake_tool"]));

        // The audit line is written for a write, and only for a write.
        let log = std::fs::read_to_string(
            tool.agent_home.join("config").join("self_change_log.jsonl"),
        )
        .expect("a write action leaves an audit line");
        assert!(log.contains("\"action\":\"install_mcp\""), "{log}");
    }

    #[tokio::test]
    async fn install_mcp_refuses_when_neither_name_nor_spec_is_given() {
        let (tool, _dir) = tool("install-mcp-empty");
        let result = tool
            .execute(json!({ "action": "install_mcp" }), None)
            .await
            .unwrap();
        assert!(!result.ok);
        let error = &payload(&result)["error"];
        assert_eq!(error["code"], "missing_input");
        assert!(
            error["hint"].as_str().unwrap_or("").contains("find"),
            "the refusal must point at the discovery action: {error}"
        );
    }

    /// ADR-124 §6: the panel refresh has exactly one trigger — a write that
    /// actually landed. Three negative cases matter as much as the positive
    /// one: `find` writes nothing, a refused write writes nothing, and a
    /// re-publish on either would tell the Desktop to redraw a panel that is
    /// already correct (and, worse, teach a reader that the signal is noise).
    #[tokio::test]
    async fn a_successful_write_rings_the_instance_change_bell_and_nothing_else_does() {
        let (tool, _dir, mut rx) = tool_with_changes("changes");
        let _ = rx.borrow_and_update();

        // Read action — no disk change, so no re-publish.
        let found = tool
            .execute(json!({ "action": "find", "query": "docling" }), None)
            .await
            .unwrap();
        assert!(found.ok, "{:?}", found.error);
        assert!(
            !rx.has_changed().unwrap_or(false),
            "`find` must not re-publish the config snapshot"
        );

        // Refused write — the target does not exist, so nothing was written.
        let refused = tool
            .execute(json!({ "action": "uninstall_mcp", "name": "not-installed" }), None)
            .await
            .unwrap();
        assert!(!refused.ok);
        assert!(
            !rx.has_changed().unwrap_or(false),
            "a refused write must not re-publish the config snapshot"
        );

        // Real write — seed a local server, remove it.
        agent_config::save_agent_mcp_config(
            tool.agent_home.as_path(),
            &agent_config::AgentMcpConfig {
                local: vec![acowork_core::protocol::McpServerConfigDef {
                    name: "mine".into(),
                    command: "uvx".into(),
                    ..Default::default()
                }],
                active_names: Some(vec!["mine".into()]),
                ..Default::default()
            },
        )
        .unwrap();

        let removed = tool
            .execute(json!({ "action": "uninstall_mcp", "name": "mine" }), None)
            .await
            .unwrap();
        assert!(removed.ok, "{:?}", removed.error);
        assert!(
            rx.has_changed().unwrap_or(false),
            "a successful write must re-publish, or the skill/tool panels stay stale"
        );
    }

    #[tokio::test]
    async fn uninstall_mcp_removes_a_local_server_and_refuses_a_catalogue_one() {
        let (tool, _dir) = tool("uninstall-mcp");
        agent_config::save_agent_mcp_config(
            tool.agent_home.as_path(),
            &agent_config::AgentMcpConfig {
                catalog: vec![acowork_core::protocol::McpServerConfigDef {
                    name: "from-gateway".into(),
                    command: "uvx".into(),
                    ..Default::default()
                }],
                local: vec![acowork_core::protocol::McpServerConfigDef {
                    name: "mine".into(),
                    command: "uvx".into(),
                    ..Default::default()
                }],
                active_names: Some(vec!["mine".into(), "from-gateway".into()]),
                ..Default::default()
            },
        )
        .unwrap();

        let removed = tool
            .execute(json!({ "action": "uninstall_mcp", "name": "mine" }), None)
            .await
            .unwrap();
        assert!(removed.ok, "{:?}", removed.error);
        let cfg =
            agent_config::load_agent_mcp_config(tool.agent_home.as_path()).unwrap().unwrap();
        assert!(cfg.local.is_empty(), "the local entry is gone");
        assert_eq!(
            cfg.active_names,
            Some(vec!["from-gateway".to_string()]),
            "the name is also dropped from active_names"
        );

        let refused = tool
            .execute(
                json!({ "action": "uninstall_mcp", "name": "from-gateway" }),
                None,
            )
            .await
            .unwrap();
        assert!(!refused.ok, "a catalogue server is not the agent's to remove");
        let error = &payload(&refused)["error"];
        assert_eq!(error["code"], "not_uninstallable");
        assert!(
            error["hint"].as_str().unwrap_or("").contains("panel"),
            "the refusal must name the panel: {error}"
        );

        let missing = tool
            .execute(json!({ "action": "uninstall_mcp", "name": "ghost" }), None)
            .await
            .unwrap();
        assert!(!missing.ok);
        assert_eq!(payload(&missing)["error"]["code"], "not_found");
    }

    // ── install_skill / uninstall_skill ───────────────────────────────

    #[tokio::test]
    async fn install_skill_writes_the_instance_layer_and_returns_the_body() {
        let (tool, _dir) = tool("install-skill");
        let draft = tool.agent_home.join("draft.md");
        std::fs::write(&draft, skill_md("weekly-report", "weekly report")).unwrap();

        let result = tool
            .execute(
                json!({ "action": "install_skill", "path": "draft.md" }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok, "{:?}", result.error);

        let body = payload(&result);
        assert_eq!(body["name"], "weekly-report");
        assert_eq!(body["origin"], "instance");
        assert_eq!(body["overwrote_existing"], json!(false));
        assert_eq!(body["author"], "agent", "author is preserved, not invented");
        assert!(
            body["instructions"]
                .as_str()
                .unwrap()
                .contains("weekly report steps"),
            "the body comes back so this turn can use it: {body}"
        );

        let target = tool
            .skill_layers()
            .instance_skills_dir()
            .join("weekly-report")
            .join("SKILL.md");
        assert!(target.exists(), "installed into the instance layer");
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            std::fs::read_to_string(&draft).unwrap(),
            "copied verbatim — no rewrite"
        );

        // Same name again = the agent iterating on its own skill.
        std::fs::write(
            &draft,
            skill_md("weekly-report", "weekly report v2"),
        )
        .unwrap();
        let again = tool
            .execute(
                json!({ "action": "install_skill", "path": "draft.md" }),
                None,
            )
            .await
            .unwrap();
        let body = payload(&again);
        assert_eq!(body["overwrote_existing"], json!(true));
        assert!(body["instructions"].as_str().unwrap().contains("v2"));

        // The shipped layer is never touched: no package write at all.
        assert!(!tool.skill_layers().package_skills_dir().exists());
    }

    #[tokio::test]
    async fn install_skill_refuses_a_missing_path_and_a_broken_file() {
        let (tool, _dir) = tool("install-skill-bad");

        let missing = tool
            .execute(
                json!({ "action": "install_skill", "path": "nope.md" }),
                None,
            )
            .await
            .unwrap();
        assert!(!missing.ok);
        assert_eq!(payload(&missing)["error"]["code"], "path_not_found");

        let broken = tool.agent_home.join("broken.md");
        std::fs::write(&broken, "no frontmatter at all").unwrap();
        let invalid = tool
            .execute(
                json!({ "action": "install_skill", "path": "broken.md" }),
                None,
            )
            .await
            .unwrap();
        assert!(!invalid.ok);
        assert_eq!(payload(&invalid)["error"]["code"], "invalid_skill_md");
        assert!(
            !tool.skill_layers().instance_skills_dir().exists(),
            "a bad file must not reach the instance layer"
        );
    }

    #[tokio::test]
    async fn install_skill_refuses_a_name_that_escapes_the_instance_layer() {
        let (tool, dir) = tool("install-skill-traversal");
        // The name doubles as the directory name, so a crafted SKILL.md must
        // not be able to place a file outside `{agent_home}/skills` — least of
        // all in the signed package dir (ADR-124 D4).
        for (i, name) in ["../../escaped", "C:/pkg/skills/x"].iter().enumerate() {
            let draft = format!("evil{i}.md");
            std::fs::write(tool.agent_home.join(&draft), skill_md(name, "x")).unwrap();
            let result = tool
                .execute(json!({ "action": "install_skill", "path": draft }), None)
                .await
                .unwrap();
            assert!(!result.ok, "name {name:?} must be refused");
            assert_eq!(payload(&result)["error"]["code"], "invalid_skill_name");
        }
        assert!(!dir.path().join("escaped").exists(), "nothing escaped");
        assert!(!tool.skill_layers().instance_skills_dir().exists());
        assert!(!tool.skill_layers().package_skills_dir().exists());
    }

    #[tokio::test]
    async fn install_skill_reports_that_it_shadows_a_packaged_skill() {
        let (tool, _dir) = tool("install-skill-shadow");
        let shipped = tool.skill_layers().package_skills_dir().join("shared");
        std::fs::create_dir_all(&shipped).unwrap();
        let shipped_file = shipped.join("SKILL.md");
        std::fs::write(&shipped_file, skill_md("shared", "shipped version")).unwrap();

        std::fs::write(tool.agent_home.join("mine.md"), skill_md("shared", "my version")).unwrap();
        let result = tool
            .execute(
                json!({ "action": "install_skill", "path": "mine.md" }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok, "{:?}", result.error);

        let body = payload(&result);
        assert_eq!(
            body["overwrote_existing"],
            json!(false),
            "there was no instance copy yet"
        );
        assert_eq!(
            body["shadowed_package"],
            json!(true),
            "overriding a shipped skill changes what this agent is — say so"
        );
        assert!(
            std::fs::read_to_string(&shipped_file)
                .unwrap()
                .contains("shipped version"),
            "the packaged file is never touched"
        );

        // From here on the merged registry resolves the agent's copy.
        let found = tool
            .execute(json!({ "action": "find", "query": "shared" }), None)
            .await
            .unwrap();
        assert_eq!(payload(&found)["matches"][0]["source"], "instance");
    }

    #[tokio::test]
    async fn uninstall_skill_deletes_the_instance_copy_and_refuses_a_packaged_one() {
        let (tool, _dir) = tool("uninstall-skill");
        // One instance skill (installed) and one packaged skill (shipped).
        let mine = tool.agent_home.join("mine.md");
        std::fs::write(&mine, skill_md("mine", "mine")).unwrap();
        tool.execute(json!({ "action": "install_skill", "path": "mine.md" }), None)
            .await
            .unwrap();
        let shipped = tool.skill_layers().package_skills_dir().join("shipped");
        std::fs::create_dir_all(&shipped).unwrap();
        std::fs::write(shipped.join("SKILL.md"), skill_md("shipped", "shipped")).unwrap();

        let removed = tool
            .execute(json!({ "action": "uninstall_skill", "name": "mine" }), None)
            .await
            .unwrap();
        assert!(removed.ok, "{:?}", removed.error);
        assert!(!tool
            .skill_layers()
            .instance_skills_dir()
            .join("mine")
            .exists());

        let refused = tool
            .execute(json!({ "action": "uninstall_skill", "name": "shipped" }), None)
            .await
            .unwrap();
        assert!(!refused.ok);
        let error = &payload(&refused)["error"];
        assert_eq!(error["code"], "not_uninstallable");
        assert!(
            error["hint"].as_str().unwrap_or("").contains("override"),
            "a packaged skill is overridden, never deleted: {error}"
        );
        assert!(shipped.join("SKILL.md").exists(), "the package file stays");

        let missing = tool
            .execute(json!({ "action": "uninstall_skill", "name": "ghost" }), None)
            .await
            .unwrap();
        assert!(!missing.ok);
        assert_eq!(payload(&missing)["error"]["code"], "not_found");
    }

    // ── closed action set ────────────────────────────────────────────

    #[tokio::test]
    async fn unknown_action_is_refused_with_the_closed_set() {
        let (tool, _dir) = tool("unknown");
        let result = tool
            .execute(json!({ "action": "disable_tool" }), None)
            .await
            .unwrap();
        assert!(!result.ok);
        let error = &payload(&result)["error"];
        assert_eq!(error["code"], "unknown_action");
        assert!(error["hint"]
            .as_str()
            .unwrap_or("")
            .contains("install_skill"));
    }

    #[tokio::test]
    async fn install_subagent_writes_instance_definition() {
        let (tool, _dir) = tool("install-subagent");
        let src = tool.agent_home.join("src-child");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(
            src.join("manifest.toml"),
            r#"
agent_id = "com.test.specialist"
version = "1.0.0"
name = "Specialist"
description = "test"
author = "test"
runtime_version = "0.1.0"
"#,
        )
        .unwrap();
        std::fs::create_dir_all(src.join("prompts")).unwrap();
        std::fs::write(src.join("prompts").join("system.md"), "you are a specialist").unwrap();

        let result = tool
            .execute(
                json!({
                    "action": "install_subagent",
                    "name": "Specialist",
                    "path": "src-child"
                }),
                None,
            )
            .await
            .unwrap();
        assert!(result.ok, "{:?}", result.error);
        let body = payload(&result);
        assert_eq!(body["name"], "specialist");
        assert_eq!(body["origin"], "instance");
        let dest = tool.agent_home.join("subagents").join("specialist");
        assert!(dest.join("manifest.toml").is_file());
        assert!(dest.join("prompts").join("system.md").is_file());
        assert!(!dest.join("workspace").exists());
    }

    #[test]
    fn spec_advertises_the_closed_action_set() {
        let spec = SelfEvolveTool::spec_value();
        assert_eq!(spec.name, self_change::SELF_EVOLVE_TOOL);
        let actions: Vec<&str> = spec.input_schema["properties"]["action"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(
            actions,
            [
                "find",
                "rename",
                "install_mcp",
                "uninstall_mcp",
                "install_skill",
                "uninstall_skill",
                "install_subagent"
            ]
        );
        assert_eq!(spec.input_schema["required"], json!(["action"]));
        // `query` is required by the action, not by the schema (the other
        // actions have no query) — the description must say so.
        assert!(spec.input_schema["properties"]["query"]["description"]
            .as_str()
            .unwrap()
            .contains("no list-all"));
    }
}