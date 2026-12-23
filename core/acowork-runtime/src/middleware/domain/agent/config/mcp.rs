//! Per-agent MCP server config (`agent_mcp.json`) — dual-list catalog/local,
//! find support (ADR-124), and catalog/active persistence helpers.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use acowork_core::manifest::McpServerDecl;
use acowork_core::protocol::McpServerConfigDef;

/// Per-agent MCP config with dual-list format.
///
/// `catalog` is managed by Gateway (pushed via RuntimeConfigUpdate).
/// `local` is managed by the `self_evolve` tool (install_mcp / uninstall_mcp).
/// Both lists are merged at startup and when applying MCP connections.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AgentMcpConfig {
    /// Gateway-managed catalog MCPs (pushed via RuntimeConfigUpdate).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub catalog: Vec<McpServerConfigDef>,
    /// Agent-installed local MCPs (managed by the `self_evolve` tool).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local: Vec<McpServerConfigDef>,
    /// ADR-? / Win11-MCP-ToolsBugFix: user-selected subset of catalog names that
    /// are **active** for this agent. This is the field persisted by
    /// `PUT /agents/{id}/mcp-servers` (per-agent activation toggle in the
    /// Desktop Tools panel).
    ///
    /// **`None` means "no choice has been recorded yet", and therefore
    /// *nothing* is active** — exactly like `Some(vec![])`. It is not a
    /// legacy spelling of "everything active": [`Self::active_server_names`]
    /// is the single definition of this field's meaning and it returns an
    /// empty list for `None`. The only code that gives a fresh file a
    /// non-empty active set is the one-shot `auto_activate` application
    /// (see [`AgentMcpConfig::auto_activated`]), which materializes the
    /// result as `Some(_)` so the user's later choice is never clobbered.
    ///
    /// Anything that needs "everything active" must build that list
    /// explicitly from `merged()` rather than reading `None` as a synonym
    /// for it — reading it that way silently turns every catalog server on
    /// for an agent whose file predates the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_names: Option<Vec<String>>,
    /// MCP servers the **package author** recommends (ADR-104), projected
    /// verbatim from `manifest.toml`'s `[[mcp_servers]]` on every Runtime
    /// start.
    ///
    /// This list is a *projection*, not state: it is rewritten from the
    /// manifest each boot (so an upgraded package refreshes its own
    /// recommendations) and it never grants anything. A server in here is
    /// exactly as usable as one the user typed into the Tools panel — it
    /// still has to be installed (preset scans) or activated per agent.
    /// Keeping it out of `catalog` / `local` is what makes "recommended"
    /// survive a user's delete of the catalog entry: the recommendation is
    /// re-derived from the package, the installation is not.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recommended: Vec<McpServerDecl>,
    /// Recommendation keys (`McpServerDecl::key`) the user dismissed with
    /// "ignore" in the Tools panel. Purely a UI state with no runtime
    /// effect: the entry stays in `recommended` (it is manifest-derived and
    /// therefore not ours to delete) and the panel hides it. Kept so
    /// dismissal survives a restart, which is the whole point of a
    /// dismissal.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dismissed: Vec<String>,
    /// Server names the Runtime already consumed a package's
    /// `auto_activate = true` for (manifest field, ADR-104 surface).
    ///
    /// This is the one-shot marker that keeps auto-activation honest:
    /// the server is added to `active_names` the first time it is both
    /// declared and present in the catalog, and it is recorded here.
    /// A user who later unticks it stays unticked — no catalog push or
    /// restart re-adds it, because the name is no longer eligible.
    /// Reinstalling the package (a new projection of the same key) also
    /// does not re-activate: the user's removal is the more recent intent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auto_activated: Vec<String>,
}

/// Result of splitting `active_names` by current availability.
///
/// See [`AgentMcpConfig::active_resolution`] for why this split exists.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveResolution {
    /// Names that are active **and** reachable right now (`active ∩ merged`).
    /// This is the set the runtime connects and must connect.
    pub effective: Vec<String>,
    /// Names the user asked for that are not reachable right now
    /// (`active \ merged`) — usually because the owning app was disabled or
    /// the server was uninstalled. Kept as intent; surfaced so the UI can
    /// explain it and let the user withdraw it explicitly.
    pub unavailable: Vec<String>,
}

impl AgentMcpConfig {
    /// Merge catalog + local into a single flat list for MCP connection.
    /// Local entries take precedence over catalog entries with the same name.
    pub fn merged(&self) -> Vec<McpServerConfigDef> {
        let mut result = self.catalog.clone();
        // Local entries override catalog entries with the same name
        for local_entry in &self.local {
            if let Some(pos) = result.iter().position(|c| c.name == local_entry.name) {
                result[pos] = local_entry.clone();
            } else {
                result.push(local_entry.clone());
            }
        }
        result
    }

    /// Check whether a name exists in either catalog or local.
    pub fn contains_name(&self, name: &str) -> bool {
        self.catalog.iter().any(|c| c.name == name) || self.local.iter().any(|l| l.name == name)
    }

    /// Check whether a name exists in catalog only.
    pub fn is_catalog(&self, name: &str) -> bool {
        self.catalog.iter().any(|c| c.name == name)
    }

    /// Names of servers that should be considered **active** for this agent.
    ///
    /// Resolution order:
    /// 1. If `active_names` is `Some`, return that list verbatim (preserving
    ///    caller's ordering for the Tools panel display).
    /// 2. If `active_names` is `None` (file without the field — initial state
    ///    or legacy migration), return an empty list — no servers are active
    ///    by default. The user must explicitly enable servers via the Tools
    ///    panel.
    ///
    /// `Some(vec![])` therefore means **no servers active** (the user
    /// explicitly unchecked every catalog item).
    pub fn active_server_names(&self) -> Vec<String> {
        match &self.active_names {
            Some(names) => names.clone(),
            None => vec![],
        }
    }

    /// Catalog ∪ local, filtered by `active_server_names()`.
    ///
    /// **This is the single source of truth for "which MCP servers should
    /// be connected for this agent".** All MCP connection code paths
    /// (startup auto-connect, MCP config change watcher, etc.) MUST
    /// go through this method — never `merged()` directly — otherwise
    /// the user's Tools-panel toggles are silently ignored.
    ///
    /// Tool names whose entry appears in `merged()` but not in
    /// `active_server_names()` are filtered out. When
    /// `active_server_names()` is empty (either `None` legacy state or
    /// `Some(vec![])` user-unchecked-everything), the result is empty.
    pub fn active_merged(&self) -> Vec<McpServerConfigDef> {
        let active_names = self.active_server_names();
        let active: std::collections::HashSet<&str> =
            active_names.iter().map(String::as_str).collect();
        self.merged()
            .into_iter()
            .filter(|s| active.contains(s.name.as_str()))
            .collect()
    }

    /// The two halves of `active_names`, split by **current availability**.
    ///
    /// `active_names` records *user intent* ("I want these servers on"), while
    /// `catalog ∪ local` records what this machine can actually reach right
    /// now. Those are different facts with different lifetimes, and conflating
    /// them is what made disabling an app a poison pill:
    ///
    /// - disabling an app is a legitimate platform action, and it removes the
    ///   app's MCP entry from `catalog` (the catalog answers "what is
    ///   available", not "what did the user once pick");
    /// - the user's intent for that agent is **not** withdrawn by it — the app
    ///   may come back, and silently un-ticking a server because its app was
    ///   briefly off would lose the choice;
    /// - but nothing may treat the now-unreachable name as a live server, and
    ///   no unrelated edit may fail because of it.
    ///
    /// So: `effective` is what the runtime connects (`active ∩ merged`),
    /// `unavailable` is the intent kept for later (`active \ merged`). The
    /// second half must be **surfaced**, never silently dropped and never
    /// validated against as if the list were all-new — a client that cannot
    /// see it cannot explain it, and an all-or-nothing check on the whole list
    /// turns one disabled app into "no MCP switch works for this agent".
    pub fn active_resolution(&self) -> ActiveResolution {
        let installed = self.merged();
        let merged: std::collections::HashSet<&str> =
            installed.iter().map(|s| s.name.as_str()).collect();
        let mut effective = Vec::new();
        let mut unavailable = Vec::new();
        for name in self.active_server_names() {
            if merged.contains(name.as_str()) {
                effective.push(name);
            } else {
                unavailable.push(name);
            }
        }
        ActiveResolution {
            effective,
            unavailable,
        }
    }

    /// Manifest-declared tool whitelist per recommended server, as
    /// `server_key -> [tool names]`.
    ///
    /// Consumed by `merge_mcp_tools_config` to seed `agent_mcp_tools.json`:
    /// a server with a non-empty whitelist starts with exactly those tools
    /// enabled (ADR-104 replaced the hardcoded `PM_DEFAULT_ENABLED_TOOLS`
    /// with this package-declared list). A server with no entry, or an
    /// empty whitelist, keeps the previous "everything enabled, user opts
    /// out" baseline — an empty whitelist is "no opinion", not "no tools".
    pub fn recommended_tools_map(&self) -> IndexMap<String, Vec<String>> {
        let mut out: IndexMap<String, Vec<String>> = IndexMap::new();
        for decl in &self.recommended {
            let Some(key) = decl.key() else { continue };
            if decl.tools.is_empty() {
                continue;
            }
            out.insert(key.to_string(), decl.tools.clone());
        }
        out
    }

    /// True when the user dismissed the recommendation with this key.
    pub fn is_dismissed(&self, key: &str) -> bool {
        self.dismissed.iter().any(|d| d == key)
    }

    /// Recommendation with this key, if the package declares one.
    pub fn recommendation(&self, key: &str) -> Option<&McpServerDecl> {
        self.recommended
            .iter()
            .find(|d| d.key() == Some(key))
    }
}

// ── `find` support (ADR-124 §4.4) ──────────────────────────────────────
//
// The Agent's `find` action answers "is this thing installed, where, can I
// remove it" for **one query** — there is deliberately no "list everything"
// mode: the tool catalogue and the skill summaries are already in the
// context, and dumping them again is the context waste the design rejected.

/// What a `find` query is about (ADR-124 §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindKind {
    Mcp,
    Skill,
}

/// Where a matched MCP server comes from.
///
/// `Path` is not a stored list: it means the query named a binary this
/// machine can already run (ADR-090 D6 — the PATH **is** the install state),
/// and only a caller that probes the machine can report it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum McpMatchSource {
    Catalog,
    Local,
    Path,
    Recommended,
}

/// One row of a `find` result (ADR-124 §4.4 table).
#[derive(Debug, Clone, Serialize)]
pub struct McpMatch {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// In a stored list, or (source `path`) answering on this machine.
    pub installed: bool,
    pub source: McpMatchSource,
    /// In `active_names` — "installed but not activated" is the most common
    /// "installed yet unusable", so it gets its own flag.
    pub active: bool,
    /// Only a `local` entry can be uninstalled; `catalog` / `recommended`
    /// belong to someone else (Gateway / package author) and can only be
    /// deactivated.
    pub uninstallable: bool,
    /// Secret **names** the server needs — never values (ADR-124 D8).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub requires_secrets: Vec<String>,
}

/// A `find` result. `truncated` is the only way to tell "exactly this many
/// hits" from "at least this many".
#[derive(Debug, Clone, Default, Serialize)]
pub struct McpFindResult {
    pub matches: Vec<McpMatch>,
    pub truncated: bool,
}

/// Hard cap on one `find` answer (ADR-124 §4.4).
pub const FIND_MATCH_LIMIT: usize = 10;

/// Match `query` against the MCP sources this file owns: `catalog` + `local`
/// + `recommended` (ADR-124 §4.4).
///
/// Pure: no I/O, no probe. The machine probe for an exact name lives in
/// `McpInstallService::find` — this function must stay
/// callable from a unit test with a config value only.
///
/// Matching text is `name` and `display_name` **only**: `McpServerConfigDef`
/// has no description field (ADR-124 fact 5).
///
/// An empty / whitespace-only query matches **nothing** — the action layer
/// rejects it, and this fallback makes sure a caller who forgets still cannot
/// turn `find` into a full listing.
///
/// `kind == Some(FindKind::Skill)` matches nothing here: skills live in the
/// merged skill registry (instances + package), not in this config.
pub fn find_matches(
    cfg: &AgentMcpConfig,
    query: &str,
    kind: Option<FindKind>,
) -> McpFindResult {
    let q = query.trim().to_lowercase();
    if q.is_empty() || kind == Some(FindKind::Skill) {
        return McpFindResult::default();
    }
    let active = cfg.active_server_names();
    let matches_text = |name: &str, display_name: Option<&str>| {
        name.to_lowercase().contains(&q)
            || display_name.is_some_and(|d| d.to_lowercase().contains(&q))
    };

    let mut matches: Vec<McpMatch> = Vec::new();

    // `local` first: it overrides a same-named `catalog` entry (`merged()`),
    // so a name present in both must be reported as the local one.
    for entry in &cfg.local {
        if matches_text(&entry.name, entry.display_name.as_deref()) {
            matches.push(McpMatch {
                name: entry.name.clone(),
                display_name: entry.display_name.clone(),
                installed: true,
                source: McpMatchSource::Local,
                active: active.iter().any(|n| n == &entry.name),
                uninstallable: true,
                requires_secrets: entry.required_secrets.clone(),
            });
        }
    }
    for entry in &cfg.catalog {
        if cfg.local.iter().any(|l| l.name == entry.name) {
            continue; // already reported as `local`
        }
        if matches_text(&entry.name, entry.display_name.as_deref()) {
            matches.push(McpMatch {
                name: entry.name.clone(),
                display_name: entry.display_name.clone(),
                installed: true,
                source: McpMatchSource::Catalog,
                active: active.iter().any(|n| n == &entry.name),
                uninstallable: false,
                requires_secrets: entry.required_secrets.clone(),
            });
        }
    }
    for decl in &cfg.recommended {
        let Some(key) = decl.key() else { continue };
        if cfg.contains_name(key) || matches.iter().any(|m| m.name == key) {
            continue; // installed entries already answer for this name
        }
        if matches_text(key, None) {
            matches.push(McpMatch {
                name: key.to_string(),
                display_name: None,
                installed: false,
                source: McpMatchSource::Recommended,
                active: active.iter().any(|n| n == key),
                uninstallable: false,
                requires_secrets: decl.required_secrets.clone(),
            });
        }
    }

    // Rank before capping: cutting an unranked list drops the exact hit
    // whenever enough loose substring hits came first.
    let truncated = rank_and_cap(&mut matches, &q);
    McpFindResult { matches, truncated }
}

/// How well a row answers `query`, best first: `(quality, source, name)`.
///
/// Quality: exact name, name prefix, substring of the name, substring of the
/// display name only. Source: what the caller can act on soonest —
/// installed-and-active (`local`) beats runnable (`path`) beats installable
/// (`catalog`) beats a package suggestion (`recommended`). Name last so equal
/// rows keep a stable order (two runs of one query must not shuffle).
fn match_key<'a>(m: &'a McpMatch, query: &str) -> (u8, u8, &'a str) {
    let name = m.name.to_lowercase();
    let quality = if name == query {
        0
    } else if name.starts_with(query) {
        1
    } else if name.contains(query) {
        2
    } else {
        3 // matched through `display_name` only
    };
    let source = match m.source {
        McpMatchSource::Local => 0,
        McpMatchSource::Path => 1,
        McpMatchSource::Catalog => 2,
        McpMatchSource::Recommended => 3,
    };
    (quality, source, m.name.as_str())
}

/// Order `matches` best-first and cut them to [`FIND_MATCH_LIMIT`], reporting
/// whether anything was dropped.
///
/// Ranking and capping are one operation on purpose: cutting an unranked list
/// drops the *exact* hit whenever enough loose substring hits came first, so a
/// "found nothing" answer could be produced by a query that did match. Every
/// producer of rows (`find_matches`, and the machine probe in
/// `usecases::mcp_install_service`) must go through here.
pub fn rank_and_cap(matches: &mut Vec<McpMatch>, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    matches.sort_by(|a, b| match_key(a, &q).cmp(&match_key(b, &q)));
    if matches.len() <= FIND_MATCH_LIMIT {
        return false;
    }
    matches.truncate(FIND_MATCH_LIMIT);
    true
}

/// Project the manifest's `[[mcp_servers]]` into `agent_mcp.json`'s
/// `recommended` list.
///
/// The list is *derived state*: it is rewritten on every call so a package
/// upgrade refreshes its own recommendations, and entries the user dismissed
/// are dropped from `dismissed` as soon as the package stops declaring them
/// (otherwise a stale key would silence a future recommendation forever).
/// Nothing else in the file is touched — `catalog` / `local` / `active_names`
/// keep their own owners (ADR-090).
///
/// Returns `true` when the file changed and was persisted.
pub fn project_recommended_mcp_servers(
    work_dir: &Path,
    manifest: &acowork_core::manifest::AgentManifest,
) -> Result<bool, String> {
    let mut cfg = load_agent_mcp_config(work_dir)?.unwrap_or_default();

    let declared: Vec<McpServerDecl> = manifest
        .mcp_servers
        .iter()
        .filter(|d| d.key().is_some())
        .cloned()
        .collect();
    let declared_keys: std::collections::HashSet<&str> =
        declared.iter().filter_map(|d| d.key()).collect();
    let dismissed: Vec<String> = cfg
        .dismissed
        .iter()
        .filter(|k| declared_keys.contains(k.as_str()))
        .cloned()
        .collect();

    if cfg.recommended == declared && cfg.dismissed == dismissed {
        // The projection is unchanged, but the *catalog* may have arrived
        // since the last attempt (fresh install order: push before
        // projection, or projection before the app was ever installed).
        // Re-running the application is cheap and idempotent —
        // `auto_activated` is the once-only gate.
        if !apply_auto_activations(&mut cfg) {
            return Ok(false);
        }
    } else {
        cfg.recommended = declared;
        cfg.dismissed = dismissed;
        apply_auto_activations(&mut cfg);
    }
    save_agent_mcp_config(work_dir, &cfg)?;
    tracing::info!(
        work_dir = %work_dir.display(),
        recommended = cfg.recommended.len(),
        dismissed = cfg.dismissed.len(),
        "Projected manifest [[mcp_servers]] into agent_mcp.json"
    );
    Ok(true)
}

// ── Per-agent MCP config (dual-list: catalog + local) ──────────────────

/// Filename for per-agent MCP config in the workspace config directory.
const AGENT_MCP_CONFIG_FILE: &str = "agent_mcp.json";

/// Build the path to the agent MCP config file.
fn mcp_config_path(work_dir: &Path) -> PathBuf {
    work_dir.join("config").join(AGENT_MCP_CONFIG_FILE)
}

/// Load per-agent MCP config from workspace/config/agent_mcp.json.
///
/// Returns `None` if the file does not exist (no MCP servers configured).
/// Returns an error if the file exists but cannot be read or parsed.
pub fn load_agent_mcp_config(work_dir: &Path) -> Result<Option<AgentMcpConfig>, String> {
    let path = mcp_config_path(work_dir);
    if !path.exists() {
        return Ok(None);
    }

    let raw = std::fs::read_to_string(&path)
        .map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;

    // Try new dual-list format first
    if let Ok(cfg) = serde_json::from_str::<AgentMcpConfig>(&raw) {
        tracing::info!(
            work_dir = %work_dir.display(),
            catalog_count = cfg.catalog.len(),
            local_count = cfg.local.len(),
            "Loaded agent MCP config (dual-list format) from workspace"
        );
        return Ok(Some(cfg));
    }

    // Fall back to old format (flat Vec) — migrate all entries to catalog
    if let Ok(old_servers) = serde_json::from_str::<Vec<McpServerConfigDef>>(&raw) {
        tracing::info!(
            work_dir = %work_dir.display(),
            old_count = old_servers.len(),
            "Migrating agent MCP config from old flat format to dual-list format"
        );
        let migrated = AgentMcpConfig {
            catalog: old_servers,
            local: Vec::new(),
            active_names: None,
            recommended: Vec::new(),
            dismissed: Vec::new(),
            auto_activated: Vec::new(),
        };
        // Auto-save in the new format so we don't need to migrate again
        let _ = save_agent_mcp_config(work_dir, &migrated);
        return Ok(Some(migrated));
    }

    Err(format!(
        "Failed to parse {} as either AgentMcpConfig or Vec<McpServerConfigDef>",
        path.display()
    ))
}

/// Save full per-agent MCP config to workspace/config/agent_mcp.json.
///
/// Uses atomic write-tmp-rename to prevent corruption on crash.
pub fn save_agent_mcp_config(work_dir: &Path, cfg: &AgentMcpConfig) -> Result<(), String> {
    let config_dir = work_dir.join("config");
    std::fs::create_dir_all(&config_dir).map_err(|e| {
        format!(
            "Failed to create config dir {}: {}",
            config_dir.display(),
            e
        )
    })?;

    let path = mcp_config_path(work_dir);
    let tmp_path = path.with_extension("tmp");

    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("Failed to serialize agent MCP config: {}", e))?;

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
        catalog_count = cfg.catalog.len(),
        local_count = cfg.local.len(),
        "Saved agent MCP config to workspace"
    );

    Ok(())
}

/// Add `name` to `active_names` (initializing to an empty list if unset),
/// unless already present.
///
/// Used by `self_evolve`'s `install_mcp` so a freshly installed local MCP is **active by
/// default** — the user installed it because they intend to use it. The
/// Tools-panel toggle can still turn it off afterwards (`active_names`
/// persists the choice).
pub fn activate_mcp_name(active_names: &mut Option<Vec<String>>, name: &str) {
    let active = active_names.get_or_insert_with(Vec::new);
    if !active.iter().any(|n| n == name) {
        active.push(name.to_string());
    }
}

/// Apply the packages' `auto_activate` recommendations, once per server.
///
/// A declared server is activated when all three hold:
///   1. the manifest recommended it with `auto_activate = true`
///      (hosted form only — enforced at package validation);
///   2. it exists in this agent's `catalog` ∪ `local` right now — an app
///      that is not installed has no catalog entry, so its row simply
///      stays a recommendation until the app arrives;
///   3. it has never been auto-activated before (`auto_activated` marker).
///
/// Condition 3 is what makes this reversible: a user who unticks the
/// server in the Tools panel stays unticked across catalog pushes,
/// restarts and package re-projections. Returns `true` when `active_names`
/// changed.
fn apply_auto_activations(cfg: &mut AgentMcpConfig) -> bool {
    let eligible: Vec<String> = cfg
        .recommended
        .iter()
        .filter(|d| d.auto_activate)
        .filter_map(|d| d.key().map(str::to_string))
        .filter(|key| {
            !cfg.auto_activated.iter().any(|n| n == key)
                && (cfg.catalog.iter().any(|s| &s.name == key)
                    || cfg.local.iter().any(|s| &s.name == key))
        })
        .collect();
    if eligible.is_empty() {
        return false;
    }
    for key in eligible {
        activate_mcp_name(&mut cfg.active_names, &key);
        cfg.auto_activated.push(key.clone());
        tracing::info!(
            server = %key,
            "Auto-activating package-declared hosted MCP (user can still turn it off)"
        );
    }
    true
}

/// Save only the catalog portion of agent MCP config.
///
/// This is used by the `acowork/global/mcps` MQTT handler: Gateway pushes
/// catalog MCPs, and we must preserve the user's `active_names` selection
/// and the `local` list (agent-installed MCPs). Reads the current config,
/// replaces only `catalog`, and saves back.
///
/// Note: previously this also reset `active_names = None`, which clobbered
/// the user's Tools-panel selection on every Gateway catalog push (e.g.
/// every Gateway restart). That reset is now gone — the catalog update is
/// orthogonal to the activation toggle.
///
/// Auto-activation: after the catalog lands, [`apply_auto_activations`]
/// gets its chance to switch on package-declared hosted servers (the
/// craft-app MCPs) **once**. There is no platform default-on any more —
/// `pm` is a recommendation like any other and the user's first tick is
/// genuinely the user's.
pub fn save_agent_mcp_config_catalog(
    work_dir: &Path,
    catalog_servers: &[McpServerConfigDef],
) -> Result<(), String> {
    // Load current config to preserve local entries AND active_names.
    let current = load_agent_mcp_config(work_dir)
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "Failed to load agent_mcp.json, using default");
            None
        })
        .unwrap_or_default();

    let mut updated = AgentMcpConfig {
        catalog: catalog_servers.to_vec(),
        local: current.local,
        active_names: current.active_names,
        // Manifest-derived projection: owned by
        // `project_recommended_mcp_servers`, never by the catalog push.
        recommended: current.recommended,
        dismissed: current.dismissed,
        auto_activated: current.auto_activated,
    };
    // The catalog is what makes a declared app MCP *reachable*; this is one
    // of the two moments it can become reachable (the other is the
    // projection at startup, which runs when the catalog was already
    // pushed). Apply once — `auto_activated` keeps it once.
    apply_auto_activations(&mut updated);

    save_agent_mcp_config(work_dir, &updated)
}

/// Load active MCP configs (catalog ∪ local, filtered by `active_names`)
/// from workspace/config/agent_mcp.json.
///
/// **This is the single entry point for MCP connection code.** It honors
/// the user's Tools-panel toggles via `active_server_names()`. Returns an
/// empty vec if no servers are active (either no file, legacy state with
/// `active_names = None`, or user explicitly unchecked everything).
pub fn load_active_mcp_configs(work_dir: &Path) -> Vec<McpServerConfigDef> {
    load_agent_mcp_config(work_dir)
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "Failed to load agent_mcp.json for active-merge, using empty list");
            None
        })
        .unwrap_or_default()
        .active_merged()
}

/// Load merged MCP configs (catalog + local) from workspace/config/agent_mcp.json.
///
/// **Deprecated**: this returns the unconditional union of catalog + local
/// and IGNORES `active_names`. New code MUST use [`load_active_mcp_configs`]
/// so users' Tools-panel toggles are honored at MCP connection time.
///
/// Kept only for the persistence / introspection layer that legitimately
/// needs to see the unconditional merged list (e.g. validating that a
/// user-selected name is in fact present in catalog ∪ local). The deprecation
/// lint will catch any new caller trying to use it for connection.
#[deprecated(
    since = "0.1.0",
    note = "ignores active_names — use load_active_mcp_configs so user toggles are honored"
)]
pub fn load_merged_mcp_configs(work_dir: &Path) -> Vec<McpServerConfigDef> {
    load_agent_mcp_config(work_dir)
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "Failed to load agent_mcp.json for merge, using empty list");
            None
        })
        .unwrap_or_default()
        .merged()
}
