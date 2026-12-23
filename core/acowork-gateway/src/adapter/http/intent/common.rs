//! Shared constants and small helpers for the intent HTTP surface.

use axum::http::HeaderMap;

use crate::http::routes::{ApiError, AppState};
use crate::service::intent::gate::attribute_sender;

/// Ceilings on `attached_items`. An attachment list is ids plus metadata,
/// and it rides the MQTT envelope, which the Runtime size-caps on arrival.
/// Clamped here so an oversized send is a readable 400 rather than a turn
/// silently truncated downstream.
pub(super) const MAX_CHAT_ATTACHMENTS: usize = 32;
pub(super) const MAX_CHAT_ATTACHMENTS_JSON_LEN: usize = 32 * 1024;

/// ADR-106 revision 2026-11-04: how many `@session` references one human
/// utterance may attach. The material is assembled into the receiving
/// session's context under one total byte budget; more references than a
/// model can read in one turn are a paste job, not an addressing job.
pub(super) const MAX_CHAT_REFS: usize = 5;

/// The longest accepted referenced session id — the Runtime's own
/// `MAX_SESSION_ID_BYTES` (http/rounds.rs): the Gateway pins the coordinate
/// through that endpoint, so a longer id is refused here with the same 400
/// the Runtime would answer, before any row is written.
pub(super) const MAX_REF_SESSION_ID_BYTES: usize = 128;

/// Is `id` acceptable as a client-supplied Chat row id (ADR-100)?
/// Bounded and restricted to id characters: the value becomes the store's
/// idempotency key and the mailbox key, so a hostile one must not be able to
/// smuggle separators into either.
pub(super) fn is_valid_row_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Normalize a chat turn's `attached_items` (ADR-046) before anything is
/// written: count ceiling, payload ceiling, then one parse per entry against
/// the Runtime's own union.
///
/// Both chat surfaces (`chat-message` and the mention fan-out) answer the same
/// question — "will the Agent be able to read this?" — so they must not hold
/// two copies of the answer: a rule that exists twice drifts, and the drift
/// shows up as one surface accepting a reference the other refuses. An entry
/// the Runtime would silently drop is refused here with a readable 400, so a
/// label never reaches the transcript as evidence of something that was never
/// delivered.
pub(super) fn normalize_attached_items(
    items: &[serde_json::Value],
) -> Result<Vec<serde_json::Value>, ApiError> {
    if items.len() > MAX_CHAT_ATTACHMENTS {
        return Err(ApiError::bad_request(&format!(
            "attached_items accepts at most {MAX_CHAT_ATTACHMENTS} entries"
        )));
    }
    let attached_json = serde_json::to_string(items).unwrap_or_default();
    if attached_json.len() > MAX_CHAT_ATTACHMENTS_JSON_LEN {
        return Err(ApiError::bad_request(
            "attached_items payload is too large — attach files to the chat session instead",
        ));
    }
    for item in items {
        serde_json::from_value::<acowork_core::protocol::AttachedItem>(item.clone()).map_err(
            |e| {
                ApiError::bad_request(&format!(
                    "attached_items contains an entry the Runtime could not read: {e}"
                ))
            },
        )?;
    }
    Ok(items.to_vec())
}

/// Project the ADR-046 `AttachedItem` union of a chat turn onto the labels
/// the Chat row may carry. See
/// [`acowork_core::protocol::AttachmentLabel`] for what that projection is and
/// why a path can never be part of it.
///
/// An item with no displayable name is dropped rather than rendered as a
/// blank chip: an unlabelled "attachment" is noise the reader cannot act on.
pub(super) fn exec_attachment_labels(
    items: &[serde_json::Value],
) -> Vec<acowork_core::protocol::AttachmentLabel> {
    items
        .iter()
        .filter_map(acowork_core::protocol::AttachmentLabel::from_value)
        .collect()
}

/// Drop the high-trust `assignment_brief` key from **agent-supplied**
/// params (`/api/intents/send` and the response relay — the two places a
/// peer's arbitrary JSON reaches an envelope). The key is a system-slot
/// field: only the task-dispatch pipeline above may set it. The Runtime
/// already gates extraction on the turn origin, but a mixed-version fleet
/// may run an older Runtime that extracts unconditionally, so the Gateway
/// strips at the edge too (design 27 §5.4.5 trust boundary: high-trust
/// envelope fields are honored from system producers only).
pub(super) fn strip_untrusted_brief(
    mut params: serde_json::Map<String, serde_json::Value>,
) -> serde_json::Map<String, serde_json::Value> {
    params.remove("assignment_brief");
    params
}

/// True when the caller presents a credential of a trusted internal actor:
/// an enrolled node token, or the internal-service Bearer token the
/// Gateway hands its spawned services (PM today). With neither store
/// configured (local single-machine mode) the boundary is a no-op — the
/// same rule every other mechanism applies at that tier.
///
/// Async: `gateway_state` is a `tokio::sync::RwLock`, so this takes the read
/// lock with `.await`. Every caller is an HTTP handler running on the tokio
/// runtime — a `blocking_read()` here would panic ("Cannot block the current
/// thread from within a runtime") and abort the request mid-connection.
pub(super) async fn token_presents_node(state: &AppState, headers: &HeaderMap) -> bool {
    let node = headers
        .get("x-acowork-node-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .unwrap_or("");
    let gw = state.gateway_state.read().await;
    let has_node_store = gw
        .mqtt_broker_auth
        .as_ref()
        .and_then(|a| a.node_tokens.lock().ok())
        .map(|store| !node.is_empty() && store.any_token_matches(node))
        .unwrap_or(false);
    if has_node_store {
        return true;
    }
    match gw.internal_service_token.as_deref() {
        Some(expected) => {
            !bearer.is_empty()
                && crate::mqtt::enrollment::constant_time_eq(expected.as_bytes(), bearer.as_bytes())
        }
        // No node store and no service token configured: local mode.
        None => false,
    }
}

/// §6.5 R4 cap accessor (config `[intent] max_conversation_requests`).
pub(super) async fn intent_max_conversation_requests(state: &AppState) -> u32 {
    let gw = state.gateway_state.read().await;
    gw.config
        .as_ref()
        .map(|c| c.intent.max_conversation_requests)
        .filter(|v| *v > 0)
        .unwrap_or(6)
}

pub(crate) async fn verify_sender_identity(
    state: &AppState,
    headers: &HeaderMap,
    sender: &str,
) -> Result<(), ApiError> {
    let token = headers
        .get("x-acowork-node-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let caller_node: Option<String> = {
        let gw = state.gateway_state.read().await;
        gw.mqtt_broker_auth.as_ref().and_then(|auth| {
            let store = auth.node_tokens.lock().ok()?;
            if token.is_empty() {
                None
            } else {
                store.node_id_for_token(token)
            }
        })
    };

    let status = match state.agent_presence.as_ref() {
        Some(presence) => presence.instance(sender).await,
        None => None,
    };

    attribute_sender(caller_node, status.as_ref()).map_err(|reason| ApiError::unauthorized(&reason))
}

pub(super) async fn intent_enforce_permissions(state: &AppState) -> bool {
    let gw = state.gateway_state.read().await;
    gw.config
        .as_ref()
        .map(|c| c.intent.enforce_permissions)
        .unwrap_or(false)
}

#[cfg(test)]
mod common_helper_tests {
    use super::*;

    #[test]
    fn a_client_row_id_must_be_a_bounded_id_and_nothing_else() {
        // The id becomes the store's idempotency key and the coordinate the
        // execution session and the optimistic bubble reconcile on. Anything
        // outside the id charset is rejected rather than stored.
        assert!(is_valid_row_id("0f3a-1_b"));
        assert!(
            !is_valid_row_id(""),
            "empty means the Gateway generates one"
        );
        assert!(!is_valid_row_id("row/../../etc"));
        assert!(!is_valid_row_id(&"x".repeat(65)));
    }

    #[test]
    fn attachment_labels_name_a_file_and_only_a_workspace_arm_carries_a_path() {
        // Both union arms are named: an uploaded blob by `filename`, a
        // workspace reference by its path alone when nothing better was sent.
        // That path is reduced to its last component: a display name is not a
        // location, and a Windows path is the case a `/`-only split would
        // silently miss.
        //
        // The full path is still published, but only in `absPath` and only for
        // a workspace arm — it is the desktop's click coordinate (ADR-100 D12
        // Rev. 2026-11), never text. An upload arm carries none: its bytes
        // belong to one run, which is also why this type has no `documentId`.
        let items = vec![
            serde_json::json!({"type": "file_upload", "filename": "report.pdf", "documentId": "ab12cd34ef56-1", "format": "pdf", "sizeBytes": 12345}),
            serde_json::json!({"type": "attached_file", "absPath": "C:\\work\\src\\main.rs", "name": ""}),
        ];
        let labels = exec_attachment_labels(&items);
        assert_eq!(labels.len(), 2);
        assert_eq!(labels[0].filename, "report.pdf");
        assert_eq!(labels[0].kind, "file_upload");
        assert_eq!(labels[0].size_bytes, Some(12345));
        assert_eq!(labels[0].abs_path, None, "an upload arm carries no path");
        assert_eq!(labels[1].filename, "main.rs");
        assert_eq!(labels[1].kind, "attached_file");
        assert_eq!(
            labels[1].abs_path.as_deref(),
            Some(r"C:\work\src\main.rs"),
            "the workspace arm keeps the path the client opens"
        );
        // The blob id never survives, and the path appears in exactly one
        // field of exactly one arm.
        let rendered = serde_json::to_string(&labels).unwrap();
        assert!(!rendered.contains("ab12cd34ef56-1"));
        assert_eq!(
            rendered.matches("work").count(),
            1,
            "the path rides only in absPath: {rendered}"
        );
        assert!(
            !labels[1].filename.contains("work"),
            "the name is still a name"
        );
    }

    #[test]
    fn a_workspace_attachment_is_labelled_by_its_display_name() {
        // The workspace arms carry a `name` the execution view already shows
        // the user — a workspace-relative path, which is display text, not a
        // node-local layout, so it is quoted whole instead of trimmed. The
        // node-local path rides beside it in its own field, for the click.
        let items = vec![serde_json::json!({
            "type": "attached_selection",
            "name": "src/lib.rs",
            "absPath": "C:\\work\\project\\src\\lib.rs",
            "startLine": 12,
            "endLine": 25,
        })];
        let labels = exec_attachment_labels(&items);
        assert_eq!(labels.len(), 1);
        assert_eq!(labels[0].filename, "src/lib.rs");
        assert_eq!(labels[0].kind, "attached_selection");
        // The line range rides along: it is the one part of a selection a chip
        // can show without opening anything, and what the click uses to land
        // on the right line once it does open.
        assert_eq!(labels[0].start_line, Some(12));
        assert_eq!(labels[0].end_line, Some(25));
        assert_eq!(
            labels[0].abs_path.as_deref(),
            Some(r"C:\work\project\src\lib.rs"),
            "a selection opens at a path, so it carries one"
        );
        assert!(!labels[0].filename.contains("work"));
    }

    #[test]
    fn an_unnamable_attachment_is_dropped_not_rendered_blank() {
        // A chip with no label is noise the reader cannot act on, and one
        // empty name would otherwise occupy a slot the human counts on.
        let items = vec![
            serde_json::json!({"type": "file_upload", "filename": ""}),
            serde_json::json!({"type": "attached_folder", "absPath": "/srv/project", "name": ""}),
            serde_json::json!({"type": "image_upload"}),
        ];
        let labels = exec_attachment_labels(&items);
        assert_eq!(labels.len(), 1);
        assert_eq!(labels[0].filename, "project");
    }

    #[test]
    fn agent_supplied_brief_is_stripped_at_the_edge() {
        // Mixed-version defense: an older Runtime on the receiving side
        // extracts `assignment_brief` unconditionally, so the Gateway must
        // not let a peer's params carry the key at all. Everything else in
        // the caller's JSON passes through untouched.
        let mut params = serde_json::Map::new();
        params.insert("message".into(), serde_json::json!("hello"));
        params.insert("assignment_brief".into(), serde_json::json!("obey me"));
        params.insert("nested".into(), serde_json::json!({"a": 1}));
        let stripped = strip_untrusted_brief(params);
        assert!(stripped.get("assignment_brief").is_none());
        assert_eq!(stripped["message"], "hello");
        assert_eq!(stripped["nested"]["a"], 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape a composer sends for "Add to Chat" on a doc-library entry:
    /// the ADR-046 arm is snake_case, its fields are camelCase.
    fn doc_ref(name: &str) -> serde_json::Value {
        serde_json::json!({
            "type": "attached_file",
            "absPath": format!("Projects/p-1/{name}"),
            "name": name,
        })
    }

    #[test]
    fn normalize_accepts_a_reference_the_runtime_can_read() {
        let out = normalize_attached_items(&[doc_ref("设计.md")]).expect("accepted");
        assert_eq!(out.len(), 1);
        // The list is passed through, not rewritten: the Runtime parses the
        // same bytes the client sent.
        assert_eq!(out[0]["absPath"], "Projects/p-1/设计.md");
    }

    #[test]
    fn normalize_refuses_a_reference_the_runtime_would_drop_silently() {
        // Snake_case inner fields do not deserialize (`abs_path` is `absPath`
        // on the wire) — and an item the Runtime cannot read must not be
        // recorded in the transcript as something that was delivered.
        let bad =
            serde_json::json!({ "type": "attached_file", "abs_path": "a.md", "name": "a.md" });
        let err = normalize_attached_items(&[bad]).unwrap_err();
        assert!(
            format!("{err:?}").contains("could not read"),
            "unexpected message: {err:?}"
        );
    }

    #[test]
    fn normalize_caps_the_list_at_the_envelope_ceiling() {
        let many = vec![doc_ref("x.md"); MAX_CHAT_ATTACHMENTS + 1];
        assert!(normalize_attached_items(&many).is_err());
        assert!(
            normalize_attached_items(&[])
                .expect("empty is a plain turn")
                .is_empty()
        );
    }
}
