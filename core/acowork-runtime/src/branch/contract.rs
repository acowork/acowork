//! The one schema both an archive and a subagent job answer with (data model).
//!
//! ```json
//! { "goal": "what this stretch was for",
//!   "conclusion": "result / decision / open items",
//!   "evidence": ["location — concluding fact"] }
//! ```
//!
//! This module is pure functions: no IO, no model calls, no paths. It exists so
//! that `context_archive` and a subagent's final answer are validated by **the
//! same** code, and so the rendered `.detail.md` is a *render* — written once,
//! never parsed back (design §4).
//!
//! ## Why there is no text matching here
//!
//! The obvious way to check "did the model give me evidence and not a diary" is
//! to look for the words `## 结论` / `## Conclusion`. That breaks the moment a
//! session is bilingual, and it silently makes the validator a second parser of
//! a format the model is free to write in. So the check is **structural**: the
//! fields are non-empty, every `evidence` entry carries a locator, and a
//! conclusion that reads like process narration is *flagged*, not rejected.
//!
//! A locator is punctuation-shaped, not word-shaped: backticks, a path slash, a
//! line/scope colon (ASCII or fullwidth), a `#` fragment. `layout.rs:120`,
//! `` `cargo test -p acowork-runtime` ``, `branch/recall.rs::truncate_to_tokens`
//! all pass; "updated the parser" does not — and should not, because evidence
//! without a location cannot restore the work it describes.

/// Hard cap on the derived `brief` (`goal → conclusion`), in chars.
///
/// **Reject, never truncate**: a brief cut mid-sentence is a worse index than a
/// refusal that makes the model say less.
pub const MAX_BRIEF_CHARS: usize = 512;

/// How much to trust the shape of what came back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    /// Parsed, all fields present, every evidence entry located.
    Structured,
    /// Valid, but the conclusion reads like a process log. Kept, flagged.
    Verbose,
    /// No valid JSON at all (a subagent hard-finalised on budget/timeout).
    /// `goal` falls back to the first line, the raw answer is kept verbatim, and
    /// the result is never lost.
    Unstructured,
}

impl Quality {
    pub fn as_str(self) -> &'static str {
        match self {
            Quality::Structured => "structured",
            Quality::Verbose => "verbose",
            Quality::Unstructured => "unstructured",
        }
    }
}

/// A validated archive/job contract.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ArchiveContract {
    pub goal: String,
    pub conclusion: String,
    pub evidence: Vec<String>,
    #[serde(default = "default_quality")]
    pub quality: Quality,
}

pub(crate) fn default_quality() -> Quality {
    Quality::Structured
}

impl ArchiveContract {
    /// The index line the model later reads instead of the detail:
    /// `goal → conclusion`, capped at [`MAX_BRIEF_CHARS`] by **rejection**.
    pub fn brief(&self) -> Result<String, String> {
        let brief = format!("{} → {}", self.goal.trim(), self.conclusion.trim());
        if brief.chars().count() > MAX_BRIEF_CHARS {
            return Err(format!(
                "brief would be {} chars, the limit is {MAX_BRIEF_CHARS}: shorten `goal` and \
                 `conclusion` (move the detail into `evidence`)",
                brief.chars().count()
            ));
        }
        Ok(brief)
    }

    /// The rendered `detail.md`. Display only — never read back, never parsed.
    pub fn render_detail(&self) -> String {
        let (goal, conclusion, did) = if is_mostly_cjk(&self.goal) {
            ("目标", "结论", "做了什么")
        } else {
            ("Goal", "Conclusion", "What was done")
        };
        let mut out = format!("## {goal}\n\n{}\n\n## {conclusion}\n\n{}\n", self.goal.trim(), self.conclusion.trim());
        out.push_str(&format!("\n## {did}\n\n"));
        for line in &self.evidence {
            out.push_str(&format!("- {}\n", line.trim()));
        }
        out
    }

    /// `quality` of a well-formed contract, downgraded to [`Quality::Verbose`]
    /// when the conclusion narrates the process instead of stating the outcome.
    fn with_quality(mut self) -> Self {
        if self.quality == Quality::Structured && looks_like_a_process_log(&self.conclusion) {
            self.quality = Quality::Verbose;
        }
        self
    }
}

/// Validate the three fields. Errors are returned verbatim to the model, so they
/// say what to fix — they are the only feedback channel the model gets.
pub fn validate(goal: &str, conclusion: &str, evidence: &[String]) -> Result<ArchiveContract, String> {
    let goal = goal.trim();
    let conclusion = conclusion.trim();
    if goal.is_empty() {
        return Err("`goal` is empty: say what this stretch of work was for".to_string());
    }
    if conclusion.is_empty() {
        return Err(
            "`conclusion` is empty: state the result, the decisions, and anything left open"
                .to_string(),
        );
    }
    let evidence: Vec<String> = evidence
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if evidence.is_empty() {
        return Err(
            "`evidence` is empty: one entry per concluded fact, each with a location \
             (`path:function`, `path:120`, or a backticked command)"
                .to_string(),
        );
    }
    if let Some(bad) = evidence.iter().find(|e| !has_locator(e)) {
        return Err(format!(
            "`evidence` entry has no location: {bad:?}\n\
             Every entry needs one — `src/branch/layout.rs:120`, \
             `branch/recall.rs::truncate_to_tokens`, or `` `cargo test -p acowork-runtime` ``.\n\
             Locations are what makes the detail restorable; without one the fact is unrecoverable."
        ));
    }
    Ok(ArchiveContract {
        goal: goal.to_string(),
        conclusion: conclusion.to_string(),
        evidence,
        quality: Quality::Structured,
    }
    .with_quality())
}

/// Fallback when a job could not answer in the schema in time: keep everything.
pub fn unstructured(raw: &str) -> ArchiveContract {
    let first_line = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("(empty result)");
    ArchiveContract {
        goal: truncate_chars(first_line, 200),
        conclusion: truncate_chars(raw.trim(), 4000),
        evidence: Vec::new(),
        quality: Quality::Unstructured,
    }
}

/// Does this entry name a place? Punctuation-shaped, so it is language-neutral.
fn has_locator(entry: &str) -> bool {
    if entry.contains('`') {
        return true;
    }
    entry.split_whitespace().any(|token| {
        let token = token
            .trim_matches(|c: char| "，。；、（）()[]「」\"'《》,.;".contains(c));
        // A bare separator ("—", "-") is not a location.
        let meaningful = token.chars().filter(|c| c.is_alphanumeric()).count() >= 2;
        // `：` is the fullwidth colon: a Chinese session writes `layout.rs：120`.
        meaningful && token.contains(['/', ':', '：', '#'])
    })
}

/// `## 目标` for a Chinese contract, `## Goal` for anything else. The rendered
/// file is display-only, so a character-count heuristic is enough — and unlike a
/// language config lookup it cannot be missing at the call site.
fn is_mostly_cjk(text: &str) -> bool {
    let sample: String = text.chars().take(200).collect();
    let total = sample.chars().filter(|c| !c.is_whitespace()).count();
    if total == 0 {
        return false;
    }
    let cjk = sample
        .chars()
        .filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c))
        .count();
    cjk * 2 > total
}

/// A conclusion that reads like a diary ("first I read…, then I tried…") is
/// flagged, not rejected: rejecting would lose the work over a style rule.
fn looks_like_a_process_log(conclusion: &str) -> bool {
    if conclusion.contains("```") {
        return true;
    }
    let chars = conclusion.chars().count();
    if chars > 1200 {
        return true;
    }
    // Narration markers, counted rather than matched: a conclusion that uses
    // several of them is retelling the steps, not stating the outcome.
    const MARKERS: [&str; 8] = [
        "first", "then i", "next i", "finally", "首先", "然后", "接着", "最后",
    ];
    let lowered = conclusion.to_lowercase();
    MARKERS.iter().filter(|m| lowered.contains(*m)).count() >= 3
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_located_contract_validates_and_derives_its_brief() {
        let c = validate(
            "unify the archive path",
            "one schema now serves both the archive and a job",
            &ev(&["branch/contract.rs::validate — single validator", "`cargo test -p acowork-runtime` green"]),
        )
        .expect("valid");
        assert_eq!(c.quality, Quality::Structured);
        assert_eq!(
            c.brief().unwrap(),
            "unify the archive path → one schema now serves both the archive and a job"
        );
        assert!(c.render_detail().contains("- branch/contract.rs::validate"));
    }

    #[test]
    fn evidence_without_a_location_is_refused() {
        let err = validate("g", "c", &ev(&["updated the parser"])).unwrap_err();
        assert!(err.contains("no location"), "{err}");
    }

    #[test]
    fn a_fullwidth_colon_counts_as_a_location() {
        // A zh-CN session writes `layout.rs：120`; the fullwidth colon must pass.
        assert!(validate("g", "c", &ev(&["layout.rs：120 起点改成字节锚点"])).is_ok());
        assert!(validate("g", "c", &ev(&["branch/布局.rs 第 120 行"])).is_ok());
        // Prose with no locator punctuation at all is refused: "see line 120" is
        // not a path, and a fact nobody can navigate to cannot restore the work.
        assert!(validate("g", "c", &ev(&["见第 120 行"])).is_err());
    }

    #[test]
    fn an_over_long_brief_is_rejected_not_truncated() {
        let long = "x".repeat(MAX_BRIEF_CHARS);
        let c = validate(&long, "y", &ev(&["a/b.rs:1 — z"])).expect("fields are individually fine");
        let err = c.brief().unwrap_err();
        assert!(err.contains("512"), "{err}");
    }

    #[test]
    fn a_process_log_is_flagged_but_kept() {
        let c = validate(
            "g",
            "首先我读了代码，然后我改了它，接着我跑了测试，最后它通过了",
            &ev(&["a/b.rs:1 — changed"]),
        )
        .expect("kept");
        assert_eq!(c.quality, Quality::Verbose);
        assert!(c.conclusion.contains("最后"));
    }

    #[test]
    fn an_unstructured_result_keeps_its_text() {
        let c = unstructured("the subagent ran out of budget\nhere is what it had");
        assert_eq!(c.quality, Quality::Unstructured);
        assert_eq!(c.goal, "the subagent ran out of budget");
        assert!(c.conclusion.contains("here is what it had"));
    }
}