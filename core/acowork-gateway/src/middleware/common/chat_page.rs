//! One bounded page of chat history — the byte budget every reader shares
//! (ADR-096, ADR-137 D4).
//!
//! The caps live here because two processes read the same window: the
//! `chat_history_read` endpoint (for a Chat agent) and the group-routing
//! judgement (ADR-137). A second copy of the rule is a second way for the two
//! to disagree about what "the recent window" is.

/// Hard cap on rows per page (§9): the tool description states it, the server
/// enforces it.
pub const MAX_PAGE_COUNT: usize = 50;

/// Approximate byte budget per page, spent from the newest row backwards.
pub const MAX_PAGE_BYTES: usize = 32 * 1024;

/// Spend a chat-history page's byte budget from the **newest** row backwards
/// and report whether older rows had to be dropped.
///
/// `messages` arrives oldest-first (it is the tail window of the conversation),
/// so the front of the slice is the oldest context and the back is what the
/// reader is actually asking about. Budgeting from the front would silently
/// remove the newest rows — for a reader that means routing a message whose own
/// row was dropped (ADR-099). The newest row is always kept, even if it alone
/// exceeds `max_bytes`: one oversized message must never degrade into an
/// empty page. The output stays chronological.
pub fn apply_page_budget(
    messages: Option<&Vec<serde_json::Value>>,
    max_bytes: usize,
) -> (Vec<serde_json::Value>, bool) {
    let mut kept: Vec<serde_json::Value> = Vec::new();
    let mut truncated = false;
    if let Some(arr) = messages {
        let mut bytes = 0usize;
        for m in arr.iter().rev() {
            let len = serde_json::to_string(m).map(|s| s.len()).unwrap_or(0);
            if !kept.is_empty() && bytes + len > max_bytes {
                truncated = true;
                break;
            }
            bytes += len;
            kept.push(m.clone());
        }
        kept.reverse();
    }
    (kept, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_is_spent_from_the_newest_row_backwards() {
        let rows: Vec<serde_json::Value> = (0..5)
            .map(|i| serde_json::json!({ "i": i, "pad": "x".repeat(40) }))
            .collect();
        let (kept, truncated) = apply_page_budget(Some(&rows), 100);
        assert!(truncated);
        assert_eq!(kept.len(), 1, "the newest row wins the budget first");
        assert_eq!(kept.last().unwrap()["i"], 4, "output stays chronological");
        let (kept, truncated) = apply_page_budget(Some(&rows), 10_000);
        assert!(!truncated);
        assert_eq!(kept.len(), 5);
        // The newest row is kept even when it alone blows the budget.
        let (one, _) = apply_page_budget(Some(&rows[..1].to_vec()), 1);
        assert_eq!(one.len(), 1);
        assert_eq!(apply_page_budget(None, 100), (Vec::new(), false));
    }
}
