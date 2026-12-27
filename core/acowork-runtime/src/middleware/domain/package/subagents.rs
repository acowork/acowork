//! ADR-135: dual-source subagent scan + prompt/tool catalog projection.
//!
//! Definitions come from the package root and/or the parent work_dir
//! instance root (D2). Nested `subagents/` under a child definition are
//! ignored (D6). Catalog feeds the primary system prompt and `intent_send`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use acowork_core::AgentManifest;

use super::loader::load_manifest;

/// Max length of a subagent directory / addressing name (ADR-135 D2).
pub const SUBAGENT_NAME_MAX_LEN: usize = 32;

/// Where a subagent definition was loaded from (ADR-135 D2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentOrigin {
    Package,
    Instance,
}

impl SubagentOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Package => "package",
            Self::Instance => "instance",
        }
    }
}

/// One capability row projected from a child manifest (P1 injects these).
#[derive(Debug, Clone, PartialEq)]
pub struct SubagentCapabilitySummary {
    pub action: String,
    pub description: String,
    pub has_input_schema: bool,
    pub has_output_schema: bool,
    pub skills: Vec<String>,
    /// ADR-135 D10: full schema retained for pre-dispatch `params` checks.
    /// Not injected into the prompt (only the `has_*` flags are).
    pub input_schema: Option<serde_json::Value>,
}

/// ADR-135 D18: the reserved subagent name — a definition under
/// `subagents/chat/` IS the bot's chat agent, and no other definition can
/// claim the name (names are unique after case-folding, so "at most one" is
/// structural).
pub const CHAT_SUBAGENT_NAME: &str = "chat";

/// ADR-135 §9.10 R2 #3/#4: the receipt row a delegating chat turn owes the
/// group when the model itself answered nothing. Procedural, so it is the
/// runtime that owes it — and it names **no id**: the group is people, not
/// developers. (§9.10 quotes this exact sentence as the example.)
pub const CHAT_RECEIPT_TEXT: &str = "已交给执行面，正在做";

/// ADR-135 §9.10 R2 #1/#3: the one rule deciding what a finished chat turn
/// writes into the group log. `None` = write nothing (a turn that neither
/// answered nor delegated leaves no row).
pub fn chat_turn_row_text(reply: &str, delegated: bool) -> Option<String> {
    if !reply.trim().is_empty() {
        return Some(reply.trim().to_string());
    }
    delegated.then(|| CHAT_RECEIPT_TEXT.to_string())
}

/// ADR-135 D17: an agent definition's orchestration role.
///
/// Read from **where the definition sits**, never from a manifest field:
/// `manifest.role` is the human job title ("Project Manager") and stays that
/// (2026-12-24 decision). So the mapping is
/// package root = [`AgentRole::Execute`] · `subagents/chat/` =
/// [`AgentRole::Chat`] · every other `subagents/<name>/` =
/// [`AgentRole::Worker`] — zero new manifest keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentRole {
    /// The package root agent — the one definition that is not a subagent.
    Execute,
    /// The reserved `subagents/chat/` definition (D18).
    Chat,
    /// Every other subagent definition. The default: an unknown name is a worker.
    Worker,
}

impl AgentRole {
    /// The role of a definition found under `subagents/` (`name` already
    /// case-folded by [`normalize_subagent_name`]).
    pub fn of_subagent(name: &str) -> Self {
        if name == CHAT_SUBAGENT_NAME {
            Self::Chat
        } else {
            Self::Worker
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Execute => "execute",
            Self::Chat => "chat",
            Self::Worker => "worker",
        }
    }
}

/// A successfully parsed subagent definition (not yet a live host).
#[derive(Debug, Clone)]
pub struct SubagentEntry {
    /// Addressing name after case-fold (`subagent:<name>`).
    pub name: String,
    /// Directory name as found on disk (may differ in case from [`Self::name`]).
    pub dir_name: String,
    /// Definition root (package or instance) — prompts/skills/manifest live here.
    pub package_dir: PathBuf,
    pub origin: SubagentOrigin,
    pub agent_id: String,
    pub display_name: String,
    /// The manifest's human job title (`manifest.role`), shown in the catalog.
    pub role: Option<String>,
    /// ADR-135 D17: position-derived orchestration role.
    pub agent_role: AgentRole,
    pub description: String,
    pub capabilities: Vec<SubagentCapabilitySummary>,
    /// ADR-135 D18: this instance definition is the platform default chat agent
    /// the runtime seeded itself, still byte-identical to the shipped default.
    ///
    /// D2 says instance overrides package — but a definition the *runtime* wrote
    /// must not shadow one the *package* declares, or a package upgrade that
    /// ships `subagents/chat/` would be silently ignored forever. The moment
    /// anyone edits the seeded copy it stops being the platform default and D2
    /// applies unchanged.
    pub platform_default: bool,
    /// ADR-135 D19: builtin tools this definition DECLARES and its role drops.
    ///
    /// The drop itself is silent by design (the forbidden face wins over any
    /// source), which is exactly why it needs a surface: a chat agent whose
    /// manifest asks for `shell` looks configured and behaves as if it never
    /// asked. Setup reads this list to say so.
    pub dropped_tools: Vec<String>,
}

/// A directory that could not become a registry entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentLoadError {
    /// Case-folded name when the directory name was parseable; otherwise `None`.
    pub name: Option<String>,
    pub path: PathBuf,
    pub message: String,
}

/// Result of a one-level scan under `subagents/`.
#[derive(Debug, Clone, Default)]
pub struct SubagentScanResult {
    pub entries: Vec<SubagentEntry>,
    pub errors: Vec<SubagentLoadError>,
}

impl SubagentScanResult {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.errors.is_empty()
    }
}

/// Validate and case-fold a subagent directory name per ADR-135 D2:
/// `[a-z0-9_-]{1,32}` after ASCII lowercasing.
pub fn normalize_subagent_name(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err("subagent name must not be empty".into());
    }
    if raw.len() > SUBAGENT_NAME_MAX_LEN {
        return Err(format!(
            "subagent name must be 1–{SUBAGENT_NAME_MAX_LEN} chars, got {}",
            raw.len()
        ));
    }
    let folded = raw.to_ascii_lowercase();
    if !folded
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    {
        return Err(format!(
            "subagent name `{raw}` must match [a-z0-9_-]{{1,{SUBAGENT_NAME_MAX_LEN}}} (case-folded)"
        ));
    }
    Ok(folded)
}

/// Scan `{package_dir}/subagents/*/` as package-origin definitions.
pub fn scan_subagents(package_dir: &Path) -> SubagentScanResult {
    scan_subagents_root(&package_dir.join("subagents"), SubagentOrigin::Package)
}

/// Scan `{parent_work_dir}/subagents/*/` as instance-origin definitions.
pub fn scan_instance_subagents(parent_work_dir: &Path) -> SubagentScanResult {
    scan_subagents_root(
        &parent_work_dir.join("subagents"),
        SubagentOrigin::Instance,
    )
}

/// Scan one `subagents/` root with a fixed origin. Missing/empty → ok empty.
fn scan_subagents_root(root: &Path, origin: SubagentOrigin) -> SubagentScanResult {
    if !root.exists() {
        return SubagentScanResult::default();
    }
    if !root.is_dir() {
        return SubagentScanResult {
            entries: Vec::new(),
            errors: vec![SubagentLoadError {
                name: None,
                path: root.to_path_buf(),
                message: "subagents path exists but is not a directory".into(),
            }],
        };
    }

    let mut dirs: Vec<PathBuf> = Vec::new();
    let read = match fs::read_dir(root) {
        Ok(rd) => rd,
        Err(e) => {
            return SubagentScanResult {
                entries: Vec::new(),
                errors: vec![SubagentLoadError {
                    name: None,
                    path: root.to_path_buf(),
                    message: format!("failed to read subagents dir: {e}"),
                }],
            };
        }
    };
    for entry in read {
        match entry {
            Ok(ent) => {
                let path = ent.path();
                if path.is_dir() {
                    dirs.push(path);
                }
            }
            Err(e) => {
                return SubagentScanResult {
                    entries: Vec::new(),
                    errors: vec![SubagentLoadError {
                        name: None,
                        path: root.to_path_buf(),
                        message: format!("failed to read subagents entry: {e}"),
                    }],
                };
            }
        }
    }
    dirs.sort();
    register_subagent_dirs(dirs, origin)
}

/// Merge package + instance scans. Same name → **instance overrides package** (D2).
///
/// One exception, and it is the runtime's own handwriting: an instance entry
/// that is still the unmodified platform default (D18) never shadows a package
/// definition of the same name — otherwise the seed written on first boot would
/// make a later package-declared `subagents/chat/` dead code forever. Edit the
/// seeded copy and it is an ordinary instance definition again.
pub fn merge_subagent_scans(
    package: SubagentScanResult,
    instance: SubagentScanResult,
) -> SubagentScanResult {
    let mut by_name: HashMap<String, SubagentEntry> = HashMap::new();
    for e in package.entries {
        by_name.insert(e.name.clone(), e);
    }
    for e in instance.entries {
        if e.platform_default && by_name.contains_key(&e.name) {
            tracing::info!(
                name = %e.name,
                "ADR-135 D18: package definition wins over the unmodified platform default seed"
            );
            continue;
        }
        by_name.insert(e.name.clone(), e);
    }
    let mut entries: Vec<SubagentEntry> = by_name.into_values().collect();
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let mut errors = package.errors;
    errors.extend(instance.errors);
    SubagentScanResult { entries, errors }
}

/// Register an already-collected list of child package directories (one level).
pub(crate) fn register_subagent_dirs(
    mut dirs: Vec<PathBuf>,
    origin: SubagentOrigin,
) -> SubagentScanResult {
    dirs.sort();
    let mut result = SubagentScanResult::default();
    let mut seen: HashMap<String, PathBuf> = HashMap::new();

    for dir in dirs {
        let dir_name = match dir.file_name().and_then(|s| s.to_str()) {
            Some(s) => s.to_string(),
            None => {
                result.errors.push(SubagentLoadError {
                    name: None,
                    path: dir,
                    message: "subagent directory name is not valid UTF-8".into(),
                });
                continue;
            }
        };

        // Instance root may contain only workspace/ leftovers — require a manifest.
        if origin == SubagentOrigin::Instance && !dir.join("manifest.toml").is_file() {
            continue;
        }

        let name = match normalize_subagent_name(&dir_name) {
            Ok(n) => n,
            Err(message) => {
                result.errors.push(SubagentLoadError {
                    name: None,
                    path: dir,
                    message,
                });
                continue;
            }
        };

        if let Some(prev) = seen.get(&name) {
            result.errors.push(SubagentLoadError {
                name: Some(name),
                path: dir,
                message: format!(
                    "duplicate subagent name (case-folded); first seen at {}",
                    prev.display()
                ),
            });
            continue;
        }

        match load_subagent_entry(&dir, &name, &dir_name, origin) {
            Ok(entry) => {
                seen.insert(name, dir.clone());
                result.entries.push(entry);
            }
            Err(message) => {
                result.errors.push(SubagentLoadError {
                    name: Some(name),
                    path: dir,
                    message,
                });
            }
        }
    }

    result
}

fn load_subagent_entry(
    dir: &Path,
    name: &str,
    dir_name: &str,
    origin: SubagentOrigin,
) -> Result<SubagentEntry, String> {
    let manifest = load_manifest(dir).map_err(|e| e.to_string())?;
    manifest.validate().map_err(|e| e.to_string())?;
    let mut entry = entry_from_manifest(manifest, name, dir_name, dir.to_path_buf(), origin);
    entry.platform_default =
        origin == SubagentOrigin::Instance && is_unmodified_platform_default(dir);
    Ok(entry)
}

/// ADR-135 D10: at most this many capabilities listed per subagent in prompts.
pub const CAPABILITY_INJECT_CAP: usize = 20;
/// Soft ceiling for the whole "available subagents" prompt block (chars).
pub const SUBAGENTS_PROMPT_BUDGET_CHARS: usize = 6_000;
/// Truncate each capability / agent description to this many chars.
pub const DESCRIPTION_TRUNCATE_CHARS: usize = 200;

/// ADR-135 D21 R3: the execute agent MUST NOT address the chat agent, so the
/// chat definition is never advertised as a callable `subagent:<name>` — not in
/// the prompt block, not in the `intent_send` tool description.
fn callable_subagents(scan: &SubagentScanResult) -> impl Iterator<Item = &SubagentEntry> {
    scan.entries
        .iter()
        .filter(|e| e.agent_role != AgentRole::Chat)
}

/// Format the primary-agent system-prompt block (ADR-135 D10 / P1).
///
/// Returns `None` when there is nothing to show (no successful entries).
/// Load errors are **not** embedded here — callers log them separately and
/// surface them on the panel (P3).
pub fn format_available_subagents_block(scan: &SubagentScanResult) -> Option<String> {
    let mut entries = callable_subagents(scan).peekable();
    entries.peek()?;
    let mut out = String::from(
        "## Available subagents\n\
         In-package specialists addressed as `subagent:<name>` via `intent_send`.\n\
         A `subagent:` call returns the specialist's reply in the same tool result.\n",
    );
    let mut truncated = false;
    for entry in entries {
        if out.len() >= SUBAGENTS_PROMPT_BUDGET_CHARS {
            truncated = true;
            break;
        }
        let role = entry
            .role
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(entry.display_name.as_str());
        let desc = truncate_chars(&entry.description, DESCRIPTION_TRUNCATE_CHARS);
        out.push_str(&format!(
            "\n### subagent:{}\n- display: {}\n- role: {}\n- description: {}\n",
            entry.name, entry.display_name, role, desc
        ));
        if entry.capabilities.is_empty() {
            out.push_str("- capabilities: []\n");
            continue;
        }
        out.push_str("- capabilities:\n");
        let caps: Vec<_> = entry.capabilities.iter().take(CAPABILITY_INJECT_CAP).collect();
        if entry.capabilities.len() > CAPABILITY_INJECT_CAP {
            truncated = true;
        }
        for cap in caps {
            if out.len() >= SUBAGENTS_PROMPT_BUDGET_CHARS {
                truncated = true;
                break;
            }
            let cdesc = truncate_chars(&cap.description, DESCRIPTION_TRUNCATE_CHARS);
            out.push_str(&format!("  - `{}`: {}\n", cap.action, cdesc));
        }
    }
    if truncated {
        out.push_str("\n(truncated: true — capability / length budget reached)\n");
    }
    Some(out)
}

/// Suffix appended to the `intent_send` tool description (same source as the
/// prompt block — one truth, ADR-135 §5).
pub fn format_subagents_tool_catalog(scan: &SubagentScanResult) -> Option<String> {
    let mut entries = callable_subagents(scan).peekable();
    entries.peek()?;
    let mut out = String::from(
        " In-package subagents (ADR-135; `subagent:<name>` returns the reply in this tool call):",
    );
    for entry in entries {
        let caps: Vec<&str> = entry
            .capabilities
            .iter()
            .take(CAPABILITY_INJECT_CAP)
            .map(|c| c.action.as_str())
            .collect();
        let cap_list = if caps.is_empty() {
            "capabilities: []".to_string()
        } else {
            format!("actions: [{}]", caps.join(", "))
        };
        out.push_str(&format!(" `subagent:{}` ({}; {});", entry.name, entry.display_name, cap_list));
    }
    Some(out)
}

/// When `[subagents] enabled`, scan package + instance roots and build projections.
///
/// Disabled → empty (zero behavior change). `parent_work_dir` may be `None`
/// when only the package root is available (tests / prompt hot-reload without
/// a live work_dir).
pub fn prepare_subagents_for_boot(
    package_dir: &Path,
    parent_work_dir: Option<&Path>,
    cfg: &acowork_core::SubagentsConfig,
) -> PreparedSubagents {
    if !cfg.enabled {
        return PreparedSubagents::default();
    }
    let package = scan_subagents(package_dir);
    let instance = parent_work_dir
        .map(scan_instance_subagents)
        .unwrap_or_default();
    let scan = merge_subagent_scans(package, instance);
    for err in &scan.errors {
        tracing::warn!(
            name = ?err.name,
            path = %err.path.display(),
            message = %err.message,
            "ADR-135: subagent load error (not registered)"
        );
    }
    tracing::info!(
        entries = scan.entries.len(),
        errors = scan.errors.len(),
        host_idle_secs = cfg.host_idle_secs_or_default(),
        max_live_hosts = cfg.max_live_hosts_or_default(),
        "ADR-135: subagents scanned (package + instance)"
    );
    let prompt_block = format_available_subagents_block(&scan);
    let tool_catalog = format_subagents_tool_catalog(&scan);
    PreparedSubagents {
        scan,
        prompt_block,
        tool_catalog,
    }
}

/// ADR-135 D18: the platform's default chat agent definition, written into the
/// agent's own `{work_dir}/subagents/chat/` when no chat definition exists.
///
/// Materialized on disk (instead of a synthetic in-memory entry) so the host
/// builders read manifest + prompts exactly like any other subagent. Returns
/// `Ok(true)` when it seeded, `Ok(false)` when the package or the instance
/// already declares a chat agent.
pub fn seed_default_chat_agent(package_dir: &Path, parent_work_dir: &Path) -> std::io::Result<bool> {
    let declared = scan_subagents(package_dir)
        .entries
        .into_iter()
        .chain(scan_instance_subagents(parent_work_dir).entries)
        .any(|e| e.agent_role == AgentRole::Chat);
    if declared {
        return Ok(false);
    }
    let dir = parent_work_dir.join("subagents").join(CHAT_SUBAGENT_NAME);
    fs::create_dir_all(dir.join("prompts"))?;
    fs::write(dir.join("manifest.toml"), DEFAULT_CHAT_AGENT_MANIFEST)?;
    fs::write(dir.join("prompts").join("chat.md"), DEFAULT_CHAT_AGENT_PROMPT)?;
    fs::write(dir.join(PLATFORM_DEFAULT_MARKER), "")?;
    tracing::info!(
        path = %dir.display(),
        "ADR-135 D18: seeded the platform default chat agent"
    );
    Ok(true)
}

/// Marks a seeded definition as the runtime's own handwriting (D18), so
/// [`merge_subagent_scans`] can tell it apart from an instance definition a
/// human (or `self_evolve`) put there.
const PLATFORM_DEFAULT_MARKER: &str = ".platform-default";

/// Is `dir` a seeded platform default nobody has touched?
///
/// Marker **and** byte-identical files: an edited prompt is a deliberate choice
/// and must win over the package like any other instance definition (D2). The
/// bytes are compared rather than trusted from the marker alone for exactly
/// that reason — a stale marker must never outrank a human edit.
fn is_unmodified_platform_default(dir: &Path) -> bool {
    if !dir.join(PLATFORM_DEFAULT_MARKER).is_file() {
        return false;
    }
    let same = |rel: &str, expected: &str| {
        fs::read_to_string(dir.join(rel)).is_ok_and(|got| got == expected)
    };
    same("manifest.toml", DEFAULT_CHAT_AGENT_MANIFEST)
        && same("prompts/chat.md", DEFAULT_CHAT_AGENT_PROMPT)
}

/// Platform default chat agent manifest (ADR-135 D18). `role` stays the human
/// job title — the orchestration role comes from the position (D17).
const DEFAULT_CHAT_AGENT_MANIFEST: &str = r#"agent_id = "com.acowork.chat"
version = "1.0.0"
name = "Chat"
role = "Chat"
description = "Answers people on this bot's behalf; delegates any work with a side effect."
author = "ACowork"
runtime_version = "0.1.0"
"#;

/// Platform default chat agent prompt (ADR-135 §9.3 + D19 + D30).
const DEFAULT_CHAT_AGENT_PROMPT: &str = include_str!("default_chat_agent.md");

/// Boot-time subagent projection (P1).
#[derive(Debug, Clone, Default)]
pub struct PreparedSubagents {
    pub scan: SubagentScanResult,
    pub prompt_block: Option<String>,
    pub tool_catalog: Option<String>,
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// ADR-135 D10: if `action` names a capability with `input_schema`, validate
/// `params` before in-process dispatch. Unknown actions / schema-less caps pass.
///
/// Covers the common capability shape (`type: object`, `required`,
/// `properties.*.type`) without a JSON Schema crate — enough to catch the
/// missing-field / wrong-type failures the ADR calls out.
pub fn validate_subagent_params(
    entry: &SubagentEntry,
    action: &str,
    params: &serde_json::Value,
) -> Result<(), String> {
    let Some(cap) = entry.capabilities.iter().find(|c| c.action == action) else {
        return Ok(());
    };
    let Some(schema) = cap.input_schema.as_ref() else {
        return Ok(());
    };
    validate_against_simple_schema(params, schema, "params")
}

fn validate_against_simple_schema(
    instance: &serde_json::Value,
    schema: &serde_json::Value,
    path: &str,
) -> Result<(), String> {
    if let Some(types) = schema_type_list(schema)
        && !types.iter().any(|t| value_matches_type(instance, t))
    {
        return Err(format!(
            "{path}: expected type {}, got {}",
            types.join("|"),
            json_type_name(instance)
        ));
    }

    if let Some(required) = schema.get("required").and_then(|v| v.as_array()) {
        let obj = instance.as_object().ok_or_else(|| {
            format!("{path}: schema requires an object (required fields present)")
        })?;
        for key in required {
            let Some(name) = key.as_str() else { continue };
            if !obj.contains_key(name) {
                return Err(format!("{path}: missing required field '{name}'"));
            }
        }
    }

    if let Some(props) = schema.get("properties").and_then(|v| v.as_object())
        && let Some(obj) = instance.as_object()
    {
        for (key, prop_schema) in props {
            if let Some(val) = obj.get(key) {
                validate_against_simple_schema(val, prop_schema, &format!("{path}.{key}"))?;
            }
        }
    }

    if let Some(items) = schema.get("items")
        && let Some(arr) = instance.as_array()
    {
        for (i, item) in arr.iter().enumerate() {
            validate_against_simple_schema(item, items, &format!("{path}[{i}]"))?;
        }
    }

    Ok(())
}

fn schema_type_list(schema: &serde_json::Value) -> Option<Vec<&str>> {
    match schema.get("type") {
        Some(serde_json::Value::String(s)) => Some(vec![s.as_str()]),
        Some(serde_json::Value::Array(arr)) => {
            let list: Vec<&str> = arr.iter().filter_map(|v| v.as_str()).collect();
            if list.is_empty() {
                None
            } else {
                Some(list)
            }
        }
        _ => None,
    }
}

fn value_matches_type(v: &serde_json::Value, ty: &str) -> bool {
    match ty {
        "object" => v.is_object(),
        "array" => v.is_array(),
        "string" => v.is_string(),
        "boolean" => v.is_boolean(),
        "null" => v.is_null(),
        "number" => v.is_number(),
        "integer" => v.as_i64().is_some() || v.as_u64().is_some(),
        _ => true, // unknown type keyword — do not reject
    }
}

fn json_type_name(v: &serde_json::Value) -> &'static str {
    match v {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

fn entry_from_manifest(
    manifest: AgentManifest,
    name: &str,
    dir_name: &str,
    package_dir: PathBuf,
    origin: SubagentOrigin,
) -> SubagentEntry {
    let agent_role = AgentRole::of_subagent(name);
    let dropped_tools: Vec<String> = manifest
        .builtin_tool_names()
        .into_iter()
        .filter(|n| super::subagent_host::is_role_forbidden_tool(agent_role, n))
        .collect();
    let mut capabilities: Vec<SubagentCapabilitySummary> = manifest
        .capabilities
        .iter()
        .map(|(action, def)| SubagentCapabilitySummary {
            action: action.clone(),
            description: def.description.clone(),
            has_input_schema: def.input_schema.is_some(),
            has_output_schema: def.output_schema.is_some(),
            skills: def.skills.clone(),
            input_schema: def.input_schema.clone(),
        })
        .collect();
    capabilities.sort_by(|a, b| a.action.cmp(&b.action));

    SubagentEntry {
        name: name.to_string(),
        dir_name: dir_name.to_string(),
        package_dir,
        origin,
        agent_id: manifest.agent_id,
        display_name: manifest.name,
        role: manifest.role,
        agent_role,
        description: manifest.description,
        capabilities,
        platform_default: false,
        dropped_tools,
    }
}

/// Child host work_dir (ADR-135 D9): `{parent}/subagents/<name>/workspace`.
pub fn subagent_workspace_dir(parent_work_dir: &Path, name: &str) -> PathBuf {
    parent_work_dir.join("subagents").join(name).join("workspace")
}

/// Instance definition root: `{parent}/subagents/<name>/`.
pub fn subagent_instance_definition_dir(parent_work_dir: &Path, name: &str) -> PathBuf {
    parent_work_dir.join("subagents").join(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_pkg() -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "acowork-subagent-scan-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_child(pkg: &Path, dir_name: &str, manifest_body: &str) -> PathBuf {
        let child = pkg.join("subagents").join(dir_name);
        fs::create_dir_all(&child).unwrap();
        fs::write(child.join("manifest.toml"), manifest_body).unwrap();
        child
    }

    fn minimal_manifest(agent_id: &str, name: &str) -> String {
        format!(
            r#"
agent_id = "{agent_id}"
version = "1.0.0"
name = "{name}"
description = "test child"
author = "test"
runtime_version = "0.1.0"
"#
        )
    }

    fn minimal_with_cap(agent_id: &str, name: &str) -> String {
        format!(
            r#"
agent_id = "{agent_id}"
version = "1.0.0"
name = "{name}"
description = "test child"
author = "test"
runtime_version = "0.1.0"

[capabilities.research]
description = "Look things up"
"#
        )
    }

    #[test]
    fn d10_validate_params_required_and_types() {
        let entry = SubagentEntry {
            name: "researcher".into(),
            dir_name: "researcher".into(),
            package_dir: PathBuf::from("/tmp/x"),
            origin: SubagentOrigin::Package,
            agent_id: "com.test.x".into(),
            display_name: "X".into(),
            role: None,
            agent_role: AgentRole::Worker,
            description: "d".into(),
            capabilities: vec![SubagentCapabilitySummary {
                action: "research".into(),
                description: "Look up".into(),
                has_input_schema: true,
                has_output_schema: false,
                skills: vec![],
                input_schema: Some(serde_json::json!({
                    "type": "object",
                    "required": ["q"],
                    "properties": {
                        "q": { "type": "string" },
                        "limit": { "type": "integer" }
                    }
                })),
            }],
            platform_default: false,
            dropped_tools: vec![],
        };
        assert!(validate_subagent_params(
            &entry,
            "research",
            &serde_json::json!({"q": "hi", "limit": 3})
        )
        .is_ok());
        assert!(validate_subagent_params(&entry, "research", &serde_json::json!({}))
            .unwrap_err()
            .contains("missing required"));
        assert!(validate_subagent_params(
            &entry,
            "research",
            &serde_json::json!({"q": 1})
        )
        .unwrap_err()
            .contains("expected type string"));
        // Unknown action / no schema → ok
        assert!(validate_subagent_params(&entry, "other", &serde_json::json!({})).is_ok());
    }

    #[test]
    fn normalize_accepts_folded_charset() {
        assert_eq!(normalize_subagent_name("Researcher").unwrap(), "researcher");
        assert_eq!(normalize_subagent_name("a_b-1").unwrap(), "a_b-1");
    }

    #[test]
    fn normalize_rejects_invalid() {
        assert!(normalize_subagent_name("").is_err());
        assert!(normalize_subagent_name("has space").is_err());
        assert!(normalize_subagent_name("ünicode").is_err());
        assert!(normalize_subagent_name(&"x".repeat(33)).is_err());
    }

    #[test]
    fn missing_subagents_dir_is_empty_ok() {
        let pkg = temp_pkg();
        let r = scan_subagents(&pkg);
        assert!(r.is_empty());
    }

    #[test]
    fn empty_subagents_dir_is_empty_ok() {
        let pkg = temp_pkg();
        fs::create_dir_all(pkg.join("subagents")).unwrap();
        let r = scan_subagents(&pkg);
        assert!(r.entries.is_empty());
        assert!(r.errors.is_empty());
    }

    #[test]
    fn loads_valid_child_and_capabilities() {
        let pkg = temp_pkg();
        write_child(
            &pkg,
            "researcher",
            &minimal_with_cap("com.test.researcher", "Researcher"),
        );
        let r = scan_subagents(&pkg);
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert_eq!(r.entries.len(), 1);
        let e = &r.entries[0];
        assert_eq!(e.name, "researcher");
        assert_eq!(e.agent_id, "com.test.researcher");
        assert_eq!(e.capabilities.len(), 1);
        assert_eq!(e.capabilities[0].action, "research");
        assert_eq!(e.capabilities[0].description, "Look things up");
    }

    #[test]
    fn bad_manifest_becomes_error_not_silent() {
        let pkg = temp_pkg();
        write_child(&pkg, "broken", "not = valid = toml {{{");
        let r = scan_subagents(&pkg);
        assert!(r.entries.is_empty());
        assert_eq!(r.errors.len(), 1);
        assert_eq!(r.errors[0].name.as_deref(), Some("broken"));
    }

    #[test]
    fn invalid_dir_name_is_error() {
        let pkg = temp_pkg();
        write_child(
            &pkg,
            "Bad Name",
            &minimal_manifest("com.test.bad", "Bad"),
        );
        let r = scan_subagents(&pkg);
        assert!(r.entries.is_empty());
        assert_eq!(r.errors.len(), 1);
        assert!(r.errors[0].message.contains("must match"));
    }

    #[test]
    fn case_folded_duplicate_rejected() {
        // Two separate parents so Windows (case-insensitive) can hold both
        // directory names; register_subagent_dirs still case-folds them equal.
        let a_root = temp_pkg();
        let b_root = temp_pkg();
        let a = a_root.join("Reviewer");
        let b = b_root.join("reviewer");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(
            a.join("manifest.toml"),
            minimal_manifest("com.test.reviewer.a", "A"),
        )
        .unwrap();
        fs::write(
            b.join("manifest.toml"),
            minimal_manifest("com.test.reviewer.b", "B"),
        )
        .unwrap();

        let r = register_subagent_dirs(vec![a, b], SubagentOrigin::Package);
        assert_eq!(r.entries.len(), 1, "first wins: {:?}", r.entries);
        assert_eq!(r.entries[0].name, "reviewer");
        assert_eq!(r.errors.len(), 1);
        assert!(r.errors[0].message.contains("duplicate"));
        assert_eq!(r.errors[0].name.as_deref(), Some("reviewer"));
    }

    #[test]
    fn nested_subagents_are_not_scanned() {
        let pkg = temp_pkg();
        let child = write_child(
            &pkg,
            "parentish",
            &minimal_manifest("com.test.parentish", "Parentish"),
        );
        // Nested tree that would be a subagent-of-subagent — ignored (D6).
        let nested = child.join("subagents").join("nested");
        fs::create_dir_all(&nested).unwrap();
        fs::write(
            nested.join("manifest.toml"),
            minimal_manifest("com.test.nested", "Nested"),
        )
        .unwrap();

        let r = scan_subagents(&pkg);
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert_eq!(r.entries.len(), 1);
        assert_eq!(r.entries[0].name, "parentish");
        assert!(!r.entries.iter().any(|e| e.name == "nested"));
    }

    #[test]
    fn instance_overrides_package_same_name() {
        let pkg = temp_pkg();
        write_child(
            &pkg,
            "researcher",
            &minimal_manifest("com.test.pkg", "PkgResearcher"),
        );
        let work = temp_pkg();
        let inst = work.join("subagents").join("researcher");
        fs::create_dir_all(&inst).unwrap();
        fs::write(
            inst.join("manifest.toml"),
            minimal_manifest("com.test.inst", "InstResearcher"),
        )
        .unwrap();

        let cfg = acowork_core::SubagentsConfig {
            enabled: true,
            ..Default::default()
        };
        let prep = prepare_subagents_for_boot(&pkg, Some(&work), &cfg);
        assert_eq!(prep.scan.entries.len(), 1);
        let e = &prep.scan.entries[0];
        assert_eq!(e.name, "researcher");
        assert_eq!(e.origin, SubagentOrigin::Instance);
        assert_eq!(e.agent_id, "com.test.inst");
        assert_eq!(e.display_name, "InstResearcher");
    }

    #[test]
    fn instance_only_and_package_only_merge() {
        let pkg = temp_pkg();
        write_child(
            &pkg,
            "alpha",
            &minimal_manifest("com.test.alpha", "Alpha"),
        );
        let work = temp_pkg();
        let inst = work.join("subagents").join("beta");
        fs::create_dir_all(&inst).unwrap();
        fs::write(
            inst.join("manifest.toml"),
            minimal_manifest("com.test.beta", "Beta"),
        )
        .unwrap();

        let cfg = acowork_core::SubagentsConfig {
            enabled: true,
            ..Default::default()
        };
        let prep = prepare_subagents_for_boot(&pkg, Some(&work), &cfg);
        let names: Vec<_> = prep.scan.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["alpha", "beta"]);
        assert_eq!(
            prep.scan.entries[0].origin,
            SubagentOrigin::Package
        );
        assert_eq!(
            prep.scan.entries[1].origin,
            SubagentOrigin::Instance
        );
    }

    #[test]
    fn workspace_dir_helper_ends_with_workspace() {
        let p = subagent_workspace_dir(Path::new("/parent"), "researcher");
        assert!(p.ends_with("subagents/researcher/workspace") || p.ends_with(r"subagents\researcher\workspace"));
    }

    #[test]
    fn prepare_disabled_is_noop() {
        let pkg = temp_pkg();
        write_child(
            &pkg,
            "researcher",
            &minimal_with_cap("com.test.researcher", "Researcher"),
        );
        let prep = prepare_subagents_for_boot(
            &pkg,
            None,
            &acowork_core::SubagentsConfig::default(),
        );
        assert!(prep.scan.is_empty());
        assert!(prep.prompt_block.is_none());
        assert!(prep.tool_catalog.is_none());
    }

    #[test]
    fn prepare_enabled_builds_prompt_and_catalog() {
        let pkg = temp_pkg();
        write_child(
            &pkg,
            "researcher",
            &minimal_with_cap("com.test.researcher", "Researcher"),
        );
        let cfg = acowork_core::SubagentsConfig {
            enabled: true,
            ..Default::default()
        };
        let prep = prepare_subagents_for_boot(&pkg, None, &cfg);
        assert_eq!(prep.scan.entries.len(), 1);
        let block = prep.prompt_block.expect("prompt block");
        assert!(block.contains("subagent:researcher"));
        assert!(block.contains("research"));
        let catalog = prep.tool_catalog.expect("tool catalog");
        assert!(catalog.contains("subagent:researcher"));
    }

    #[test]
    fn d17_role_is_derived_from_position() {
        let pkg = temp_pkg();
        write_child(&pkg, "chat", &minimal_manifest("com.test.chat", "Chat"));
        write_child(
            &pkg,
            "researcher",
            &minimal_with_cap("com.test.researcher", "Researcher"),
        );
        let scan = scan_subagents(&pkg);
        assert!(scan.errors.is_empty(), "{:?}", scan.errors);
        let chat = scan.entries.iter().find(|e| e.name == "chat").expect("chat");
        assert_eq!(chat.agent_role, AgentRole::Chat);
        let worker = scan
            .entries
            .iter()
            .find(|e| e.name == "researcher")
            .expect("researcher");
        assert_eq!(worker.agent_role, AgentRole::Worker);
    }

    #[test]
    fn d19_a_declared_tool_the_role_drops_is_named_on_the_entry() {
        // ADR-135 D19: the forbidden face wins over every source, silently. A
        // chat definition that declares `shell` runs without it; the entry says
        // so, which is the only thing Setup has to warn from.
        let pkg = temp_pkg();
        let chat = format!(
            "{}\n[[tools]]\nname = \"shell\"\n\n[[tools]]\nname = \"file_write\"\n\n[[tools]]\nname = \"chat_history_read\"\n",
            minimal_manifest("com.test.chat", "Chat")
        );
        write_child(&pkg, "chat", &chat);
        write_child(&pkg, "researcher", &minimal_manifest("com.test.r", "R"));
        let scan = scan_subagents(&pkg);
        assert!(scan.errors.is_empty(), "{:?}", scan.errors);
        let chat = scan.entries.iter().find(|e| e.name == "chat").expect("chat");
        assert_eq!(chat.dropped_tools, vec!["shell", "file_write"]);
        // A definition that declares only what its role keeps has nothing to
        // report — the list is what was LOST, not the tool list.
        let worker = scan
            .entries
            .iter()
            .find(|e| e.name == "researcher")
            .expect("researcher");
        assert!(worker.dropped_tools.is_empty());
    }

    #[test]
    fn d21_r3_chat_is_not_advertised_as_a_callable_subagent() {
        let pkg = temp_pkg();
        write_child(&pkg, "chat", &minimal_manifest("com.test.chat", "Chat"));
        let scan = scan_subagents(&pkg);
        assert_eq!(scan.entries.len(), 1);
        assert!(format_available_subagents_block(&scan).is_none());
        assert!(format_subagents_tool_catalog(&scan).is_none());
    }

    #[test]
    fn d22_receipt_row_answers_a_delegating_turn_and_names_no_id() {
        // Model answered: its own words, trimmed.
        assert_eq!(
            chat_turn_row_text("  马上看  ", true).as_deref(),
            Some("马上看")
        );
        // Silence after delegating: the runtime owes the group a line.
        let receipt = chat_turn_row_text("   ", true).expect("receipt row");
        assert_eq!(receipt, CHAT_RECEIPT_TEXT);
        assert!(
            !receipt.chars().any(|c| c.is_ascii_digit()),
            "the receipt must carry no id: {receipt}"
        );
        // Silence without delegating: nothing to say, write nothing.
        assert!(chat_turn_row_text("", false).is_none());
    }

    #[test]
    fn d18_default_chat_agent_is_seeded_only_when_absent() {
        let pkg = temp_pkg();
        let work = temp_pkg();
        assert!(seed_default_chat_agent(&pkg, &work).unwrap());

        let cfg = acowork_core::SubagentsConfig {
            enabled: true,
            ..Default::default()
        };
        let prep = prepare_subagents_for_boot(&pkg, Some(&work), &cfg);
        let chats: Vec<_> = prep
            .scan
            .entries
            .iter()
            .filter(|e| e.agent_role == AgentRole::Chat)
            .collect();
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].name, CHAT_SUBAGENT_NAME);
        // Re-running does nothing, and a package that declares its own chat
        // agent is never overwritten.
        assert!(!seed_default_chat_agent(&pkg, &work).unwrap());

        let pkg2 = temp_pkg();
        write_child(&pkg2, "chat", &minimal_manifest("com.test.chat", "Chat"));
        let work2 = temp_pkg();
        assert!(!seed_default_chat_agent(&pkg2, &work2).unwrap());
        assert!(!work2.join("subagents").join("chat").exists());
    }

    #[test]
    fn d18_seeded_default_never_shadows_a_package_chat_definition() {
        let cfg = acowork_core::SubagentsConfig {
            enabled: true,
            ..Default::default()
        };
        let pkg = temp_pkg();
        let work = temp_pkg();
        // First boot: the package declares no chat agent, so the platform seeds
        // its default into the instance layer.
        assert!(seed_default_chat_agent(&pkg, &work).unwrap());

        // A later package upgrade ships `subagents/chat/`. The runtime's own
        // handwriting must not outrank it, or the shipped definition is dead.
        write_child(&pkg, "chat", &minimal_manifest("com.test.chat", "PkgChat"));
        let chats = chat_entries(&pkg, &work, &cfg);
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].origin, SubagentOrigin::Package);
        assert!(!chats[0].platform_default);

        // Edit the seeded copy and it stops being the platform default: D2's
        // instance-overrides-package applies unchanged.
        let seeded = work.join("subagents").join("chat");
        fs::write(seeded.join("prompts").join("chat.md"), "custom prompt").unwrap();
        let chats = chat_entries(&pkg, &work, &cfg);
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].origin, SubagentOrigin::Instance);
        assert_eq!(chats[0].display_name, "Chat");
    }

    /// The merged chat-role entries a boot would register for this pair of roots.
    fn chat_entries(
        pkg: &Path,
        work: &Path,
        cfg: &acowork_core::SubagentsConfig,
    ) -> Vec<SubagentEntry> {
        prepare_subagents_for_boot(pkg, Some(work), cfg)
            .scan
            .entries
            .into_iter()
            .filter(|e| e.agent_role == AgentRole::Chat)
            .collect()
    }

    #[test]
    fn validation_failure_is_error() {
        let pkg = temp_pkg();
        // agent_id must be reverse-domain
        write_child(
            &pkg,
            "nodot",
            r#"
agent_id = "nodot"
version = "1.0.0"
name = "NoDot"
description = "x"
author = "t"
runtime_version = "0.1.0"
"#,
        );
        let r = scan_subagents(&pkg);
        assert!(r.entries.is_empty());
        assert_eq!(r.errors.len(), 1);
        assert!(
            r.errors[0].message.to_lowercase().contains("agent_id")
                || r.errors[0].message.contains("reverse-domain"),
            "{:?}",
            r.errors[0]
        );
    }

    /// ADR-135 P0 / D13 R7: print scan ΔRSS for local calibration.
    /// Run: `cargo test -p acowork-runtime p0_scan_rss_calibration -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn p0_scan_rss_calibration() {
        let pkg = temp_pkg();
        for i in 0..8 {
            write_child(
                &pkg,
                &format!("child_{i}"),
                &minimal_with_cap(&format!("com.test.child{i}"), &format!("Child {i}")),
            );
        }
        let before = process_rss_bytes();
        let r = scan_subagents(&pkg);
        let after = process_rss_bytes();
        assert_eq!(r.entries.len(), 8);
        eprintln!(
            "ADR-135 P0 scan calibration: entries={} errors={} rss_before={:?} rss_after={:?} delta_bytes={:?}",
            r.entries.len(),
            r.errors.len(),
            before,
            after,
            before.zip(after).map(|(b, a)| a.saturating_sub(b))
        );
    }

    fn process_rss_bytes() -> Option<u64> {
        #[cfg(target_os = "linux")]
        {
            let status = fs::read_to_string("/proc/self/status").ok()?;
            for line in status.lines() {
                if let Some(rest) = line.strip_prefix("VmRSS:") {
                    let kb: u64 = rest
                        .split_whitespace()
                        .next()?
                        .parse()
                        .ok()?;
                    return Some(kb.saturating_mul(1024));
                }
            }
            None
        }
        #[cfg(windows)]
        {
            // WorkingSet64 of this process — sample for scan Δ only.
            // Idle Runtime (sample A): `dev/common/adr135-p0-memory.ps1`.
            let pid = std::process::id();
            let out = std::process::Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    &format!("(Get-Process -Id {pid}).WorkingSet64"),
                ])
                .output()
                .ok()?;
            if !out.status.success() {
                return None;
            }
            let s = String::from_utf8_lossy(&out.stdout);
            s.trim().parse().ok()
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            None
        }
    }
}
