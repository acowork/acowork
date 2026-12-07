//! Recall cost model and the two-part return (data model).
//!
//! The rule the whole design turns on: **briefs are free, details are not.**
//! A brief is resident and answers the follow-up; a detail costs a recall. So
//! every detail is served in two sizes (conclusion ≈400 tok by default, full
//! ≈2 K on request) and every recall is charged against a budget the model
//! cannot see or edit.
//!
//! Arithmetic that motivated the numbers (design §5): 250 branches × 2 K full
//! text = 500 K — a wrecked context; 250 × 400 = 100 K, still over the hard
//! ceiling, which is why the ceiling exists on top of the small default. Normal
//! sessions spend 5–15 recalls ≈ 2–6 K.

use crate::branch::layout::BranchKind;
use crate::branch::projection::{one_line_brief, MAX_BRIEF_CHARS};

/// Default detail size: the conclusion section only.
pub const CONCLUSION_TOKENS: u64 = 400;
/// `full=true` detail size.
pub const FULL_TOKENS: u64 = 2_000;
/// A job result this short is inlined into the trunk instead of becoming a
/// pointer: reading a brief back costs a recall (~400 tok plus a tool round),
/// which is more than re-stating the whole result (design §8.4).
pub const SUBAGENT_INLINE_MAX_TOKENS: u64 = 800;
/// Recalls allowed per turn (design §5.1 L2).
pub const MAX_RECALLS_PER_TURN: u32 = 2;
/// Cumulative recall ceiling as a share of the usable window (soft / hard).
pub const SOFT_SHARE: f64 = 0.20;
pub const HARD_SHARE: f64 = 0.40;

/// The first line of a detail/result, as the branch brief.
///
/// Used for job results (the subagent's own first line is the brief, design
/// §8.2) and as the orphan-recovery fallback. Rule-based on purpose: a brief
/// recovered by an extra model call would be a second chance to get the most
/// important sentence wrong.
pub fn brief_from_text(text: &str) -> String {
    let trimmed = text.trim_start();
    // A detail file starts with `## 结论`; its first body line is the brief.
    let body = if trimmed.starts_with("## ") {
        trimmed
            .lines()
            .skip(1)
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
    } else {
        trimmed.lines().next().unwrap_or("")
    };
    one_line_brief(body)
}

/// Split a detail into `(conclusion, details)`.
///
/// Archive details are written as `## 结论` + `## 细节`; anything else (a job
/// result, a hand-edited file) has no conclusion section and is its own
/// conclusion.
pub fn split_detail(detail: &str) -> (String, String) {
    let mut conclusion = String::new();
    let mut details = String::new();
    let mut section = 0u8;
    for line in detail.lines() {
        if let Some(rest) = line.trim_start().strip_prefix("## ") {
            section = if rest.trim().starts_with("结论") {
                1
            } else if rest.trim().starts_with("细节") {
                2
            } else {
                0
            };
            continue;
        }
        match section {
            1 => {
                conclusion.push_str(line);
                conclusion.push('\n');
            }
            2 => {
                details.push_str(line);
                details.push('\n');
            }
            _ => {
                // Text before any heading belongs to the conclusion: a job
                // result has no headings at all, and dropping its body would
                // make `context_recall(J-*)` return nothing.
                conclusion.push_str(line);
                conclusion.push('\n');
            }
        }
    }
    if conclusion.trim().is_empty() {
        conclusion = detail.to_string();
    }
    (conclusion.trim().to_string(), details.trim().to_string())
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

/// The brief contract (design §2.6.1).
///
/// A brief that narrates process ("讨论了上下文管理") forces a recall; a brief
/// that states the conclusion ("确认 CAMERA + 运行时申请") does not. This check
/// is the enforcement half of that — soft, because the real judge is the model,
/// but a brief that opens with process narration is refused outright.
pub fn validate_brief(brief: &str) -> Result<(), String> {
    let brief = brief.trim();
    if brief.is_empty() {
        return Err("brief 为空".to_string());
    }
    if brief.chars().count() > MAX_BRIEF_CHARS {
        return Err(format!(
            "brief 超过 {MAX_BRIEF_CHARS} 字符（{}）",
            brief.chars().count()
        ));
    }
    if brief.contains('\n') {
        return Err("brief 必须是单行".to_string());
    }
    const PROCESS_OPENERS: [&str; 8] = [
        "讨论了", "分析了", "研究了", "梳理了", "了解了", "查看了", "排查了", "确认了一下",
    ];
    if PROCESS_OPENERS.iter().any(|p| brief.starts_with(p)) {
        return Err(format!(
            "brief 是过程叙述（以「{}」开头）：请写结论、具体值或未决项",
            brief.chars().take(3).collect::<String>()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_brief_comes_from_the_conclusion_line_of_a_detail() {
        let detail = "## 结论\n确认 CAMERA + 运行时申请，统一走 build_mobile.ps1\n\n## 细节\n…";
        assert_eq!(
            brief_from_text(detail),
            "确认 CAMERA + 运行时申请，统一走 build_mobile.ps1"
        );
    }

    #[test]
    fn a_job_result_uses_its_own_first_line() {
        let result = "CI 三平台矩阵已确认：windows-latest / macos-14 / ubuntu-22.04\n\n详情…";
        assert_eq!(
            brief_from_text(result),
            "CI 三平台矩阵已确认：windows-latest / macos-14 / ubuntu-22.04"
        );
    }

    #[test]
    fn split_detail_keeps_both_halves() {
        let (c, d) = split_detail("## 结论\n结论行\n\n## 细节\n细节行\n");
        assert_eq!(c, "结论行");
        assert_eq!(d, "细节行");
    }

    #[test]
    fn a_headingless_detail_is_all_conclusion() {
        let (c, d) = split_detail("就是一段话");
        assert_eq!(c, "就是一段话");
        assert!(d.is_empty());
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

    #[test]
    fn a_process_narration_brief_is_rejected() {
        assert!(validate_brief("讨论了上下文管理的几种做法").is_err());
        assert!(validate_brief("确认 CAMERA + 运行时申请，统一走 build_mobile.ps1").is_ok());
        assert!(validate_brief(&"字".repeat(MAX_BRIEF_CHARS + 1)).is_err());
        assert!(validate_brief("").is_err());
    }
}