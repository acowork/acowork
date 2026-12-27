//! Host-mediated ACP `session/request_permission` (Wave 0 ship closer).
//!
//! When a Host session id is attached to the ACP peer, vendor permission RPCs
//! wait for Desktop `POST …/approval` instead of auto `allow-once`. CLI /
//! conformance peers without a Host id keep allow-once.

use crate::platform::SessionEventBus;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::oneshot;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

static GATE: OnceLock<Arc<PermissionGate>> = OnceLock::new();

/// Process-wide gate shared by ACP stdio peers and the session HTTP shell.
pub fn permission_gate() -> Arc<PermissionGate> {
    GATE.get_or_init(PermissionGate::new).clone()
}

pub struct PermissionGate {
    bus: Mutex<Option<Arc<SessionEventBus>>>,
    /// Host sessions currently in Full Access / YOLO (skip UI).
    auto_allow: Mutex<HashSet<String>>,
    pending: Mutex<HashMap<String, oneshot::Sender<bool>>>,
    timeout: Duration,
}

impl PermissionGate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            bus: Mutex::new(None),
            auto_allow: Mutex::new(HashSet::new()),
            pending: Mutex::new(HashMap::new()),
            timeout: DEFAULT_TIMEOUT,
        })
    }

    #[cfg(test)]
    fn pending_ids(&self) -> Vec<String> {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect()
    }

    pub fn set_bus(&self, bus: Option<Arc<SessionEventBus>>) {
        *self.bus.lock().unwrap_or_else(|e| e.into_inner()) = bus;
    }

    /// Mark turn start — Full Access skips Host UI for this Host session.
    pub fn begin_turn(&self, host_session_id: &str, full_access: bool) {
        let mut set = self.auto_allow.lock().unwrap_or_else(|e| e.into_inner());
        if full_access {
            set.insert(host_session_id.to_string());
        } else {
            set.remove(host_session_id);
        }
    }

    pub fn end_turn(&self, host_session_id: &str) {
        self.auto_allow
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(host_session_id);
    }

    /// Resolve a pending Host decision (`true` = allow). Returns false if unknown id.
    pub fn resolve(&self, request_id: &str, approved: bool) -> bool {
        let tx = {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            map.remove(request_id)
        };
        if let Some(tx) = tx {
            let _ = tx.send(approved);
            true
        } else {
            false
        }
    }

    /// Decide an ACP permission request for a Host session. `true` = allow.
    pub async fn decide(&self, host_session_id: &str, params: &Value) -> bool {
        if self
            .auto_allow
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(host_session_id)
        {
            return true;
        }

        let request_id = uuid::Uuid::new_v4().to_string();
        let (tool_name, tool_call_id, reason) = parse_acp_permission(params);
        let (tx, rx) = oneshot::channel();
        {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            map.insert(request_id.clone(), tx);
        }

        let bus = self.bus.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(bus) = bus else {
            tracing::warn!(
                %request_id,
                "permission gate: no MQTT bus — deny (Host cannot answer)"
            );
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            map.remove(&request_id);
            return false;
        };

        bus.publish_tool_approval_needed(
            host_session_id,
            &request_id,
            &tool_name,
            &tool_call_id,
            &reason,
            self.timeout.as_secs(),
        )
        .await;

        let approved = match tokio::time::timeout(self.timeout, rx).await {
            Ok(Ok(approved)) => approved,
            Ok(Err(_)) => false,
            Err(_) => {
                let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                map.remove(&request_id);
                tracing::warn!(%request_id, "permission gate: Host timed out — deny");
                false
            }
        };
        bus.clear_tool_approval_needed(host_session_id).await;
        approved
    }
}

fn parse_acp_permission(params: &Value) -> (String, String, String) {
    let title = params
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let description = params
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let tool_call = params
        .get("toolCall")
        .or_else(|| params.get("tool_call"))
        .or_else(|| {
            params
                .pointer("/subject/toolCall")
                .or_else(|| params.pointer("/subject/tool_call"))
        });

    let tool_name = tool_call
        .and_then(|t| {
            t.get("title")
                .or_else(|| t.get("kind"))
                .or_else(|| t.get("name"))
        })
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .or_else(|| (!title.is_empty()).then_some(title.clone()))
        .unwrap_or_else(|| "tool".into());

    let tool_call_id = tool_call
        .and_then(|t| {
            t.get("toolCallId")
                .or_else(|| t.get("tool_call_id"))
                .or_else(|| t.get("id"))
        })
        .or_else(|| params.pointer("/subject/toolCallId"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let reason = if !description.is_empty() {
        description
    } else {
        tool_call
            .and_then(|t| t.get("rawInput").or_else(|| t.get("content")))
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or(title)
    };

    (tool_name, tool_call_id, reason)
}

/// Build ACP `session/request_permission` result from a Host yes/no.
pub fn acp_permission_outcome(approved: bool, params: &Value) -> Value {
    if approved {
        let option_id = pick_option_id(params, true).unwrap_or_else(|| "allow-once".into());
        serde_json::json!({
            "outcome": {
                "outcome": "selected",
                "optionId": option_id
            }
        })
    } else if let Some(option_id) = pick_option_id(params, false) {
        serde_json::json!({
            "outcome": {
                "outcome": "selected",
                "optionId": option_id
            }
        })
    } else {
        serde_json::json!({
            "outcome": { "outcome": "cancelled" }
        })
    }
}

fn pick_option_id(params: &Value, allow: bool) -> Option<String> {
    let options = params.get("options")?.as_array()?;
    let want_kinds: &[&str] = if allow {
        &["allow_once", "allow_always", "allow-once", "allow-always"]
    } else {
        &["reject_once", "reject_always", "reject-once", "reject-always"]
    };
    for opt in options {
        let kind = opt
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if want_kinds.iter().any(|k| kind == *k)
            && let Some(id) = opt.get("optionId").and_then(|v| v.as_str())
        {
            return Some(id.to_string());
        }
    }
    // Fall back to conventional ids when the vendor omitted `kind`.
    let fallback = if allow { "allow-once" } else { "reject-once" };
    options.iter().find_map(|opt| {
        let id = opt.get("optionId")?.as_str()?;
        (id == fallback).then(|| id.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    #[test]
    fn picks_allow_and_reject_option_ids() {
        let params = json!({
            "title": "Edit file?",
            "options": [
                {"optionId": "allow-once", "kind": "allow_once"},
                {"optionId": "reject-once", "kind": "reject_once"}
            ]
        });
        let allow = acp_permission_outcome(true, &params);
        assert_eq!(allow["outcome"]["optionId"], "allow-once");
        let reject = acp_permission_outcome(false, &params);
        assert_eq!(reject["outcome"]["optionId"], "reject-once");
    }

    #[test]
    fn cancel_when_no_reject_option() {
        let params = json!({
            "options": [{"optionId": "allow-once", "kind": "allow_once"}]
        });
        let reject = acp_permission_outcome(false, &params);
        assert_eq!(reject["outcome"]["outcome"], "cancelled");
    }

    #[test]
    fn parse_v2_subject_tool_call() {
        let params = json!({
            "title": "Approve edit?",
            "description": "Allow edit of main.rs",
            "subject": {
                "type": "tool_call",
                "toolCall": { "toolCallId": "call_1", "title": "edit" }
            }
        });
        let (name, id, reason) = parse_acp_permission(&params);
        assert_eq!(name, "edit");
        assert_eq!(id, "call_1");
        assert_eq!(reason, "Allow edit of main.rs");
    }

    #[test]
    fn no_bus_denies_without_hanging() {
        let gate = PermissionGate::new();
        let params = json!({"title": "x"});
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let approved = rt.block_on(gate.decide("sid", &params));
        assert!(!approved);
    }

    #[tokio::test]
    async fn host_resolve_unblocks_decide() {
        let gate = PermissionGate::new();
        // Bus with no MQTT client: publish is a no-op, but decide still waits.
        gate.set_bus(Some(Arc::new(SessionEventBus::new(
            "inst".into(),
            "agent".into(),
        ))));
        let params = json!({
            "title": "Edit?",
            "options": [
                {"optionId": "allow-once", "kind": "allow_once"},
                {"optionId": "reject-once", "kind": "reject_once"}
            ]
        });
        let gate_c = gate.clone();
        let decide = tokio::spawn(async move { gate_c.decide("host-sid", &params).await });

        let request_id = {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            loop {
                let ids = gate.pending_ids();
                if let Some(id) = ids.first() {
                    break id.clone();
                }
                if tokio::time::Instant::now() >= deadline {
                    panic!("decide did not register a pending approval");
                }
                tokio::task::yield_now().await;
            }
        };
        assert!(gate.resolve(&request_id, true));
        assert!(decide.await.expect("decide task"));
    }

    #[tokio::test]
    async fn host_reject_unblocks_decide_false() {
        let gate = PermissionGate::new();
        gate.set_bus(Some(Arc::new(SessionEventBus::new(
            "inst".into(),
            "agent".into(),
        ))));
        let params = json!({"title": "rm -rf?"});
        let gate_c = gate.clone();
        let decide = tokio::spawn(async move { gate_c.decide("host-sid", &params).await });

        let request_id = {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            loop {
                let ids = gate.pending_ids();
                if let Some(id) = ids.first() {
                    break id.clone();
                }
                if tokio::time::Instant::now() >= deadline {
                    panic!("decide did not register a pending approval");
                }
                tokio::task::yield_now().await;
            }
        };
        assert!(gate.resolve(&request_id, false));
        assert!(!decide.await.expect("decide task"));
    }
}
