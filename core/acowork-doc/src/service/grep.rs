//! Locate, don't read: line-oriented search inside one document body.
//!
//! ## Why this is separate from `doc_search`
//!
//! `doc_search` answers "**which documents** mention X" — a library-wide ranked
//! list with a snippet, enough to choose a document but not enough to touch it.
//! This module answers the question the next step needs: "**where** in this
//! document does X appear", with a line number, the matched line verbatim, and
//! the character offset that `doc_read` pages by.
//!
//! Together with `doc_edit` it makes the intended chain cheap and exact:
//!
//! ```text
//! doc_grep(ref, "旧标题")  → line 42, char_offset 1200, text "## 旧标题"
//! doc_read(ref, offset=1200) → the narrow window around it
//! doc_edit(ref, old_string="## 旧标题", new_string="## 新标题")
//! ```
//!
//! Without the first step the only way to find the exact `old_string` a
//! targeted edit needs is to read the whole body — which is the cost the
//! fragment-based tools exist to avoid.
//!
//! ## Coordinates
//!
//! `char_offset` is a **character** offset into the whole body, the same unit
//! as [`doc_read`](crate::mcp) 's `offset` parameter, so a hit hands the caller
//! the paging cursor for free. `line` / `column` are 1-based for humans and for
//! the model's own reasoning; they are never what a subsequent call passes.
//!
//! ## Matching
//!
//! Literal by default — a pattern is data, not a regex, unless the caller opts
//! in with `regex: true` (the `grep -F` / `grep -E` split). A caller grepping
//! for `foo(bar)` must not have to escape it. `ignore_case` is independent of
//! that choice. Every line contributes at most one hit (its first match), like
//! `grep`; `matches_on_line` reports how many it actually has, so a caller can
//! still tell "one occurrence" from "five".

use regex::Regex;

/// What to look for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepQuery {
    /// Literal text, or a pattern when `regex` is set. Must be non-empty.
    pub pattern: String,
    /// Treat `pattern` as a regular expression instead of literal text.
    pub regex: bool,
    /// Case-insensitive matching.
    pub ignore_case: bool,
    /// Lines of context to return around each hit (`0` = the hit line only).
    pub context: usize,
}

impl GrepQuery {
    /// Compile the pattern. Returned as a `Regex` even for the literal case, so
    /// the matching path is one code path — an escaped literal is just a regex
    /// that cannot fail.
    pub fn build(&self) -> Result<Regex, GrepError> {
        if self.pattern.is_empty() {
            return Err(GrepError::EmptyPattern);
        }
        let body = if self.regex {
            self.pattern.clone()
        } else {
            regex::escape(&self.pattern)
        };
        let source = if self.ignore_case {
            format!("(?i){body}")
        } else {
            body
        };
        Regex::new(&source).map_err(|e| GrepError::BadPattern(e.to_string()))
    }
}

/// Why a query could not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrepError {
    /// The pattern was empty (it would match every line).
    EmptyPattern,
    /// The caller asked for `regex: true` and the pattern does not compile.
    BadPattern(String),
}

impl GrepError {
    pub fn message(&self) -> String {
        match self {
            GrepError::EmptyPattern => "pattern must not be empty".to_string(),
            GrepError::BadPattern(reason) => {
                format!("invalid regular expression: {reason}")
            }
        }
    }
}

/// One matching line, with everything the caller needs to act on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepHit {
    /// 1-based line number.
    pub line: usize,
    /// 1-based character column of the first match in that line.
    pub column: usize,
    /// 0-based **character** offset of the line start in the whole body — the
    /// value to pass as `doc_read(offset=…)`.
    pub char_offset: usize,
    /// The matched line verbatim, **without** its terminator. Copy this into
    /// `doc_edit`'s `old_string` to replace exactly this line (append `\n` to
    /// replace the line break too).
    pub text: String,
    /// How many times the pattern occurs on this line.
    pub matches_on_line: usize,
    /// At most `context` preceding lines, oldest first, terminators stripped.
    pub before: Vec<String>,
    /// At most `context` following lines, terminators stripped.
    pub after: Vec<String>,
}

/// Result of a grep over one body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepOutcome {
    pub hits: Vec<GrepHit>,
    /// Matching lines found in total (may exceed `hits.len()` when capped).
    pub match_lines: usize,
    /// Lines in the body (so the caller can size a follow-up read).
    pub line_count: usize,
    /// Characters in the body — the `content_chars` a read would report.
    pub char_count: usize,
    /// The hit cap cut the result: there are more matching lines.
    pub truncated: bool,
}

/// Search `content` for `query`, skipping the first `offset` matching lines and
/// returning at most `max_matches` hits.
///
/// `offset` pages over the **matching lines**, not over the file's lines: a
/// caller that saw a capped page resumes exactly where it stopped. `match_lines`
/// is always the full count, so a page never looks like the whole answer.
pub fn grep(
    content: &str,
    query: &GrepQuery,
    offset: usize,
    max_matches: usize,
) -> Result<GrepOutcome, GrepError> {
    let re = query.build()?;
    let lines = split_lines(content);
    let line_count = lines.len();
    let char_count = content.chars().count();
    let mut hits: Vec<GrepHit> = Vec::new();
    let mut match_lines = 0usize;

    for (idx, (char_offset, text)) in lines.iter().enumerate() {
        let matches_on_line = re.find_iter(text).count();
        if matches_on_line == 0 {
            continue;
        }
        match_lines += 1;
        if match_lines <= offset || hits.len() >= max_matches {
            // Past the requested offset, keep counting only: the caller must
            // know its page is not the whole match set (same rule `doc_read`
            // follows when truncating).
            continue;
        }
        let first = re.find(text).expect("counted as matching above");
        let column = text[..first.start()].chars().count() + 1;
        let before_start = idx.saturating_sub(query.context);
        let after_end = (idx + 1 + query.context).min(line_count);
        hits.push(GrepHit {
            line: idx + 1,
            column,
            char_offset: *char_offset,
            text: text.clone(),
            matches_on_line,
            before: lines[before_start..idx]
                .iter()
                .map(|(_, t)| t.clone())
                .collect(),
            after: lines[idx + 1..after_end]
                .iter()
                .map(|(_, t)| t.clone())
                .collect(),
        });
    }

    Ok(GrepOutcome {
        // Truncated means "there is more after this page", which is true when
        // the page was cut short — whether by the cap or by nothing left.
        truncated: hits.len() + offset < match_lines,
        hits,
        match_lines,
        line_count,
        char_count,
    })
}

/// Split into `(char_offset_of_line_start, line_without_terminator)`.
///
/// CRLF is treated as one terminator, and the terminator is stripped in both
/// cases: a caller copying `text` into `old_string` gets the line, and
/// [`acowork_core::textedit`] handles the line-ending upgrade at edit time.
fn split_lines(content: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut chars = 0usize;
    for raw in content.split_inclusive('\n') {
        let text = raw
            .strip_suffix('\n')
            .map(|t| t.strip_suffix('\r').unwrap_or(t))
            .unwrap_or(raw);
        out.push((chars, text.to_string()));
        chars += raw.chars().count();
    }
    // `split_inclusive` yields nothing for an empty body; one empty line is a
    // more honest description of it (and keeps `line_count` non-zero).
    if out.is_empty() {
        out.push((0, String::new()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn literal(pattern: &str) -> GrepQuery {
        GrepQuery {
            pattern: pattern.to_string(),
            regex: false,
            ignore_case: false,
            context: 0,
        }
    }

    #[test]
    fn finds_a_line_and_its_coordinates() {
        let content = "# 标题\n\n旧段落\n\n尾注\n";
        let out = grep(content, &literal("旧段落"), 0, 10).unwrap();
        assert_eq!(out.hits.len(), 1);
        let hit = &out.hits[0];
        assert_eq!(hit.line, 3);
        assert_eq!(hit.column, 1);
        assert_eq!(hit.text, "旧段落");
        // char offset of the line start: "# 标题\n\n" = 6 chars.
        assert_eq!(hit.char_offset, 6);
        // …and it is the cursor `doc_read` would need (characters, not bytes:
        // "旧" is three UTF-8 bytes, which is exactly why the two units must
        // not be confused).
        let from_hit: String = content.chars().skip(hit.char_offset).take(3).collect();
        assert_eq!(from_hit, "旧段落");
    }

    #[test]
    fn pattern_is_literal_by_default() {
        let content = "call foo(bar) here\nfoo(bar) again\n";
        let out = grep(content, &literal("foo(bar)"), 0, 10).unwrap();
        assert_eq!(out.hits.len(), 2, "parentheses must not need escaping");
    }

    #[test]
    fn regex_opt_in_works_and_reports_bad_patterns() {
        let re = GrepQuery {
            pattern: "^## ".to_string(),
            regex: true,
            ignore_case: false,
            context: 0,
        };
        let out = grep("# 标题\n## 小节\n### 子节\n", &re, 0, 10).unwrap();
        assert_eq!(out.hits.len(), 1);
        assert_eq!(out.hits[0].text, "## 小节");

        let bad = GrepQuery {
            pattern: "([".to_string(),
            regex: true,
            ignore_case: false,
            context: 0,
        };
        assert!(matches!(bad.build(), Err(GrepError::BadPattern(_))));
    }

    #[test]
    fn ignore_case_is_independent_of_regex_mode() {
        let q = GrepQuery {
            pattern: "target".to_string(),
            regex: false,
            ignore_case: true,
            context: 0,
        };
        let out = grep("TARGET\n", &q, 0, 10).unwrap();
        assert_eq!(out.hits.len(), 1);
        assert_eq!(out.hits[0].column, 1);
    }

    #[test]
    fn counts_every_match_on_a_line_but_returns_one_hit() {
        let out = grep("a a a\nb\n", &literal("a"), 0, 10).unwrap();
        assert_eq!(out.hits.len(), 1);
        assert_eq!(out.hits[0].matches_on_line, 3);
        assert_eq!(out.match_lines, 1);
    }

    #[test]
    fn reports_the_column_of_the_first_match() {
        let out = grep("    return 1;\n", &literal("return"), 0, 10).unwrap();
        assert_eq!(out.hits[0].column, 5);
    }

    #[test]
    fn context_lines_surround_the_hit() {
        let q = GrepQuery {
            context: 1,
            ..literal("TARGET")
        };
        let out = grep("a\nb\nTARGET\nd\ne\n", &q, 0, 10).unwrap();
        let hit = &out.hits[0];
        assert_eq!(hit.before, vec!["b".to_string()]);
        assert_eq!(hit.after, vec!["d".to_string()]);
    }

    #[test]
    fn crlf_body_matches_and_strips_the_terminator() {
        let out = grep("a\r\nTARGET\r\nb\r\n", &literal("TARGET"), 0, 10).unwrap();
        assert_eq!(out.hits[0].text, "TARGET");
        assert_eq!(out.hits[0].line, 2);
    }

    #[test]
    fn cap_marks_the_page_as_truncated_and_still_counts() {
        let out = grep("x\nx\nx\nx\n", &literal("x"), 0, 2).unwrap();
        assert_eq!(out.hits.len(), 2);
        assert_eq!(out.match_lines, 4);
        assert!(out.truncated);
    }

    #[test]
    fn offset_pages_over_matching_lines() {
        let body = "x\na\nx\nb\nx\n";
        let first = grep(body, &literal("x"), 0, 2).unwrap();
        assert_eq!(first.hits.len(), 2);
        assert_eq!(first.match_lines, 3);
        assert!(first.truncated, "more matching lines remain");

        let second = grep(body, &literal("x"), 2, 2).unwrap();
        assert_eq!(second.hits.len(), 1);
        assert_eq!(second.hits[0].line, 5);
        assert!(!second.truncated, "this page is the tail");
        assert_eq!(second.match_lines, 3);
    }

    #[test]
    fn no_match_is_an_empty_result_not_an_error() {
        let out = grep("abc\n", &literal("zzz"), 0, 10).unwrap();
        assert!(out.hits.is_empty());
        assert_eq!(out.match_lines, 0);
        assert!(!out.truncated);
    }

    #[test]
    fn empty_pattern_is_refused() {
        assert_eq!(
            grep("abc", &literal(""), 0, 10).unwrap_err(),
            GrepError::EmptyPattern
        );
    }

    #[test]
    fn line_and_char_counts_describe_the_body() {
        let out = grep("a\nb\n", &literal("a"), 0, 10).unwrap();
        assert_eq!(out.line_count, 2);
        assert_eq!(out.char_count, 4);
        // Empty body still reports one (empty) line.
        let empty = grep("", &literal("a"), 0, 10).unwrap();
        assert_eq!(empty.line_count, 1);
        assert_eq!(empty.char_count, 0);
        assert!(empty.hits.is_empty());
    }
}
