//! Intent delivery policy helpers shared by HTTP adapters and the
//! response-deadline sweeper.
//!
//! These used to live in `adapter/http/intent_api.rs`, which forced domain
//! code (the sweeper) to import the HTTP layer. They are pure / ownership-
//! lookup only — no axum, no `AppState`.

use crate::intent::delivery::ChatGrant;
use crate::startup::ownership::OwnerRecord;

/// What a delivery grants its **receiver**: the Chat surface its turn may
/// write into, and the answerability fact that goes with it.
///
/// `origin_has_human` is the Chat's own human presence as the Gateway derived
/// it from the session it loaded (never from the sender). With no Chat at all
/// the result stays `None` = unknown: an unbound turn keeps its human-facing
/// tools, which is the documented cron shape, not an accident.
pub fn chat_grant(
    origin_chat: &str,
    receiver_is_participant: bool,
    origin_has_human: Option<bool>,
) -> ChatGrant {
    let chat = origin_chat.trim();
    if chat.is_empty() {
        return ChatGrant::default();
    }
    if receiver_is_participant {
        ChatGrant {
            surface: Some(chat.to_string()),
            has_human: origin_has_human,
        }
    } else {
        // No surface ⇒ no human reachable through it. This is a fact about the
        // surface, not a guess about the Chat: the Chat may well have a human,
        // and that human is served by the initiator's turn, not this one.
        ChatGrant {
            surface: None,
            has_human: Some(false),
        }
    }
}

/// Shared with `deliver_response` and the fallback sweeper: a response or
/// a timeout receipt can open a *fresh* initiator session when the one the
/// request created has since been closed (origin `AgentResponse`), and the
/// non-empty-seed invariant covers that session too.
///
/// `get_agent` looks up ADR-087 ownership for one instance id. Callers pass
/// a closure over `OwnershipPolicyService` (or a test stub) — this module
/// does not import the HTTP `AppState` bag.
pub fn aware_users_seed(
    mut get_agent: impl FnMut(&str) -> Option<OwnerRecord>,
    sender: &str,
    target: &str,
    originator: Option<&str>,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |v: Option<String>| {
        if let Some(u) = v {
            let u = u.trim();
            if !u.is_empty() && !out.iter().any(|x| x == u) {
                out.push(u.to_string());
            }
        }
    };
    for id in [sender, target] {
        if let Some(rec) = get_agent(id) {
            push(rec.owner_user_id.clone());
            for g in &rec.guests {
                push(Some(g.clone()));
            }
        }
    }
    push(originator.map(str::to_string));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_peer_request_out_of_a_one_to_one_chat_grants_the_responder_no_surface() {
        let grant = chat_grant("chat-nicholas-sse", false, Some(true));
        assert_eq!(grant.surface, None);
        assert_eq!(
            grant.has_human,
            Some(false),
            "withheld surface and an answerable human must never travel together"
        );
    }

    #[test]
    fn a_responder_that_belongs_to_the_chat_keeps_it() {
        let grant = chat_grant("chat-project-group", true, Some(true));
        assert_eq!(grant.surface.as_deref(), Some("chat-project-group"));
        assert_eq!(grant.has_human, Some(true));
        let pair = chat_grant("chat-sse-pm", true, Some(false));
        assert_eq!(pair.surface.as_deref(), Some("chat-sse-pm"));
        assert_eq!(pair.has_human, Some(false));
    }

    #[test]
    fn a_delivery_with_no_chat_grants_nothing_and_claims_nothing() {
        for blank in ["", "   "] {
            let grant = chat_grant(blank, false, Some(true));
            assert_eq!(grant.surface, None, "a blank Chat id names no surface");
            assert_eq!(
                grant.has_human, None,
                "and asserts nothing about a human — unknown, not absent"
            );
        }
    }

    fn owners(rows: &[(&str, Option<&str>, &[&str])]) -> impl FnMut(&str) -> Option<OwnerRecord> {
        let map: std::collections::HashMap<String, OwnerRecord> = rows
            .iter()
            .map(|(id, owner, guests)| {
                let mut rec = OwnerRecord::new((*owner).map(str::to_string));
                rec.guests = guests.iter().map(|g| g.to_string()).collect();
                ((*id).to_string(), rec)
            })
            .collect();
        move |id: &str| map.get(id).cloned()
    }

    #[test]
    fn seed_unions_both_sides_and_originator() {
        let seed = aware_users_seed(
            owners(&[
                ("lucy", Some("owner-lucy"), &["guest-a"]),
                ("pm", Some("owner-pm"), &["guest-b"]),
            ]),
            "lucy",
            "pm",
            Some("originator-nicholas"),
        );
        assert_eq!(
            seed,
            vec![
                "owner-lucy".to_string(),
                "guest-a".to_string(),
                "owner-pm".to_string(),
                "guest-b".to_string(),
                "originator-nicholas".to_string(),
            ],
        );
    }

    #[test]
    fn seed_dedupes_the_originator() {
        let seed = aware_users_seed(
            owners(&[("lucy", Some("nicholas"), &[]), ("pm", Some("alice"), &[])]),
            "lucy",
            "pm",
            Some("nicholas"),
        );
        assert_eq!(seed, vec!["nicholas".to_string(), "alice".to_string()]);
    }

    #[test]
    fn seed_is_non_empty_from_acl_alone() {
        let seed = aware_users_seed(
            owners(&[
                ("lucy", Some("owner-lucy"), &[]),
                ("pm", Some("owner-pm"), &[]),
            ]),
            "lucy",
            "pm",
            None,
        );
        assert!(!seed.is_empty());
        assert_eq!(seed, vec!["owner-lucy".to_string(), "owner-pm".to_string()]);
    }

    #[test]
    fn seed_carries_originator_when_acl_is_empty() {
        let seed = aware_users_seed(owners(&[]), "unknown-a", "unknown-b", Some("nicholas"));
        assert_eq!(seed, vec!["nicholas".to_string()]);
    }

    #[test]
    fn seed_skips_blank_entries() {
        let seed = aware_users_seed(
            owners(&[("lucy", Some("   "), &["", "guest-a"]), ("pm", None, &[])]),
            "lucy",
            "pm",
            Some("  "),
        );
        assert_eq!(seed, vec!["guest-a".to_string()]);
    }
}
