//! Live MCP connection state per server, for the Desktop Tools panel.
//!
//! `agent_mcp_tools.json` is reconciled against the live `tools/list`, so a
//! **failed** connect empties that server's tool rows. The card then renders
//! switch-on with no tools and no error — indistinguishable from "this server
//! exposes nothing". Every agent hit that at once on 2026-11-26: a sleep/wake
//! left the NIC unready for the ~1s the reconnect ran, `os error 10051`
//! (network unreachable) went to the log only, and the panel showed three
//! enabled servers with nothing under them.
//!
//! So the connect pass reports itself here, and `GET /agents/{id}/mcp-tools`
//! forwards it. Four states, because the panel must not have to guess:
//!
//! - **absent** — the server connected on the last pass (its tools are in
//!   `agent_mcp_tools.json`);
//! - **connecting** — a pass is running right now;
//! - **failed** — the last pass could not connect; carries the error;
//! - **retrying** — that failure is not the end: [`crate::middleware::domain::tools::mcp::mcp_retry`] has
//!   armed an automatic retry, and this carries the error, the retry number
//!   and its delay. A `failed` entry with no retry armed is a real dead end,
//!   and the panel says something different for it.
//!
//! ## Generations
//!
//! Connect passes overlap (startup vs. the MQTT catalogue's hot reload) and
//! their results come back unordered, so every pass carries an id — see
//! [`crate::middleware::domain::tools::mcp::mcp_retry::PassId`]. The registry keeps the newest id it has
//! recorded and **refuses anything older**: otherwise a late result would
//! resurrect a failure the newer pass already resolved, which is the exact
//! panel-visible lie this module exists to prevent. The same id gates
//! [`mark_retry_scheduled`], so a "retrying" stamp cannot outlive the pass that
//! earned it.
//!
//! Nothing is persisted: a connect outcome is a live fact, and a stale one is
//! worse than none — the same reasoning that keeps
//! `SessionManager::apply_mcp_connection_result` from writing a failure notice
//! into the session history.
//!
//! ## Why a process-wide registry instead of a field on `HttpState`
//!
//! The writes happen inside [`crate::middleware::domain::tools::mcp_manager::connect_mcp_with_reconcile_and_filter`],
//! a free async function with no HTTP state in scope, and they must happen for
//! *every* caller of it (startup, MQTT-driven reload, the panel's retry) — one
//! funnel, one place to look. The read side is the HTTP handler. This is the
//! same bridge `mcp_ensure` already uses for its install status.
//!
//! ponytail: process-wide map assumes one agent per Runtime process (true
//! today — the Runtime is spawned per agent instance). Ceiling: a Runtime
//! hosting several agents would need `(instance_id, name)` keys, exactly like
//! `mcp_ensure`'s registry.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use acowork_core::protocol::McpServerConfigDef;
use acowork_mcp::client::McpConnectionFailure;

/// One server's live connect state. Serialized as
/// `{"state":"connecting"}` / `{"state":"failed","error":"..."}` /
/// `{"state":"retrying","error":"...","attempt":2,"next_retry_in_ms":15000}` —
/// the same shape `EnsureStatus` uses, so the panel renders all of them with
/// one convention.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum ServerStatus {
    Connecting,
    Failed {
        error: String,
    },
    Retrying {
        error: String,
        /// 1-based number of the automatic retry that is armed.
        attempt: u32,
        next_retry_in_ms: u64,
    },
}

impl ServerStatus {
    pub fn is_connecting(&self) -> bool {
        matches!(self, Self::Connecting)
    }
}

/// The registry is one value, not two: the generation guard and the map it
/// guards must move together or a check-then-write could interleave.
#[derive(Default)]
struct State {
    servers: HashMap<String, ServerStatus>,
    /// Newest pass id per host scope (ADR-135: primary `""`, child
    /// `"subagent:<name>"`). A child connect must not be refused because the
    /// primary already advanced a global counter.
    last_pass: HashMap<String, crate::middleware::domain::tools::mcp::mcp_retry::PassId>,
}

fn registry() -> &'static Mutex<State> {
    static REGISTRY: OnceLock<Mutex<State>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

fn lock() -> std::sync::MutexGuard<'static, State> {
    registry().lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// ADR-135: registry key for one server under a host scope.
///
/// Primary keeps the bare server name (existing wire + panel). A child host
/// prefixes `subagent:<host>/` so two hosts never clobber each other's status.
pub fn status_key(host: Option<&str>, server: &str) -> String {
    match host {
        Some(h) if !h.is_empty() => format!("subagent:{h}/{server}"),
        _ => server.to_string(),
    }
}

fn scope_id(host: Option<&str>) -> String {
    match host {
        Some(h) if !h.is_empty() => format!("subagent:{h}"),
        _ => String::new(),
    }
}

fn key_belongs_to_scope(key: &str, host: Option<&str>) -> bool {
    match host {
        Some(h) if !h.is_empty() => key.starts_with(&format!("subagent:{h}/")),
        _ => !key.starts_with("subagent:"),
    }
}

fn strip_scope_prefix(key: &str, host: Option<&str>) -> Option<String> {
    match host {
        Some(h) if !h.is_empty() => {
            let prefix = format!("subagent:{h}/");
            key.strip_prefix(&prefix).map(str::to_string)
        }
        _ => {
            if key.starts_with("subagent:") {
                None
            } else {
                Some(key.to_string())
            }
        }
    }
}

/// Mark every server of this pass as connecting. Called *before* the connect
/// I/O so a slow or hanging handshake is a state the panel can show, not a
/// blank row.
///
/// `host` is `None` for the primary agent; `Some(name)` for an ADR-135
/// subagent host (status keys are then `subagent:<name>/<server>`).
pub fn begin_attempt(configs: &[McpServerConfigDef], host: Option<&str>) {
    let attempted: Vec<&str> = configs.iter().map(|c| c.name.as_str()).collect();
    let mut state = lock();
    apply_begin(&mut state.servers, &attempted, host);
}

/// Record the outcome of that pass: servers that connected lose their entry
/// (their tools are the evidence), failures keep the error. A retry that
/// succeeds therefore erases the previous message by construction.
/// Returns `false` when a newer pass has already reported — the caller may log
/// that, but there is nothing left to do: the newer outcome is the truth.
pub fn record_outcome(
    configs: &[McpServerConfigDef],
    failures: &[McpConnectionFailure],
    pass_id: crate::middleware::domain::tools::mcp::mcp_retry::PassId,
    host: Option<&str>,
) -> bool {
    let attempted: Vec<&str> = configs.iter().map(|c| c.name.as_str()).collect();
    let failed = failed_pairs(failures);
    let mut state = lock();
    apply_outcome_for_pass(&mut state, &attempted, &failed, pass_id, host)
}

/// Upgrade this pass's failures to **retrying** once [`crate::middleware::domain::tools::mcp::mcp_retry`] has
/// armed the next automatic pass.
///
/// Called by the scheduler, not by the connect funnel: "a retry is coming" is
/// the scheduler's fact, and the funnel must not have to know whether anyone
/// will retry. Between the pass result and this call the row reads `failed`,
/// which is true for that instant.
pub fn mark_retry_scheduled(
    failures: &[McpConnectionFailure],
    pass_id: crate::middleware::domain::tools::mcp::mcp_retry::PassId,
    attempt: u32,
    next_retry_in_ms: u64,
    host: Option<&str>,
) {
    let failed = failed_pairs(failures);
    let mut state = lock();
    apply_retry_for_pass(&mut state, &failed, pass_id, attempt, next_retry_in_ms, host);
}

/// Drop every status entry for one host scope (ADR-135 D13 reclaim).
pub fn clear_host(host: Option<&str>) {
    let mut state = lock();
    state.servers.retain(|key, _| !key_belongs_to_scope(key, host));
    state.last_pass.remove(&scope_id(host));
}

/// Only the pass that owns the current state may promise a retry: once a newer
/// pass has reported, this one's "retrying" would sit on top of fresher state
/// and its schedule is not the one that runs.
fn apply_retry_for_pass(
    state: &mut State,
    failed: &[(String, String)],
    pass_id: crate::middleware::domain::tools::mcp::mcp_retry::PassId,
    attempt: u32,
    next_retry_in_ms: u64,
    host: Option<&str>,
) {
    let scope = scope_id(host);
    if state.last_pass.get(&scope).copied() != Some(pass_id) {
        return;
    }
    apply_retry_scheduled(&mut state.servers, failed, attempt, next_retry_in_ms, host);
}

/// The generation gate, and the only place that advances it. Returns whether
/// the outcome was applied.
fn apply_outcome_for_pass(
    state: &mut State,
    attempted: &[&str],
    failed: &[(String, String)],
    pass_id: crate::middleware::domain::tools::mcp::mcp_retry::PassId,
    host: Option<&str>,
) -> bool {
    let scope = scope_id(host);
    let last = state.last_pass.get(&scope).copied().unwrap_or(0);
    if pass_id < last {
        return false;
    }
    state.last_pass.insert(scope, pass_id);
    apply_outcome(&mut state.servers, attempted, failed, host);
    true
}

/// Snapshot for the HTTP layer. `BTreeMap` keeps the wire order stable.
///
/// When `host` is `Some(name)`, only that child's keys are returned and the
/// `subagent:<name>/` prefix is stripped so the Tools panel still sees bare
/// server names. Primary (`None`) excludes every child-scoped key.
pub fn snapshot(host: Option<&str>) -> BTreeMap<String, ServerStatus> {
    let state = lock();
    state
        .servers
        .iter()
        .filter_map(|(k, v)| {
            strip_scope_prefix(k, host).map(|name| (name, v.clone()))
        })
        .collect()
}

/// The wire pairs both `apply_*` functions key on, built once from one source.
fn failed_pairs(failures: &[McpConnectionFailure]) -> Vec<(String, String)> {
    failures
        .iter()
        .map(|f| (f.server_name.clone(), f.error_message.clone()))
        .collect()
}

fn apply_begin(map: &mut HashMap<String, ServerStatus>, attempted: &[&str], host: Option<&str>) {
    for name in attempted {
        map.insert(status_key(host, name), ServerStatus::Connecting);
    }
}

fn apply_outcome(
    map: &mut HashMap<String, ServerStatus>,
    attempted: &[&str],
    failed: &[(String, String)],
    host: Option<&str>,
) {
    // A server this pass did not attempt — disabled, or dropped from the
    // config since — has no live status left. Keeping its old entry would
    // show a failure for a server the Runtime is not even trying to connect.
    // Other host scopes are left alone (ADR-135 bucketed registry).
    let attempted_keys: HashSet<String> = attempted
        .iter()
        .map(|n| status_key(host, n))
        .collect();
    map.retain(|key, _| {
        if !key_belongs_to_scope(key, host) {
            return true;
        }
        attempted_keys.contains(key)
    });
    // Attempted servers start from a clean slate: connected means no entry at
    // all, so a retry that succeeds cannot leave the old message behind.
    for key in &attempted_keys {
        map.remove(key);
    }
    for (server, error) in failed {
        map.insert(
            status_key(host, server),
            ServerStatus::Failed {
                error: error.clone(),
            },
        );
    }
}

fn apply_retry_scheduled(
    map: &mut HashMap<String, ServerStatus>,
    failed: &[(String, String)],
    attempt: u32,
    next_retry_in_ms: u64,
    host: Option<&str>,
) {
    // A server that was retrying and is not in this pass's failure list
    // connected: it keeps no status at all (its tools are the evidence).
    let still_failing: HashSet<String> = failed
        .iter()
        .map(|(name, _)| status_key(host, name))
        .collect();
    map.retain(|key, status| {
        if !key_belongs_to_scope(key, host) {
            return true;
        }
        !matches!(status, ServerStatus::Retrying { .. }) || still_failing.contains(key)
    });
    for (server, error) in failed {
        map.insert(
            status_key(host, server),
            ServerStatus::Retrying {
                error: error.clone(),
                attempt,
                next_retry_in_ms,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed_of<'a>(map: &'a HashMap<String, ServerStatus>, name: &str) -> Option<&'a str> {
        match map.get(name) {
            Some(ServerStatus::Failed { error }) => Some(error.as_str()),
            _ => None,
        }
    }

    #[test]
    fn a_pass_in_flight_is_reported_as_connecting() {
        let mut map: HashMap<String, ServerStatus> = HashMap::new();
        apply_begin(&mut map, &["pm", "doc"], None);
        assert!(map.values().all(ServerStatus::is_connecting));
    }

    #[test]
    fn a_successful_retry_erases_the_previous_error() {
        let mut map: HashMap<String, ServerStatus> = HashMap::new();
        apply_outcome(
            &mut map,
            &["pm", "doc"],
            &[
                ("pm".to_string(), "os error 10051".to_string()),
                ("doc".to_string(), "timeout".to_string()),
            ],
            None,
        );
        assert_eq!(map.len(), 2);
        assert_eq!(failed_of(&map, "pm"), Some("os error 10051"));

        // Same pass, network back: both attempted, none failed.
        apply_begin(&mut map, &["pm", "doc"], None);
        assert!(map.values().all(ServerStatus::is_connecting));
        apply_outcome(&mut map, &["pm", "doc"], &[], None);
        assert!(
            map.is_empty(),
            "a connected server must carry no status entry at all"
        );
    }

    #[test]
    fn a_pass_that_stops_attempting_a_server_drops_its_status() {
        let mut map: HashMap<String, ServerStatus> = HashMap::new();
        apply_outcome(
            &mut map,
            &["pm", "doc"],
            &[("doc".to_string(), "timeout".to_string())],
            None,
        );
        assert!(map.contains_key("doc"));

        // `doc` was switched off: the next pass does not attempt it, so its
        // stale failure must not survive as a live status.
        apply_outcome(&mut map, &["pm"], &[], None);
        assert!(map.is_empty());
    }

    #[test]
    fn a_server_that_fails_again_reports_the_new_message() {
        let mut map: HashMap<String, ServerStatus> = HashMap::new();
        apply_outcome(
            &mut map,
            &["pm"],
            &[("pm".to_string(), "first".to_string())],
            None,
        );
        apply_outcome(
            &mut map,
            &["pm"],
            &[("pm".to_string(), "second".to_string())],
            None,
        );
        assert_eq!(failed_of(&map, "pm"), Some("second"));
    }

    #[test]
    fn a_scheduled_retry_turns_the_failure_into_a_retrying_state() {
        let mut map: HashMap<String, ServerStatus> = HashMap::new();
        apply_outcome(
            &mut map,
            &["pm"],
            &[("pm".to_string(), "os error 10065".to_string())],
            None,
        );
        apply_retry_scheduled(
            &mut map,
            &[("pm".to_string(), "os error 10065".to_string())],
            2,
            15_000,
            None,
        );
        assert!(matches!(
            map.get("pm"),
            Some(ServerStatus::Retrying { error, attempt: 2, next_retry_in_ms: 15_000 })
                if error == "os error 10065"
        ));
    }

    #[test]
    fn a_late_result_from_an_older_pass_cannot_overwrite_the_newer_one() {
        let mut state = State::default();
        // Boot: pass 1 (startup) and pass 2 (catalogue reload) overlap. Pass 2
        // connects, then pass 1's failure lands late.
        assert!(apply_outcome_for_pass(&mut state, &["pm"], &[], 2, None));
        assert!(
            !apply_outcome_for_pass(
                &mut state,
                &["pm"],
                &[("pm".to_string(), "os error 10065".to_string())],
                1,
                None,
            ),
            "the older pass must be refused"
        );
        assert!(
            state.servers.is_empty(),
            "a connected server must not be shown as failed because an older pass said so"
        );
        // A later pass is accepted again.
        assert!(apply_outcome_for_pass(&mut state, &["pm"], &[], 3, None));
        assert_eq!(state.last_pass.get("").copied(), Some(3));
    }

    #[test]
    fn a_retry_stamp_is_ignored_once_a_newer_pass_has_reported() {
        let mut state = State::default();
        let failed = [("pm".to_string(), "boom".to_string())];
        // Pass 4 fails and stamps its retry...
        assert!(apply_outcome_for_pass(&mut state, &["pm"], &failed, 4, None));
        apply_retry_for_pass(&mut state, &failed, 4, 1, 5_000, None);
        assert!(matches!(
            state.servers.get("pm"),
            Some(ServerStatus::Retrying { attempt: 1, .. })
        ));
        // ...then pass 5 connects while pass 4's consumer is still on its way.
        assert!(apply_outcome_for_pass(&mut state, &["pm"], &[], 5, None));
        apply_retry_for_pass(&mut state, &failed, 4, 2, 15_000, None);
        assert!(
            state.servers.is_empty(),
            "a stale retry promise must not sit on top of a connected server"
        );
    }

    #[test]
    fn a_retry_that_connects_drops_the_retrying_entry() {
        let mut map: HashMap<String, ServerStatus> = HashMap::new();
        apply_retry_scheduled(
            &mut map,
            &[("pm".to_string(), "boom".to_string())],
            1,
            5_000,
            None,
        );
        // The next pass attempts it, succeeds, and reports no failure at all.
        apply_begin(&mut map, &["pm"], None);
        apply_outcome(&mut map, &["pm"], &[], None);
        apply_retry_scheduled(&mut map, &[], 0, 0, None);
        assert!(
            map.is_empty(),
            "a connected server must carry no status entry"
        );
    }

    #[test]
    fn child_host_scope_does_not_clobber_primary() {
        let mut map: HashMap<String, ServerStatus> = HashMap::new();
        apply_outcome(
            &mut map,
            &["pm"],
            &[("pm".to_string(), "primary down".to_string())],
            None,
        );
        apply_outcome(
            &mut map,
            &["pm"],
            &[("pm".to_string(), "child down".to_string())],
            Some("coder"),
        );
        assert_eq!(failed_of(&map, "pm"), Some("primary down"));
        assert_eq!(
            failed_of(&map, "subagent:coder/pm"),
            Some("child down")
        );
        // Primary reconnect must not wipe the child entry.
        apply_outcome(&mut map, &["pm"], &[], None);
        assert!(!map.contains_key("pm"));
        assert_eq!(
            failed_of(&map, "subagent:coder/pm"),
            Some("child down")
        );
    }
}