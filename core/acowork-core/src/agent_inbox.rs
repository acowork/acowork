//! The per-agent「most recent session」snapshot — `acowork/agents/{id}/inbox`.
//!
//! One row in the chat inbox is a name, an avatar, a title and a timestamp.
//! The title and the timestamp live inside the agent's newest execution
//! session, which only the agent's own Runtime can see — so every client that
//! wanted them asked the Gateway once per agent:
//! `GET /api/agents/{id}/sessions?page=1&size=20` × N, each answering with a
//! whole session listing so that two fields of its first row could be read.
//! Three hundred bots meant three hundred requests to draw one list.
//!
//! The Runtime now publishes what it is the only one to know, retained, on a
//! per-agent topic; the Gateway caches the last one it heard and folds it into
//! a list read (`GET /api/agents?with_inbox=1`) at **no** extra cost — one
//! memory read per agent instead of one round trip per agent. A device that
//! holds nothing subscribes to the same topic and patches the one row.
//!
//! Absent means "this bot has reported no session" — deliberately not the same
//! as "empty session", and never a reason to ask the Runtime.

/// Topic a Runtime publishes its snapshot on (retained, QoS 1).
pub fn inbox_topic(agent_id: &str) -> String {
    format!("acowork/agents/{agent_id}/inbox")
}

/// The snapshot itself.
///
/// `updated_at` is an RFC 3339 string, i.e. the Runtime's own
/// `last_active_at` — the snapshot carries it through rather than re-deriving
/// a timestamp from a clock that is not the one that wrote the session.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BotInboxSnapshot {
    pub session_id: String,
    /// The session's title, if it has one yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// RFC 3339 timestamp of the session's last activity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

impl BotInboxSnapshot {
    /// The snapshot a Runtime would publish for a given session.
    pub fn new(session_id: impl Into<String>, title: Option<String>, updated_at: Option<String>) -> Self {
        Self {
            session_id: session_id.into(),
            title,
            updated_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topic_is_the_four_segment_shape_the_dispatch_matches() {
        assert_eq!(inbox_topic("a-1"), "acowork/agents/a-1/inbox");
    }

    #[test]
    fn a_snapshot_round_trips_and_omits_what_it_does_not_know() {
        let snap = BotInboxSnapshot::new("s-1", None, None);
        let json = serde_json::to_string(&snap).unwrap();
        assert_eq!(json, r#"{"session_id":"s-1"}"#);
        assert_eq!(serde_json::from_str::<BotInboxSnapshot>(&json).unwrap(), snap);

        // A publisher that grows a field must not break an old reader, and a
        // reader must not require fields the publisher may never send.
        let full: BotInboxSnapshot =
            serde_json::from_str(r#"{"session_id":"s-1","title":"T","updated_at":"2026-01-01T00:00:00Z"}"#)
                .unwrap();
        assert_eq!(full.title.as_deref(), Some("T"));
        assert_eq!(full.updated_at.as_deref(), Some("2026-01-01T00:00:00Z"));
    }
}
