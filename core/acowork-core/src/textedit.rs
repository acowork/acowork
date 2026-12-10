//! Pure text-replacement engine: "find `old`, splice `new`".
//!
//! One algorithm, two callers — the builtin `file_edit` tool (workspace files)
//! and the document library's `doc_edit` tool/route (`.md` bodies behind the
//! version guard). They must behave identically: an LLM that learned the
//! matching rules from one tool would otherwise be surprised by the other, and
//! two copies of this logic drift apart the moment one gains a fix.
//!
//! ## Why a separate crate module
//!
//! Everything here is a pure function over `&str` — no I/O, no async, no
//! config. That is what makes the matching rules testable without a temp file
//! or a library store, and it is the only reason `file_edit`'s behaviour can be
//! pinned down while the tool around it keeps changing.
//!
//! ## Matching strategy (in order)
//!
//! 1. **Exact match** — fast path, preferred. Requires exactly one occurrence
//!    unless [`TextEdit::replace_all`] is set.
//! 2. **Whitespace-flexible line match** — normalizes whitespace (trailing
//!    spaces, indentation runs, tab/space mixing) to survive an LLM-authored
//!    `old_string` that differs only in spacing. Single-match only: a
//!    multi-site flex replace is ambiguous about which bytes to splice, so it
//!    is refused rather than guessed.
//!
//! Line endings: CRLF files stay CRLF. A LF-only `old`/`new` is upgraded to
//! CRLF when the target content is uniformly (or predominantly) CRLF, so a
//! caller never has to know. Genuinely mixed content is left alone — silent
//! conversion there would corrupt exactly the bytes the caller did not ask to
//! touch. The replacement range stays in raw byte coordinates.
//!
//! Fuzzy matching beyond whitespace is deliberately absent: a "close enough"
//! match that lands in the wrong place is a silent corruption, and the caller
//! can always re-read and retry.

/// One replacement request. Borrowed so the tools can pass their arguments
/// through without cloning a potentially large `new`.
#[derive(Debug, Clone, Copy)]
pub struct TextEdit<'a> {
    /// Text to find. Must be non-empty — use a different primitive to insert at
    /// an empty location (append, or a non-empty anchor).
    pub old: &'a str,
    /// Replacement text (may be empty, which deletes `old`).
    pub new: &'a str,
    /// Replace every exact occurrence instead of requiring a unique match.
    /// Whitespace-flexible matching is never applied in this mode.
    pub replace_all: bool,
}

/// Successful replacement: the new body plus what happened, for the caller's
/// user-facing message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditOutcome {
    /// The content after the splice.
    pub content: String,
    /// How many occurrences were replaced (`1` unless `replace_all`).
    pub replaced: usize,
    /// The match needed the whitespace-flexible fallback.
    pub whitespace_flex: bool,
}

/// Why a replacement did not happen. [`EditError::message`] renders the text a
/// tool returns to the caller — kept stable because those strings are what an
/// LLM/caller reads to decide its next move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    /// `old` was empty.
    EmptyOldString,
    /// Not found, under exact or whitespace-flexible matching.
    NotFound,
    /// Found more than once while a unique match was required.
    NotUnique { count: usize },
    /// `old`'s line endings contradict the target's, and neither side is mixed.
    LineEndingMismatch {
        /// Line-ending style of `old`.
        old: LineEnding,
        /// Line-ending style of the content.
        target: LineEnding,
    },
    /// The computed replacement range is not a valid slice of the content.
    InvalidRange,
}

impl EditError {
    /// Message for a tool result (and for the doc service's error body).
    pub fn message(&self) -> String {
        match self {
            EditError::EmptyOldString => {
                "old_string must not be empty; to add text at a position, anchor on the text \
                 around it, or append"
                    .to_string()
            }
            EditError::NotFound => "old_string not found".to_string(),
            EditError::NotUnique { count } => format!(
                "old_string matches {count} times; must match exactly once \
                 (or set replace_all=true)"
            ),
            EditError::LineEndingMismatch { old, target } => format!(
                "old_string line ending does not match the content's line ending \
                 (old={old:?}, content={target:?}); refusing to mix line endings"
            ),
            EditError::InvalidRange => "internal matching error: invalid replacement range".into(),
        }
    }
}

/// Replace `edit.old` with `edit.new` inside `content`.
pub fn apply(content: &str, edit: TextEdit<'_>) -> Result<EditOutcome, EditError> {
    if edit.old.is_empty() {
        return Err(EditError::EmptyOldString);
    }

    // Auto-upgrade `new` to the content's line ending so CRLF content stays
    // CRLF even when the caller passes LF-only input. `resolve_match` performs
    // the same upgrade on `old`.
    let ending = detect_line_ending(content);
    let new_string = upgrade_to_target_line_ending(edit.new, ending);
    let upgraded_old = upgrade_to_target_line_ending(edit.old, ending);

    if edit.replace_all {
        let count = content.matches(upgraded_old.as_str()).count();
        if count == 0 {
            return Err(EditError::NotFound);
        }
        return Ok(EditOutcome {
            content: content.replace(upgraded_old.as_str(), new_string.as_str()),
            replaced: count,
            whitespace_flex: false,
        });
    }

    let matched = resolve_match(content, edit.old, ending)?;
    if matched.end < matched.start || matched.end > content.len() {
        return Err(EditError::InvalidRange);
    }
    let mut rebuilt = String::with_capacity(
        content.len() - (matched.end - matched.start) + new_string.len(),
    );
    rebuilt.push_str(&content[..matched.start]);
    rebuilt.push_str(&new_string);
    rebuilt.push_str(&content[matched.end..]);

    Ok(EditOutcome {
        content: rebuilt,
        replaced: 1,
        whitespace_flex: matched.used_whitespace_flex,
    })
}

/// Byte range of the single match resolved for `old`.
#[derive(Debug, Clone, Copy)]
struct MatchOutcome {
    start: usize,
    end: usize,
    used_whitespace_flex: bool,
}

/// Exact match first, whitespace-flexible lines as the fallback.
fn resolve_match(
    content: &str,
    old: &str,
    ending: LineEnding,
) -> Result<MatchOutcome, EditError> {
    // Normalize `old` to the content's line ending so LF-only input matches
    // CRLF content. Mixed content falls through unchanged because the caller's
    // intent cannot be inferred.
    let normalized_old = upgrade_to_target_line_ending(old, ending);

    let mut exact = content.match_indices(&normalized_old);
    if let Some((start, _)) = exact.next() {
        if exact.next().is_some() {
            let count = 2 + exact.count();
            return Err(EditError::NotUnique { count });
        }
        return Ok(MatchOutcome {
            start,
            end: start + normalized_old.len(),
            used_whitespace_flex: false,
        });
    }

    try_flexible_line_match(content, &normalized_old)
}

/// Line-by-line match that tolerates whitespace differences.
fn try_flexible_line_match(content: &str, old: &str) -> Result<MatchOutcome, EditError> {
    let content_spans = compute_line_spans(content);
    let old_spans = compute_line_spans(old);

    if old_spans.is_empty() || content_spans.len() < old_spans.len() {
        return Err(EditError::NotFound);
    }

    // Refuse to match across mismatched line endings. `compute_line_spans`
    // strips `\r` from each line's content, so the flexible matcher would
    // otherwise match CRLF `old` against LF content and produce a mixed body.
    let content_ending = detect_line_ending(content);
    let old_ending = detect_line_ending(old);
    if content_ending != old_ending
        && content_ending != LineEnding::Mixed
        && old_ending != LineEnding::Mixed
    {
        return Err(EditError::LineEndingMismatch {
            old: old_ending,
            target: content_ending,
        });
    }

    let normalized_old: Vec<String> = old_spans
        .iter()
        .map(|span| normalize_line(&old[span.start..span.content_end]))
        .collect();
    let normalized_content: Vec<String> = content_spans
        .iter()
        .map(|span| normalize_line(&content[span.start..span.content_end]))
        .collect();

    let mut match_count = 0usize;
    let mut matched_start_line = 0usize;
    let window_size = old_spans.len();

    for start_line in 0..=(content_spans.len() - window_size) {
        let mut window_matches = true;
        for line_offset in 0..window_size {
            if normalized_content[start_line + line_offset] != normalized_old[line_offset] {
                window_matches = false;
                break;
            }
        }
        if window_matches {
            match_count += 1;
            if match_count == 1 {
                matched_start_line = start_line;
            }
        }
    }

    match match_count {
        0 => Err(EditError::NotFound),
        1 => {
            let first = content_spans[matched_start_line];
            let last = content_spans[matched_start_line + window_size - 1];
            let end = if old.ends_with('\n') {
                last.end
            } else {
                last.content_end
            };
            Ok(MatchOutcome {
                start: first.start,
                end,
                used_whitespace_flex: true,
            })
        }
        count => Err(EditError::NotUnique { count }),
    }
}

/// Trailing-space trim + space/tab run collapse, for flexible comparison.
fn normalize_line(line: &str) -> String {
    let trimmed = line.trim_end_matches([' ', '\t']);
    let mut normalized = String::with_capacity(trimmed.len());
    let mut in_whitespace_run = false;
    for ch in trimmed.chars() {
        if ch == ' ' || ch == '\t' {
            if !in_whitespace_run {
                normalized.push(' ');
                in_whitespace_run = true;
            }
        } else {
            normalized.push(ch);
            in_whitespace_run = false;
        }
    }
    normalized
}

/// Byte ranges of each line in `content`.
#[derive(Debug, Clone, Copy)]
struct LineSpan {
    /// Byte offset of the line's first character.
    start: usize,
    /// Byte offset just past the last non-terminator character.
    content_end: usize,
    /// Byte offset just past the terminator (equals `content_end` for the last
    /// line when it has none).
    end: usize,
}

fn compute_line_spans(content: &str) -> Vec<LineSpan> {
    let mut spans = Vec::new();
    let bytes = content.as_bytes();
    let mut line_start = 0usize;

    for (idx, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' {
            let mut content_end = idx;
            if content_end > line_start && bytes[content_end - 1] == b'\r' {
                content_end -= 1;
            }
            spans.push(LineSpan {
                start: line_start,
                content_end,
                end: idx + 1,
            });
            line_start = idx + 1;
        }
    }

    if line_start < content.len() {
        spans.push(LineSpan {
            start: line_start,
            content_end: content.len(),
            end: content.len(),
        });
    }

    spans
}

/// Dominant line-ending style of a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    /// No newlines at all, or every newline is bare `\n`.
    Lf,
    /// Every newline is `\r\n`, or CRLF vastly outnumbers bare LF.
    Crlf,
    /// Both kinds present in non-trivial amounts with no clear majority.
    Mixed,
}

/// Classify `content`'s line endings. Empty content resolves to
/// [`LineEnding::Lf`] — nothing to normalize, and every upgrader is a no-op.
pub fn detect_line_ending(content: &str) -> LineEnding {
    let bytes = content.as_bytes();
    let mut crlf = 0usize;
    let mut lf_only = 0usize;
    for i in 0..bytes.len() {
        if bytes[i] == b'\n' {
            if i > 0 && bytes[i - 1] == b'\r' {
                crlf += 1;
            } else {
                lf_only += 1;
            }
        }
    }
    match (crlf, lf_only) {
        (0, _) => LineEnding::Lf,
        (_, 0) => LineEnding::Crlf,
        (c, l) => {
            if c >= l.saturating_mul(2) {
                LineEnding::Crlf
            } else if l >= c.saturating_mul(2) {
                LineEnding::Lf
            } else {
                LineEnding::Mixed
            }
        }
    }
}

/// Insert a `\r` before every bare `\n` in `text` iff `target` is
/// [`LineEnding::Crlf`]. `Lf` and `Mixed` return `text` unchanged.
pub fn upgrade_to_target_line_ending(text: &str, target: LineEnding) -> String {
    if target != LineEnding::Crlf {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 16);
    let mut prev = '\0';
    for ch in text.chars() {
        if ch == '\n' && prev != '\r' {
            out.push('\r');
        }
        out.push(ch);
        prev = ch;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit<'a>(old: &'a str, new: &'a str) -> TextEdit<'a> {
        TextEdit {
            old,
            new,
            replace_all: false,
        }
    }

    fn applied(content: &str, old: &str, new: &str) -> String {
        apply(content, edit(old, new)).unwrap().content
    }

    #[test]
    fn replaces_a_unique_occurrence() {
        let out = apply("# 标题\n\n正文\n", edit("正文", "新正文")).unwrap();
        assert_eq!(out.content, "# 标题\n\n新正文\n");
        assert_eq!(out.replaced, 1);
        assert!(!out.whitespace_flex);
    }

    #[test]
    fn refuses_an_ambiguous_match() {
        let err = apply("a\nsame\nb\nsame\n", edit("same", "x")).unwrap_err();
        assert_eq!(err, EditError::NotUnique { count: 2 });
    }

    #[test]
    fn replace_all_splices_every_exact_site() {
        let out = apply(
            "x\nsame\nx\nsame\n",
            TextEdit {
                old: "same",
                new: "y",
                replace_all: true,
            },
        )
        .unwrap();
        assert_eq!(out.content, "x\ny\nx\ny\n");
        assert_eq!(out.replaced, 2);
    }

    #[test]
    fn missing_old_is_not_found() {
        assert_eq!(
            apply("abc", edit("zzz", "y")).unwrap_err(),
            EditError::NotFound
        );
    }

    #[test]
    fn empty_old_is_refused() {
        assert_eq!(
            apply("abc", edit("", "y")).unwrap_err(),
            EditError::EmptyOldString
        );
    }

    #[test]
    fn deletion_is_an_empty_replacement() {
        // Removing the blank line's two terminators joins the neighbours.
        assert_eq!(applied("a\n\nb", "\n\n", ""), "ab");
    }

    #[test]
    fn whitespace_differences_fall_back_and_are_reported() {
        // Tab-indented body, space-indented `old`: no exact match, so the
        // flexible line matcher decides — and reports it.
        let out = apply(
            "if x {\n\treturn 1;\n}\n",
            edit("    return 1;", "    return 2;"),
        )
        .unwrap();
        assert!(out.whitespace_flex, "indentation differs → flexible match");
        assert_eq!(out.content, "if x {\n    return 2;\n}\n");
    }

    #[test]
    fn flexible_match_refuses_multiple_windows() {
        let err = apply("a\n  b\na\n  b\n", edit("b", "c")).unwrap_err();
        // `b` appears exactly twice on its own line → ambiguous under flex.
        assert_eq!(err, EditError::NotUnique { count: 2 });
    }

    #[test]
    fn crlf_content_stays_crlf() {
        let content = "line1\r\nline2\r\nline3\r\n";
        let out = applied(content, "line2\n", "changed\n");
        assert_eq!(out, "line1\r\nchanged\r\nline3\r\n");
    }

    #[test]
    fn lf_content_is_not_upgraded() {
        assert_eq!(applied("a\nb\nc", "b", "B"), "a\nB\nc");
    }

    #[test]
    fn mixed_content_is_matched_verbatim() {
        let content = "a\r\nb\nc\r\n";
        // No upgrade on either side for mixed content: `b` must be exact.
        assert_eq!(applied(content, "b", "B"), "a\r\nB\nc\r\n");
    }

    #[test]
    fn line_ending_mismatch_under_flex_is_an_error() {
        // Flexible path rejects a CRLF `old` against LF content instead of
        // splicing a mixed body; here the exact match also cannot succeed
        // because the terminator differs.
        let err = apply("a\nb\nc\n", edit("a\n b\r\n", "x")).unwrap_err();
        assert!(matches!(
            err,
            EditError::LineEndingMismatch { .. } | EditError::NotFound
        ));
    }

    #[test]
    fn replacement_preserves_surrounding_bytes() {
        let content = "前言\n\n## 小节\n旧内容\n\n尾注\n";
        let out = applied(content, "旧内容", "新内容");
        assert_eq!(out, "前言\n\n## 小节\n新内容\n\n尾注\n");
    }

    #[test]
    fn detect_line_ending_classifies() {
        assert_eq!(detect_line_ending(""), LineEnding::Lf);
        assert_eq!(detect_line_ending("a\nb\n"), LineEnding::Lf);
        assert_eq!(detect_line_ending("a\r\nb\r\n"), LineEnding::Crlf);
        assert_eq!(detect_line_ending("a\r\nb\n"), LineEnding::Mixed);
    }

    #[test]
    fn upgrade_inserts_cr_only_for_unpaired_lf() {
        assert_eq!(
            upgrade_to_target_line_ending("AAA\nBBB\n", LineEnding::Crlf),
            "AAA\r\nBBB\r\n"
        );
        // Already-CRLF input passes through unchanged (no double `\r`).
        assert_eq!(
            upgrade_to_target_line_ending("AAA\r\nBBB\r\n", LineEnding::Crlf),
            "AAA\r\nBBB\r\n"
        );
        // Empty + non-newline content unchanged.
        assert_eq!(upgrade_to_target_line_ending("", LineEnding::Crlf), "");
        assert_eq!(
            upgrade_to_target_line_ending("no newlines", LineEnding::Crlf),
            "no newlines"
        );
        // Lf / Mixed targets pass through regardless of input bytes.
        assert_eq!(
            upgrade_to_target_line_ending("AAA\nBBB\n", LineEnding::Lf),
            "AAA\nBBB\n"
        );
        assert_eq!(
            upgrade_to_target_line_ending("AAA\nBBB\n", LineEnding::Mixed),
            "AAA\nBBB\n"
        );
        // Non-ASCII content preserved verbatim; UTF-8 sequences never split.
        assert_eq!(
            upgrade_to_target_line_ending("你好\n世界\n", LineEnding::Crlf),
            "你好\r\n世界\r\n"
        );
    }

    #[test]
    fn error_messages_are_stable() {
        assert_eq!(
            EditError::NotUnique { count: 3 }.message(),
            "old_string matches 3 times; must match exactly once (or set replace_all=true)"
        );
        assert_eq!(EditError::NotFound.message(), "old_string not found");
        assert!(EditError::EmptyOldString.message().contains("must not be empty"));
    }
}
