//! MQTT topic pattern matching and topic-id extractors.

/// Topic pattern matcher.
///
/// Supports MQTT wildcard matching:
/// - `+` matches a single level
/// - `#` matches all remaining levels (must be the last character)
pub fn topic_matches(filter: &str, topic: &str) -> bool {
    let filter_parts: Vec<&str> = filter.split('/').collect();
    let topic_parts: Vec<&str> = topic.split('/').collect();

    for (i, fp) in filter_parts.iter().enumerate() {
        if *fp == "#" {
            return true; // matches everything remaining
        }
        if i >= topic_parts.len() {
            return false;
        }
        if *fp != "+" && *fp != topic_parts[i] {
            return false;
        }
    }

    filter_parts.len() == topic_parts.len()
}

/// Extract `(node_id, agent_id)` from
/// `acowork/nodes/{node_id}/agents/{agent_id}/installed`.
pub(super) fn extract_installed_topic_ids(topic: &str) -> Option<(String, String)> {
    let parts: Vec<&str> = topic.split('/').collect();
    if parts.len() == 6
        && parts[0] == "acowork"
        && parts[1] == "nodes"
        && parts[3] == "agents"
        && parts[5] == "installed"
    {
        let node_id = parts[2];
        let agent_id = parts[4];
        if !node_id.is_empty() && !agent_id.is_empty() {
            return Some((node_id.to_string(), agent_id.to_string()));
        }
    }
    None
}

/// Extract the instance id from
/// `acowork/nodes/{node_id}/agents/{instance_id}/events` — the reply
/// channel of a per-agent Node command (ADR-055 §6.2). Used by the
/// ADR-087 pending-install rollback: a failed install must drop its
/// staged owner row, and only the topic carries the instance identity
/// (the NodeEvent itself is keyed by `request_id`).
pub(super) fn extract_agent_events_instance_id(topic: &str) -> Option<String> {
    let parts: Vec<&str> = topic.split('/').collect();
    if parts.len() == 6
        && parts[0] == "acowork"
        && parts[1] == "nodes"
        && parts[3] == "agents"
        && parts[5] == "events"
        && !parts[4].is_empty()
    {
        return Some(parts[4].to_string());
    }
    None
}

/// Extract `node_id` from `acowork/nodes/{node_id}/enroll`.
pub(super) fn extract_enroll_topic_node_id(topic: &str) -> Option<String> {
    let parts: Vec<&str> = topic.split('/').collect();
    if parts.len() == 4 && parts[0] == "acowork" && parts[1] == "nodes" && parts[3] == "enroll" {
        let node_id = parts[2];
        if !node_id.is_empty() {
            return Some(node_id.to_string());
        }
    }
    None
}

/// Extract `node_id` from `acowork/nodes/{node_id}/status`.
pub(super) fn extract_node_id_from_status_topic(topic: &str) -> Option<String> {
    let parts: Vec<&str> = topic.split('/').collect();
    if parts.len() == 4 && parts[0] == "acowork" && parts[1] == "nodes" && parts[3] == "status" {
        let node_id = parts[2];
        if !node_id.is_empty() {
            return Some(node_id.to_string());
        }
    }
    None
}

/// Extract `node_id` from `acowork/nodes/{node_id}/ready` (ADR-059 §7.2).
pub(super) fn extract_node_id_from_ready_topic(topic: &str) -> Option<String> {
    let parts: Vec<&str> = topic.split('/').collect();
    if parts.len() == 4 && parts[0] == "acowork" && parts[1] == "nodes" && parts[3] == "ready" {
        let node_id = parts[2];
        if !node_id.is_empty() {
            return Some(node_id.to_string());
        }
    }
    None
}

/// Extract `agent_id` from `acowork/agents/{agent_id}/status`.
///
/// Unlike `extract_agent_id_from_topic` (which is permissive), this
/// version requires the exact 4-segment shape of the status topic.
pub(super) fn extract_agent_id_from_status_topic(topic: &str) -> Option<String> {
    let parts: Vec<&str> = topic.split('/').collect();
    if parts.len() == 4 && parts[0] == "acowork" && parts[1] == "agents" && parts[3] == "status" {
        let agent_id = parts[2];
        if !agent_id.is_empty() {
            return Some(agent_id.to_string());
        }
    }
    None
}

/// Extract the instance id from `acowork/agents/{instance_id}/inbox` — the
/// per-agent 「most recent session」 snapshot the chat inbox reads.
pub(super) fn extract_agent_id_from_inbox_topic(topic: &str) -> Option<String> {
    let parts: Vec<&str> = topic.split('/').collect();
    if parts.len() == 4 && parts[0] == "acowork" && parts[1] == "agents" && parts[3] == "inbox" {
        let agent_id = parts[2];
        if !agent_id.is_empty() {
            return Some(agent_id.to_string());
        }
    }
    None
}

/// Extract the instance id from `acowork/agents/{instance_id}/workload`
/// — the per-agent usage snapshot the Dashboard「Bot workload」card reads
/// (retained JSON, published every 60 s by each Runtime).
pub(super) fn extract_agent_id_from_workload_topic(topic: &str) -> Option<String> {
    let parts: Vec<&str> = topic.split('/').collect();
    if parts.len() == 4 && parts[0] == "acowork" && parts[1] == "agents" && parts[3] == "workload"
    {
        let agent_id = parts[2];
        if !agent_id.is_empty() {
            return Some(agent_id.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_agent_id_from_workload_topic_ok() {
        assert_eq!(
            extract_agent_id_from_workload_topic("acowork/agents/inst-1/workload"),
            Some("inst-1".to_string())
        );
        assert_eq!(
            extract_agent_id_from_workload_topic("acowork/agents/inst-1/status"),
            None
        );
    }

    #[test]
    fn extract_enroll_topic_node_id_ok() {
        assert_eq!(
            extract_enroll_topic_node_id("acowork/nodes/gpu-1/enroll"),
            Some("gpu-1".to_string())
        );
        assert_eq!(extract_enroll_topic_node_id("acowork/nodes//enroll"), None);
        assert_eq!(
            extract_enroll_topic_node_id("acowork/nodes/gpu-1/info"),
            None
        );
        assert_eq!(
            extract_enroll_topic_node_id("acowork/nodes/gpu-1/enroll/x"),
            None
        );
    }
    #[test]
    fn test_topic_matches_exact() {
        assert!(topic_matches(
            "acowork/global/providers",
            "acowork/global/providers"
        ));
        assert!(!topic_matches(
            "acowork/global/providers",
            "acowork/global/mcps"
        ));
    }
    #[test]
    fn test_topic_matches_single_wildcard() {
        assert!(topic_matches(
            "acowork/agents/+/status",
            "acowork/agents/com.example/status"
        ));
        assert!(topic_matches(
            "acowork/agents/+/status",
            "acowork/agents/foo/status"
        ));
        assert!(!topic_matches(
            "acowork/agents/+/status",
            "acowork/agents/foo/meta"
        ));
        assert!(!topic_matches(
            "acowork/agents/+/status",
            "acowork/agents/foo/sessions/s1/config"
        ));
    }
    #[test]
    fn test_topic_matches_multi_wildcard() {
        assert!(topic_matches(
            "acowork/agents/+/sessions/+/messages/#",
            "acowork/agents/foo/sessions/s1/messages/chunk"
        ));
        assert!(topic_matches(
            "acowork/global/#",
            "acowork/global/providers"
        ));
        assert!(topic_matches(
            "acowork/global/#",
            "acowork/global/anything/deep"
        ));
        assert!(!topic_matches(
            "acowork/global/#",
            "acowork/agents/foo/status"
        ));
    }
    #[test]
    fn test_topic_matches_edge_cases() {
        // # must be last
        assert!(topic_matches("#", "anything/at/all"));
        // + matches exactly one level
        assert!(!topic_matches("a/+", "a/b/c"));
        assert!(topic_matches("a/+/c", "a/b/c"));
    }
    #[test]
    fn extract_agent_id_from_status_topic_ok() {
        assert_eq!(
            extract_agent_id_from_status_topic("acowork/agents/com.example/status"),
            Some("com.example".to_string())
        );
    }
    #[test]
    fn extract_agent_id_from_status_topic_rejects_extra_segments() {
        // The permissive `extract_agent_id_from_topic` would accept
        // this; the status variant must NOT (re-publish logic relies
        // on the exact 4-segment shape).
        assert_eq!(
            extract_agent_id_from_status_topic(
                "acowork/agents/com.example/sessions/s-1/messages/chunk",
            ),
            None,
        );
    }
    #[test]
    fn extract_agent_id_from_status_topic_rejects_wrong_topic() {
        assert_eq!(
            extract_agent_id_from_status_topic("acowork/global/providers"),
            None
        );
        assert_eq!(
            extract_agent_id_from_status_topic("acowork/agents//status"),
            None
        );
    }
}
