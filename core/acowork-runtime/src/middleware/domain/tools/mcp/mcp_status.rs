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
    /// Newest pass id whose outcome has been recorded (0 = none yet).
    last_pass: crate::middleware::domain::tools::mcp::mcp_retry::PassId,
}

fn registry() -> &'static Mutex<State> {
    static REGISTRY: OnceLock<Mutex<State>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

fn lock() -> std::sync::MutexGuard<'static, State> {
    registry().lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Mark every server of this pass as connecting. Called *before* the connect
/// I/O so a slow or hanging handshake is a state the panel can show, not a
/// blank row.
pub fn begin_attempt(configs: &[McpServerConfigDef]) {
    let attempted: Vec<&str> = configs.iter().map(|c| c.name.as_str()).collect();
    let mut state = lock();
    apply_begin(&mut state.servers, &attempted);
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
) -> bool {
    let attempted: Vec<&str> = configs.iter().map(|c| c.name.as_str()).collect();
    let failed = failed_pairs(failures);
    let mut state = lock();
    apply_outcome_for_pass(&mut state, &attempted, &failed, pass_id)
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
) {
    let failed = failed_pairs(failures);
    let mut state = lock();
    apply_retry_for_pass(&mut state, &failed, pass_id, attempt, next_retry_in_ms);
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
) {
    if pass_id != state.last_pass {
        return;
    }
    apply_retry_scheduled(&mut state.servers, failed, attempt, next_retry_in_ms);
}

/// The generation gate, and the only place that advances it. Returns whether
/// the outcome was applied.
fn apply_outcome_for_pass(
    state: &mut State,
    attempted: &[&str],
    failed: &[(String, String)],
    pass_id: crate::middleware::domain::tools::mcp::mcp_retry::PassId,
) -> bool {
    if pass_id < state.last_pass {
        return false;
    }
    state.last_pass = pass_id;
    apply_outcome(&mut state.servers, attempted, failed);
    true
}

/// Snapshot for the HTTP layer. `BTreeMap` keeps the wire order stable.
pub fn snapshot() -> BTreeMap<String, ServerStatus> {
    let state = lock();
    state
        .servers
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// The wire pairs both `apply_*` functions key on, built once from one source.
fn failed_pairs(failures: &[McpConnectionFailure]) -> Vec<(String, String)> {
    failures
        .iter()
        .map(|f| (f.server_name.clone(), f.error_message.clone()))
        .collect()
}

fn apply_begin(map: &mut HashMap<String, ServerStatus>, attempted: &[&str]) {
    for name in attempted {
        map.insert((*name).to_string(), ServerStatus::Connecting);
    }
}

fn apply_outcome(
    map: &mut HashMap<String, ServerStatus>,
    attempted: &[&str],
    failed: &[(String, String)],
) {
    // A server this pass did not attempt — disabled, or dropped from the
    // config since — has no live status left. Keeping its old entry would
    // show a failure for a server the Runtime is not even trying to connect.
    let attempted_set: HashSet<&str> = attempted.iter().copied().collect();
    map.retain(|name, _| attempted_set.contains(name.as_str()));
    // Attempted servers start from a clean slate: connected means no entry at
    // all, so a retry that succeeds cannot leave the old message behind.
    for name in attempted {
        map.remove(*name);
    }
    for (server, error) in failed {
        map.insert(
            server.clone(),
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
) {
    // A server that was retrying and is not in this pass's failure list
    // connected: it keeps no status at all (its tools are the evidence).
    let still_failing: HashSet<&str> = failed.iter().map(|(name, _)| name.as_str()).collect();
    map.retain(|name, status| {
        !matches!(status, ServerStatus::Retrying { .. }) || still_failing.contains(name.as_str())
    });
    for (server, error) in failed {
        map.insert(
            server.clone(),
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
        apply_begin(&mut map, &["pm", "doc"]);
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
        );
        assert_eq!(map.len(), 2);
        assert_eq!(failed_of(&map, "pm"), Some("os error 10051"));

        // Same pass, network back: both attempted, none failed.
        apply_begin(&mut map, &["pm", "doc"]);
        assert!(map.values().all(ServerStatus::is_connecting));
        apply_outcome(&mut map, &["pm", "doc"], &[]);
        assert!(
            map.is_empty(),
            "a connected server must carry no status entry at all"
        );
    }

    #[test]
    fn a_pass_that_stops_attempting_a_server_drops_its_status() {
        let mut map: HashMap<String, ServerStatus> = HashMap::new();
        apply_outcome(&mut map, &["pm", "doc"], &[("doc".to_string(), "timeout".to_string())]);
        assert!(map.contains_key("doc"));

        // `doc` was switched off: the next pass does not attempt it, so its
        // stale failure must not survive as a live status.
        apply_outcome(&mut map, &["pm"], &[]);
        assert!(map.is_empty());
    }

    #[test]
    fn a_server_that_fails_again_reports_the_new_message() {
        let mut map: HashMap<String, ServerStatus> = HashMap::new();
        apply_outcome(&mut map, &["pm"], &[("pm".to_string(), "first".to_string())]);
        apply_outcome(&mut map, &["pm"], &[("pm".to_string(), "second".to_string())]);
        assert_eq!(failed_of(&map, "pm"), Some("second"));
    }

    #[test]
    fn a_scheduled_retry_turns_the_failure_into_a_retrying_state() {
        let mut map: HashMap<String, ServerStatus> = HashMap::new();
        apply_outcome(
            &mut map,
            &["pm"],
            &[("pm".to_string(), "os error 10065".to_string())],
        );
        apply_retry_scheduled(
            &mut map,
            &[("pm".to_string(), "os error 10065".to_string())],
            2,
            15_000,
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
        assert!(apply_outcome_for_pass(&mut state, &["pm"], &[], 2));
        assert!(
            !apply_outcome_for_pass(
                &mut state,
                &["pm"],
                &[("pm".to_string(), "os error 10065".to_string())],
                1
            ),
            "the older pass must be refused"
        );
        assert!(
            state.servers.is_empty(),
            "a connected server must not be shown as failed because an older pass said so"
        );
        // A later pass is accepted again.
        assert!(apply_outcome_for_pass(&mut state, &["pm"], &[], 3));
        assert_eq!(state.last_pass, 3);
    }

    #[test]
    fn a_retry_stamp_is_ignored_once_a_newer_pass_has_reported() {
        let mut state = State::default();
        let failed = [("pm".to_string(), "boom".to_string())];
        // Pass 4 fails and stamps its retry...
        assert!(apply_outcome_for_pass(&mut state, &["pm"], &failed, 4));
        apply_retry_for_pass(&mut state, &failed, 4, 1, 5_000);
        assert!(matches!(
            state.servers.get("pm"),
            Some(ServerStatus::Retrying { attempt: 1, .. })
        ));
        // ...then pass 5 connects while pass 4's consumer is still on its way.
        assert!(apply_outcome_for_pass(&mut state, &["pm"], &[], 5));
        apply_retry_for_pass(&mut state, &failed, 4, 2, 15_000);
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
        );
        // The next pass attempts it, succeeds, and reports no failure at all.
        apply_begin(&mut map, &["pm"]);
        apply_outcome(&mut map, &["pm"], &[]);
        apply_retry_scheduled(&mut map, &[], 0, 0);
        assert!(
            map.is_empty(),
            "a connected server must carry no status entry"
        );
    }
}