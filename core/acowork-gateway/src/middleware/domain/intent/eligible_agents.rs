//! Agents a group delivery may hand an intent to.
//!
//! Shared by ADR-138 panel roster assembly: the same "installed and may
//! receive from this author" cut the delivery itself applies. Lived under
//! `group_route` while ADR-137 owned un-addressed routing; the judgement
//! is gone, the roster cut stays.

use crate::middleware::domain::intent::chat_client::{self, SessionInfo};
use crate::startup::state::SharedState;

/// One agent blurb is capped at this many characters.
pub const BLURB_MAX_CHARS: usize = 160;

fn cap(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// An agent participant that is installed and may receive an intent from
/// `author` — the delivery's own two rules, through [`chat_client::may_receive_intent`].
#[derive(Debug, Clone)]
pub struct EligibleAgent {
    pub agent_instance_id: String,
    /// Display name as the group knows it (the instance's name overrides the
    /// package's when it was renamed).
    pub name: String,
    pub blurb: String,
}

/// The agents of this group that could answer if chosen: typed agent
/// participants that are installed **and** may receive an intent from
/// `author`. Suggesting a bot that cannot answer is a failed suggestion, so
/// the list is cut by the same rule the delivery applies.
pub async fn eligible_agents(
    state: &SharedState,
    session: &SessionInfo,
    enforce_permissions: bool,
    author: &str,
) -> Vec<EligibleAgent> {
    let gw = state.read().await;
    let mut eligible = Vec::new();
    for p in &session.participants {
        if !p.is_agent() {
            continue;
        }
        let Some(key) = gw.resolve_installed_key(p.id()) else {
            tracing::debug!(
                agent = p.id(),
                "eligible agents: agent is not installed, not a candidate"
            );
            continue;
        };
        let Some(info) = gw.installed(&key) else {
            continue;
        };
        if !chat_client::may_receive_intent(
            enforce_permissions,
            &info.manifest.permissions,
            &info.manifest.agent_id,
            &info.instance_id,
            author,
        ) {
            tracing::debug!(
                agent = p.id(),
                "eligible agents: agent may not receive intents, not a candidate"
            );
            continue;
        }
        eligible.push(EligibleAgent {
            agent_instance_id: p.id().to_string(),
            name: info.name.clone(),
            blurb: cap(&info.manifest.description, BLURB_MAX_CHARS),
        });
    }
    eligible
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blurb_is_capped_by_characters_not_bytes() {
        let row = "字".repeat(BLURB_MAX_CHARS + 10);
        assert_eq!(cap(&row, BLURB_MAX_CHARS).chars().count(), BLURB_MAX_CHARS);
    }
}
