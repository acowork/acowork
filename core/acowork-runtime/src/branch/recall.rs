//! Recall cost model and the two sizes a branch is served in (data model).
//!
//! The rule the whole design turns on: **briefs are free, details are not.**
//! A brief is resident and answers the follow-up; the detail costs a recall. So
//! every branch is served in two sizes — `goal + conclusion` (≈400 tok) by
//! default, and `goal + conclusion + evidence` (≈4 K) on `full=true` — and every
//! recall is charged against a budget the model cannot see or edit.
//!
//! Arithmetic that motivated the numbers (design §5): 250 branches × 4 K full
//! text = 1 M — a wrecked context; 250 × 400 = 100 K, still over the hard
//! ceiling, which is why the ceiling exists on top of the small default. Normal
//! sessions spend 5–15 recalls ≈ 2–6 K.
//!
//! Nothing here parses prose. The body is rendered from
//! [`ArchiveContract`]'s fields, so a bilingual session, a `verbose` contract
//! and a `unstructured` job fallback all take the same path.

use crate::branch::contract::ArchiveContract;
use crate::branch::layout::BranchKind;

/// Default recall size: `goal + conclusion`.
pub const CONCLUSION_TOKENS: u64 = 400;
/// `full=true` recall size: `goal + conclusion + evidence`.
pub const FULL_TOKENS: u64 = 4_000;
/// Recalls allowed per turn (design §5.1 L2).
pub const MAX_RECALLS_PER_TURN: u32 = 2;
/// Cumulative recall ceiling as a share of the usable window (soft / hard).
pub const SOFT_SHARE: f64 = 0.20;
pub const HARD_SHARE: f64 = 0.40;

/// Render a branch body for a recall: the conclusion by default, plus the
/// located `evidence` list when `full`.
///
/// The cut is announced, never silent: a model that hit [`FULL_TOKENS`] must
/// know there is more and that asking again will not help.
pub fn render_body(contract: &ArchiveContract, full: bool) -> String {
    let cap = if full { FULL_TOKENS } else { CONCLUSION_TOKENS };
    let mut out = format!("目标：{}
结论：{}", contract.goal, contract.conclusion);
    if full {
        if contract.evidence.is_empty() {
            out.push_str("

（本条无位置信息：结果是强制收尾的原文，没有经过 schema 校验）");
        } else {
            out.push_str("

做了什么：
");
            for line in &contract.evidence {
                out.push_str(&format!("- {line}
"));
            }
        }
    }
    // `truncate_to_tokens` already appends the "ask for full=true" marker, so a
    // body that hit the ceiling is never silently short.
    truncate_to_tokens(&out, cap)
}

/// Cut `text` down to `max_tokens`, ending with an explicit marker.
///
/// The cut is a character approximation refined by one re-measure; the marker
/// names the live pointer (`full=true`) so a model that hit the ceiling knows
/// there is more and how to get it.
pub fn truncate_to_tokens(text: &str, max_tokens: u64) -> String {
    if crate::token::count_text(text) as u64 <= max_tokens {
        return text.to_string();
    }
    // The token count of a prefix grows with its length, so the longest prefix
    // that still fits is a binary search — not a guess at "chars per token",
    // which is what made the first cut 10% over budget on CJK text.
    let chars: Vec<char> = text.chars().collect();
    let (mut fits, mut over) = (0usize, chars.len());
    while fits + 1 < over {
        let mid = (fits + over) / 2;
        let slice: String = chars[..mid].iter().collect();
        if crate::token::count_text(&slice) as u64 <= max_tokens {
            fits = mid;
        } else {
            over = mid;
        }
    }
    let mut cut: String = chars[..fits].iter().collect();
    cut.push_str("
…（已截断；传 full=true 取全文）");
    cut
}

/// What a recall is allowed to do right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecallGate {
    /// Charge it and return.
    Allowed,
    /// Third recall in one turn: refuse, the model is hoarding background.
    TurnExhausted,
    /// Cumulative ceiling reached: refuse with an alternative path, not an
    /// error — the task can still finish from briefs.
    SessionExhausted,
}

/// The host's recall ledger. Held by the runtime, never exposed as tool state.
#[derive(Debug, Clone)]
pub struct RecallBudget {
    usable: u64,
    spent: u64,
    this_turn: u32,
}

impl RecallBudget {
    pub fn new(usable_tokens: u64) -> Self {
        Self {
            usable: usable_tokens,
            spent: 0,
            this_turn: 0,
        }
    }

    /// Soft ceiling: a warning line in the return, not a refusal.
    pub fn soft(&self) -> u64 {
        (self.usable as f64 * SOFT_SHARE) as u64
    }

    /// Hard ceiling: the refusal point.
    pub fn hard(&self) -> u64 {
        (self.usable as f64 * HARD_SHARE) as u64
    }

    pub fn spent(&self) -> u64 {
        self.spent
    }

    pub fn recalls_this_turn(&self) -> u32 {
        self.this_turn
    }

    /// A new turn starts: the per-turn allowance resets, the session total does
    /// not (that is the whole point of having both).
    pub fn begin_turn(&mut self) {
        self.this_turn = 0;
    }

    /// Charge `tokens` against both counters and report what was served.
    ///
    /// The ceiling is checked *before* the charge, not after: a recall that
    /// would cross it is refused, because the overshoot is exactly what the
    /// ceiling exists to prevent. The first recall of a session is always
    /// allowed even if it alone exceeds the ceiling — a session whose usable
    /// window is tiny must still be able to read one detail rather than none.
    pub fn charge(&mut self, tokens: u64) -> RecallGate {
        if self.spent > 0 && (self.spent >= self.hard() || self.spent + tokens > self.hard()) {
            return RecallGate::SessionExhausted;
        }
        if self.this_turn >= MAX_RECALLS_PER_TURN {
            return RecallGate::TurnExhausted;
        }
        self.this_turn += 1;
        self.spent += tokens;
        RecallGate::Allowed
    }

    /// The budget line appended to every recall return (design §4.2).
    pub fn describe(&self) -> String {
        format!(
            "本会话已召回 {:.1}K / soft {}K / hard {}K；本轮剩余召回 {} 次。",
            self.spent as f64 / 1000.0,
            self.soft() / 1000,
            self.hard() / 1000,
            MAX_RECALLS_PER_TURN.saturating_sub(self.this_turn)
        )
    }
}

/// Build the tool return for one recall (design §4.2): header with the id and
/// which half was served, the body, then the budget line.
pub fn render_recall(id: &str, kind: BranchKind, body: &str, full: bool, budget: &RecallBudget) -> String {
    let what = match (kind, full) {
        (BranchKind::Job, false) => "结果首段",
        (BranchKind::Job, true) => "完整结果",
        (BranchKind::Archive, false) => "结论",
        (BranchKind::Archive, true) => "全文",
    };
    format!("[{id} · {what}]\n{body}\n\n{}", budget.describe())
}

/// The refusal text when a recall is blocked. Deliberately not an error: it
/// names the alternative (answer from briefs, or say what is missing) so the
/// model does not spend the next three turns retrying.
pub fn refusal(gate: RecallGate, budget: &RecallBudget) -> String {
    match gate {
        RecallGate::Allowed => String::new(),
        RecallGate::TurnExhausted => format!(
            "recall_limit: 单轮最多 {} 次详情召回，本轮已用完。请直接用目录里的 brief 作答。\n{}",
            MAX_RECALLS_PER_TURN,
            budget.describe()
        ),
        RecallGate::SessionExhausted => format!(
            "recall_budget_exhausted：细节召回已达 {}K。请基于 brief 现有结论作答；若确实缺信息，明确指出缺什么，或让用户确认。",
            budget.hard() / 1000
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contract() -> ArchiveContract {
        crate::branch::contract::validate(
            "把归档和子代理统一成一份 schema",
            "一份校验器，两个调用方",
            &[
                "branch/contract.rs::validate — 唯一校验器".to_string(),
                "`cargo test -p acowork-runtime branch::` 全绿".to_string(),
            ],
        )
        .expect("valid contract")
    }

    #[test]
    fn the_default_body_is_the_conclusion_and_full_adds_the_evidence() {
        let small = render_body(&contract(), false);
        assert!(small.contains("目标：把归档和子代理统一成一份 schema"));
        assert!(small.contains("结论：一份校验器，两个调用方"));
        assert!(!small.contains("branch/contract.rs::validate"), "evidence is not free: {small}");

        let full = render_body(&contract(), true);
        assert!(full.contains("做了什么："));
        assert!(full.contains("branch/contract.rs::validate"));
    }

    #[test]
    fn an_unstructured_job_body_says_it_has_no_locations() {
        let raw = crate::branch::contract::unstructured("跑完预算了，结果见上");
        let body = render_body(&raw, true);
        assert!(body.contains("无位置信息"), "{body}");
    }

    #[test]
    fn truncation_is_bounded_and_says_how_to_get_the_rest() {
        let long = "字".repeat(20_000);
        let cut = truncate_to_tokens(&long, CONCLUSION_TOKENS);
        assert!(crate::token::count_text(&cut) as u64 <= CONCLUSION_TOKENS + 40);
        assert!(cut.contains("full=true"));
    }

    #[test]
    fn short_text_is_not_touched() {
        assert_eq!(truncate_to_tokens("短", CONCLUSION_TOKENS), "短");
    }

    #[test]
    fn the_third_recall_in_one_turn_is_refused() {
        let mut b = RecallBudget::new(200_000);
        assert_eq!(b.charge(10), RecallGate::Allowed);
        assert_eq!(b.charge(10), RecallGate::Allowed);
        assert_eq!(b.charge(10), RecallGate::TurnExhausted);
        b.begin_turn();
        assert_eq!(b.charge(10), RecallGate::Allowed, "a new turn resets the allowance");
    }

    #[test]
    fn the_hard_ceiling_refuses_even_on_a_fresh_turn() {
        let mut b = RecallBudget::new(100_000);
        assert_eq!(b.hard(), 40_000);
        b.charge(39_990);
        b.begin_turn();
        assert_eq!(b.charge(100), RecallGate::SessionExhausted);
        assert!(refusal(RecallGate::SessionExhausted, &b).contains("brief"));
    }

}