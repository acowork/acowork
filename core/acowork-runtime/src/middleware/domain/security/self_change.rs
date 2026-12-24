//! Self-change policy for the `self_evolve` tool (ADR-124 §5 / §6).
//!
//! One place owns the three things the approval path must agree on:
//!
//! 1. which actions are *writes* (they always need a human, no switch);
//! 2. how many writes one turn / one session may attempt (injection loops);
//! 3. the audit line appended to `{workspace}/config/self_change_log.jsonl`.
//!
//! The write itself lives in the tool (S4); this module never touches the
//! instance layer, so a rejected call cannot leave a partial write behind.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

/// Name of the built-in tool this policy gates.
pub const SELF_EVOLVE_TOOL: &str = "self_evolve";

/// The one read-only action: it neither needs a human nor writes the ledger.
pub const READ_ACTION: &str = "find";

/// The actions that change instance state — every one of them asks a human.
/// `find` is the only read action and is deliberately absent.
pub const WRITE_ACTIONS: [&str; 6] = [
    "rename",
    "install_mcp",
    "uninstall_mcp",
    "install_skill",
    "uninstall_skill",
    "install_subagent",
];

/// At most this many write attempts per tool-call round.
pub const PER_TURN_LIMIT: u32 = 2;
/// At most this many write attempts per session (never reset).
pub const PER_SESSION_LIMIT: u32 = 10;

/// The write action named by `params.action`, if it is one.
pub fn write_action(params: &Value) -> Option<&'static str> {
    let action = params.get("action")?.as_str()?;
    WRITE_ACTIONS.iter().copied().find(|a| *a == action)
}

/// Whether a `self_evolve` call must ask a human before it runs.
///
/// Only [`READ_ACTION`] is exempt. A write action, an unknown one, a missing
/// `action` and unparsable params all ask — so an action added to the tool
/// later cannot ship ungated by forgetting to list it here.
pub fn needs_approval(params: &Value) -> bool {
    params.get("action").and_then(Value::as_str) != Some(READ_ACTION)
}

/// Per-session write-attempt counter.
///
/// Lifecycle: the turn counter is reset by `begin_turn` at the start of every
/// `execute_tools_parallel` batch (one batch = one round of tool calls); the
/// session counter lives as long as the session does. Attempts are charged
/// *before* the prompt, so a denied request still consumes budget — an
/// injection loop must not be able to spam approval dialogs either.
pub struct SelfChangeBudget {
    turn: AtomicU32,
    session: AtomicU32,
}

impl SelfChangeBudget {
    pub fn new() -> Self {
        Self {
            turn: AtomicU32::new(0),
            session: AtomicU32::new(0),
        }
    }

    /// Start a new tool-call round.
    pub fn begin_turn(&self) {
        self.turn.store(0, Ordering::Relaxed);
    }

    /// Charge one write attempt. `Err` carries the message the model sees.
    pub fn charge(&self) -> Result<(), String> {
        let turn = self.turn.fetch_add(1, Ordering::Relaxed) + 1;
        let session = self.session.fetch_add(1, Ordering::Relaxed) + 1;
        if turn > PER_TURN_LIMIT {
            return Err(format!(
                "Error: self_evolve refused — at most {PER_TURN_LIMIT} writes per turn. \
                 Nothing was changed. Report what you already changed and what is still \
                 needed; do not retry in this turn."
            ));
        }
        if session > PER_SESSION_LIMIT {
            return Err(format!(
                "Error: self_evolve refused — at most {PER_SESSION_LIMIT} writes per session. \
                 Nothing was changed. Ask the user to start a new session for further changes."
            ));
        }
        Ok(())
    }
}

impl Default for SelfChangeBudget {
    fn default() -> Self {
        Self::new()
    }
}

/// Stable fingerprint of a write's arguments, for the audit line.
///
/// The parameters themselves are NOT logged: `install_mcp.spec` may carry a
/// command line, and `install_skill.path` an absolute local path. The hash is
/// enough to correlate two lines for the same request.
pub fn params_hash(params: &Value) -> String {
    let digest = Sha256::digest(params.to_string().as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// The operation that undoes `action`.
///
/// Every write action must have one — an action with no inverse never reaches
/// the log, which is what keeps "no irreversible write" true by construction.
pub fn inverse_for(action: &str, params: &Value) -> Option<String> {
    let target = params
        .get("name")
        .and_then(Value::as_str)
        .or_else(|| params.get("path").and_then(Value::as_str));
    let with_target = |op: &str| {
        Some(match target {
            Some(t) => format!("{op} name={t}"),
            None => format!("{op} (target identified by this line's params_hash)"),
        })
    };
    match action {
        // The previous name is not in the arguments — it is whatever
        // `config/agent_config.json#name` held before this line was written.
        "rename" => Some(
            "rename back to the previous name (config/agent_config.json#name before this line)"
                .to_string(),
        ),
        "install_mcp" => with_target("uninstall_mcp"),
        "uninstall_mcp" => with_target("install_mcp"),
        "install_skill" => with_target("uninstall_skill"),
        "uninstall_skill" => with_target("install_skill"),
        // No uninstall action exists yet, so the inverse names the directory
        // the definition landed in rather than an action nobody can call —
        // the log line has to tell a human how to undo it by hand.
        "install_subagent" => Some(match target {
            Some(t) => format!("delete subagents/{t}/ (the installed definition)"),
            None => "delete the installed subagents/<name>/ directory \
                     (target identified by this line's params_hash)"
                .to_string(),
        }),
        _ => None,
    }
}

/// Append one audit line to `{work_dir}/config/self_change_log.jsonl`.
///
/// `result` is the outcome the caller actually observed (`"ok"`, or the error
/// that aborted the write). `projection` is the rename-projection state
/// (`Some("failed")` + `reason` — see `NameApplyOutcome`); it is `None` for
/// every other action. This is the ONLY writer of that file: S1/S4 hand their
/// outcome here instead of inventing a second format.
pub fn log(
    work_dir: &Path,
    action: &str,
    params: &Value,
    result: &str,
    projection: Option<&str>,
) -> std::io::Result<()> {
    let line = serde_json::json!({
        "ts": chrono::Utc::now().to_rfc3339(),
        "tool": SELF_EVOLVE_TOOL,
        "action": action,
        "params_hash": params_hash(params),
        "result": result,
        "inverse": inverse_for(action, params),
        "projection": projection,
    });
    let dir = work_dir.join("config");
    std::fs::create_dir_all(&dir)?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("self_change_log.jsonl"))?;
    writeln!(file, "{line}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn five_write_actions_are_write_actions() {
        for action in WRITE_ACTIONS {
            assert_eq!(
                write_action(&json!({ "action": action })),
                Some(action),
                "{action} must be a write action"
            );
        }
        // Reads and unknown/broken actions are not writes.
        assert_eq!(write_action(&json!({ "action": "find" })), None);
        assert_eq!(write_action(&json!({})), None);
        assert_eq!(write_action(&json!({ "action": 7 })), None);
    }

    #[test]
    fn every_write_action_has_an_inverse() {
        for action in WRITE_ACTIONS {
            let inverse = inverse_for(action, &json!({ "action": action, "name": "docling" }));
            assert!(inverse.is_some(), "{action} must be reversible");
        }
        assert_eq!(inverse_for("find", &json!({})), None);
    }

    #[test]
    fn budget_allows_two_per_turn_and_ten_per_session() {
        let budget = SelfChangeBudget::new();
        budget.begin_turn();
        assert!(budget.charge().is_ok());
        assert!(budget.charge().is_ok());
        let third = budget.charge();
        assert!(third.is_err(), "third write in one turn must be refused");
        assert!(third.unwrap_err().contains("per turn"));

        // A new round resets the turn counter, but not the session counter.
        // 3 attempts are spent already; 7 more reach the session limit of 10.
        for _ in 0..7 {
            budget.begin_turn();
            assert!(budget.charge().is_ok(), "attempts 4..=10");
        }
        budget.begin_turn();
        let eleventh = budget.charge();
        assert!(eleventh.is_err(), "eleventh write must be refused");
        assert!(eleventh.unwrap_err().contains("per session"));
    }

    #[test]
    fn log_appends_one_line_with_no_payload_and_an_inverse() {
        let dir = std::env::temp_dir().join("acowork-test-self-change-log");
        let _ = std::fs::remove_dir_all(&dir);
        let params = json!({ "action": "install_mcp", "name": "docling", "spec": { "command": "secret-binary --token=abc" } });

        log(&dir, "install_mcp", &params, "ok", None).unwrap();
        log(&dir, "rename", &json!({ "action": "rename", "name": "New" }), "ok", Some("failed")).unwrap();

        let body = std::fs::read_to_string(dir.join("config/self_change_log.jsonl")).unwrap();
        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(lines.len(), 2, "one line per write");
        assert!(!body.contains("secret-binary"), "arguments must not be logged");
        let first: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(first["action"], "install_mcp");
        assert_eq!(first["result"], "ok");
        assert!(
            first["inverse"].as_str().unwrap().contains("uninstall_mcp"),
            "audit line must name the inverse: {first}"
        );
        assert_eq!(first["params_hash"], params_hash(&params));
        let second: Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(second["projection"], "failed");
        std::fs::remove_dir_all(&dir).ok();
    }
}