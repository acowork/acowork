//! Markdown-aware chunking for document embedding (ADR-081 P2).
//!
//! Structure first (ATX headings H1-H3, then blank-line paragraphs), then a
//! hard Unicode-char budget so chunks stay under typical local embed
//! `max_tokens` (~512). Hard splits prefer **sentence boundaries** — never
//! cut mid-sentence when a terminator is available.
//!
//! CJK text is ~1 token/char; 350 chars is a conservative ceiling for mixed
//! CN/EN bodies.

/// Soft target for one embeddable chunk. Named for the embedder budget, not
/// an arbitrary UI width — see module docs.
pub const MAX_CHUNK_CHARS: usize = 350;

/// Overlap kept between adjacent hard-split pieces (~one short sentence).
pub const CHUNK_OVERLAP_CHARS: usize = 80;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyChunk {
    pub text: String,
    /// 1-based line of the chunk start in the source markdown.
    pub line: usize,
}

/// Split markdown into embeddable chunks.
pub fn chunk_markdown(body: &str) -> Vec<BodyChunk> {
    if body.trim().is_empty() {
        return vec![];
    }
    let sections = split_sections(body);
    let mut out = Vec::new();
    for section in sections {
        if char_len(&section.text) <= MAX_CHUNK_CHARS {
            if !section.text.trim().is_empty() {
                out.push(section);
            }
            continue;
        }
        out.extend(split_oversized(section));
    }
    out
}

#[derive(Debug)]
struct Line<'a> {
    text: &'a str,
    /// 1-based.
    line: usize,
    kind: LineKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineKind {
    Heading,
    Fence,
    Blank,
    Text,
}

fn split_sections(body: &str) -> Vec<BodyChunk> {
    let lines = classify_lines(body);
    let mut sections: Vec<BodyChunk> = Vec::new();
    let mut buf = String::new();
    let mut start_line = 1usize;
    let mut in_fence = false;

    for (i, line) in lines.iter().enumerate() {
        if line.kind == LineKind::Fence {
            in_fence = !in_fence;
        }

        let is_section_break = !in_fence
            && !buf.is_empty()
            && (line.kind == LineKind::Heading
                || (line.kind == LineKind::Blank && looks_like_paragraph_break(&lines, i)));

        if !in_fence && line.kind == LineKind::Heading && !buf.is_empty() {
            push_buf(&mut sections, &mut buf, start_line);
            start_line = line.line;
        } else if is_section_break
            && line.kind == LineKind::Blank
            && char_len(&buf) >= MAX_CHUNK_CHARS / 3
        {
            push_buf(&mut sections, &mut buf, start_line);
            start_line = lines.get(i + 1).map(|n| n.line).unwrap_or(line.line);
            continue;
        }

        if buf.is_empty() {
            start_line = line.line;
        }
        buf.push_str(line.text);
        if !line.text.ends_with('\n') && i + 1 < lines.len() {
            buf.push('\n');
        }
    }
    push_buf(&mut sections, &mut buf, start_line);
    sections
}

fn looks_like_paragraph_break(lines: &[Line<'_>], blank_idx: usize) -> bool {
    let prev_text = (0..blank_idx)
        .rev()
        .find_map(|i| match lines[i].kind {
            LineKind::Blank => None,
            _ => Some(true),
        })
        .is_some();
    let next_text = lines
        .get(blank_idx + 1)
        .map(|n| n.kind != LineKind::Blank)
        .unwrap_or(false);
    prev_text && next_text
}

fn classify_lines(body: &str) -> Vec<Line<'_>> {
    let mut out = Vec::new();
    if body.is_empty() {
        return out;
    }
    for (line_no, raw) in (1usize..).zip(body.split_inclusive('\n')) {
        let trimmed = raw.trim_end_matches(['\n', '\r']);
        let kind = if trimmed.is_empty() {
            LineKind::Blank
        } else if is_fence(trimmed) {
            LineKind::Fence
        } else if is_atx_heading(trimmed) {
            LineKind::Heading
        } else {
            LineKind::Text
        };
        out.push(Line {
            text: raw,
            line: line_no,
            kind,
        });
    }
    out
}

fn is_fence(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("```") || t.starts_with("~~~")
}

fn is_atx_heading(line: &str) -> bool {
    let t = line.trim_start();
    let mut n = 0usize;
    for c in t.chars() {
        if c == '#' {
            n += 1;
            if n > 3 {
                return false;
            }
        } else {
            return (1..=3).contains(&n) && c == ' ';
        }
    }
    false
}

fn split_oversized(section: BodyChunk) -> Vec<BodyChunk> {
    let lines: Vec<&str> = section.text.split_inclusive('\n').collect();
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut start_line = section.line;
    let mut line_no = section.line;
    let mut in_fence = false;
    let mut fence_buf = String::new();
    let mut fence_start = section.line;

    for raw in lines {
        let trimmed = raw.trim_end_matches(['\n', '\r']);
        if is_fence(trimmed) {
            if !in_fence {
                if !buf.is_empty() {
                    flush_packed(&mut out, &mut buf, start_line);
                }
                in_fence = true;
                fence_buf.clear();
                fence_start = line_no;
                fence_buf.push_str(raw);
            } else {
                fence_buf.push_str(raw);
                in_fence = false;
                if char_len(&fence_buf) <= MAX_CHUNK_CHARS {
                    out.push(BodyChunk {
                        text: std::mem::take(&mut fence_buf),
                        line: fence_start,
                    });
                } else {
                    // Code fences have no "sentences"; pack by line only.
                    out.extend(pack_by_lines(&fence_buf, fence_start));
                    fence_buf.clear();
                }
            }
            line_no += 1;
            continue;
        }
        if in_fence {
            fence_buf.push_str(raw);
            line_no += 1;
            continue;
        }

        if buf.is_empty() {
            start_line = line_no;
        }
        buf.push_str(raw);
        // Flush early when buffer already over budget so we don't hold huge
        // prose before sentence packing runs.
        if char_len(&buf) > MAX_CHUNK_CHARS * 2 {
            flush_packed(&mut out, &mut buf, start_line);
            start_line = line_no + 1;
        }
        line_no += 1;
    }
    if in_fence && !fence_buf.is_empty() {
        out.extend(pack_by_lines(&fence_buf, fence_start));
    }
    flush_packed(&mut out, &mut buf, start_line);
    out
}

fn flush_packed(out: &mut Vec<BodyChunk>, buf: &mut String, start_line: usize) {
    if buf.trim().is_empty() {
        buf.clear();
        return;
    }
    if char_len(buf) <= MAX_CHUNK_CHARS {
        out.push(BodyChunk {
            text: std::mem::take(buf),
            line: start_line,
        });
        return;
    }
    out.extend(pack_by_sentences(buf, start_line));
    buf.clear();
}

fn push_buf(out: &mut Vec<BodyChunk>, buf: &mut String, start_line: usize) {
    if buf.trim().is_empty() {
        buf.clear();
        return;
    }
    out.push(BodyChunk {
        text: std::mem::take(buf),
        line: start_line,
    });
}

/// Primary hard-limit packer: greedy fit of whole sentences under
/// [`MAX_CHUNK_CHARS`]. A single sentence that still exceeds the budget is
/// split on clause punctuation (，、；,;), never mid-grapheme.
fn pack_by_sentences(text: &str, start_line: usize) -> Vec<BodyChunk> {
    let sentences = split_sentences(text);
    if sentences.is_empty() {
        return vec![];
    }
    let mut out = Vec::new();
    let mut buf = String::new();
    // Line numbers inside a packed section are approximate: we keep the
    // section start for the first piece and bump when we emit a break that
    // followed a newline in the source.
    let mut chunk_line = start_line;
    let mut next_line = start_line;

    for sent in sentences {
        let sent_lines = sent.chars().filter(|c| *c == '\n').count();
        if char_len(&sent) > MAX_CHUNK_CHARS {
            if !buf.is_empty() {
                out.push(BodyChunk {
                    text: take_with_overlap(&mut buf),
                    line: chunk_line,
                });
                chunk_line = next_line;
            }
            for piece in split_long_sentence(&sent) {
                out.push(BodyChunk {
                    text: piece,
                    line: chunk_line,
                });
            }
            next_line += sent_lines;
            chunk_line = next_line;
            continue;
        }
        if !buf.is_empty() && char_len(&buf) + char_len(&sent) > MAX_CHUNK_CHARS {
            out.push(BodyChunk {
                text: take_with_overlap(&mut buf),
                line: chunk_line,
            });
            chunk_line = next_line;
        }
        if buf.is_empty() {
            chunk_line = next_line;
        }
        buf.push_str(&sent);
        next_line += sent_lines;
    }
    if !buf.trim().is_empty() {
        out.push(BodyChunk {
            text: buf,
            line: chunk_line,
        });
    }
    out
}

/// Split on sentence terminators, keeping the terminator with the sentence.
/// Supports CN `。！？；` and EN `.!?` (EN period only when followed by
/// whitespace / end — avoids `3.14` / `e.g.` false splits as best-effort).
fn split_sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut i = 0usize;
    while i < n {
        let c = chars[i];
        buf.push(c);
        let is_cjk_term = matches!(c, '。' | '！' | '？' | '；');
        let is_en_term = matches!(c, '!' | '?');
        let is_en_period = c == '.'
            && (i + 1 >= n || chars[i + 1].is_whitespace() || chars[i + 1] == '\n');
        if is_cjk_term || is_en_term || is_en_period {
            // Swallow trailing quotes/brackets that belong to the sentence.
            while i + 1 < n && is_closer(chars[i + 1]) {
                i += 1;
                buf.push(chars[i]);
            }
            out.push(std::mem::take(&mut buf));
        }
        i += 1;
    }
    if !buf.is_empty() {
        out.push(buf);
    }
    out
}

fn is_closer(c: char) -> bool {
    matches!(c, '"' | '\'' | '”' | '’' | '」' | '』' | ')' | '）' | ']' | '】')
}

/// Secondary split for one overlong sentence: clause punctuation, then
/// whitespace; absolute last resort is a char-budget cut on a char boundary
/// (still never mid-UTF-8).
fn split_long_sentence(sent: &str) -> Vec<String> {
    let clauses = split_clauses(sent);
    let mut out = Vec::new();
    let mut buf = String::new();
    for clause in clauses {
        if char_len(&clause) > MAX_CHUNK_CHARS {
            if !buf.is_empty() {
                out.push(std::mem::take(&mut buf));
            }
            out.extend(split_on_whitespace_or_chars(&clause));
            continue;
        }
        if !buf.is_empty() && char_len(&buf) + char_len(&clause) > MAX_CHUNK_CHARS {
            out.push(std::mem::take(&mut buf));
        }
        buf.push_str(&clause);
    }
    if !buf.is_empty() {
        out.push(buf);
    }
    out
}

fn split_clauses(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = String::new();
    for c in text.chars() {
        buf.push(c);
        if matches!(c, '，' | '、' | '；' | ',' | ';') {
            out.push(std::mem::take(&mut buf));
        }
    }
    if !buf.is_empty() {
        out.push(buf);
    }
    if out.is_empty() {
        out.push(text.to_string());
    }
    out
}

fn split_on_whitespace_or_chars(text: &str) -> Vec<String> {
    // Prefer whitespace runs so we don't bisect English words when possible.
    if text.split_whitespace().nth(1).is_some() {
        let mut acc = Vec::new();
        let mut buf = String::new();
        for c in text.chars() {
            buf.push(c);
            if char_len(&buf) >= MAX_CHUNK_CHARS {
                if let Some(cut) = last_whitespace_cut(&buf) {
                    let rest = buf[cut..].to_string();
                    buf.truncate(cut);
                    if !buf.is_empty() {
                        acc.push(std::mem::take(&mut buf));
                    }
                    buf = rest;
                } else {
                    acc.push(std::mem::take(&mut buf));
                }
            }
        }
        if !buf.is_empty() {
            acc.push(buf);
        }
        return acc;
    }
    // No whitespace (typical CJK without commas): hard char budget only.
    let mut acc = Vec::new();
    let mut buf = String::new();
    for c in text.chars() {
        buf.push(c);
        if char_len(&buf) >= MAX_CHUNK_CHARS {
            acc.push(std::mem::take(&mut buf));
        }
    }
    if !buf.is_empty() {
        acc.push(buf);
    }
    acc
}

fn last_whitespace_cut(s: &str) -> Option<usize> {
    // Byte index after the last whitespace char in the first MAX_CHUNK_CHARS
    // window — never past the budget.
    let mut last = None;
    let mut n = 0usize;
    for (i, c) in s.char_indices() {
        n += 1;
        if c.is_whitespace() {
            last = Some(i + c.len_utf8());
        }
        if n >= MAX_CHUNK_CHARS {
            break;
        }
    }
    last.filter(|&cut| cut > 0 && cut < s.len())
}

/// Code / fence packing: line-oriented (no sentence grammar inside fences).
fn pack_by_lines(text: &str, start_line: usize) -> Vec<BodyChunk> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut line_start = start_line;
    for (line_no, raw) in (start_line..).zip(text.split_inclusive('\n')) {
        if buf.is_empty() {
            line_start = line_no;
        }
        if char_len(&buf) + char_len(raw) > MAX_CHUNK_CHARS && !buf.is_empty() {
            out.push(BodyChunk {
                text: std::mem::take(&mut buf),
                line: line_start,
            });
            line_start = line_no;
        }
        buf.push_str(raw);
    }
    if !buf.trim().is_empty() {
        out.push(BodyChunk {
            text: buf,
            line: line_start,
        });
    }
    out
}

fn take_with_overlap(buf: &mut String) -> String {
    let full = std::mem::take(buf);
    // Prefer overlapping a trailing sentence when short enough.
    let overlap = sentence_tail_overlap(&full, CHUNK_OVERLAP_CHARS);
    *buf = overlap;
    full
}

fn sentence_tail_overlap(s: &str, budget: usize) -> String {
    if char_len(s) <= budget {
        return s.to_string();
    }
    // Take the last sentence if it fits the overlap budget; else last N chars
    // starting at a char boundary (overlap is prefix of the next chunk only).
    let sentences = split_sentences(s);
    if let Some(last) = sentences.last()
        && char_len(last) <= budget
        && char_len(last) > 0
    {
        return last.clone();
    }
    tail_chars(s, budget)
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

fn tail_chars(s: &str, n: usize) -> String {
    let total = char_len(s);
    if total <= n {
        return s.to_string();
    }
    s.chars().skip(total - n).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_on_headings() {
        let body = "# A\n\npara a\n\n## B\n\npara b\n";
        let chunks = chunk_markdown(body);
        assert!(chunks.len() >= 2, "{chunks:?}");
        assert!(chunks[0].text.contains("# A"));
        assert_eq!(chunks[0].line, 1);
        assert!(chunks.iter().any(|c| c.text.contains("## B")));
    }

    #[test]
    fn hard_limit_breaks_on_sentence_not_mid_sentence() {
        // Many short CN sentences that together exceed the budget.
        let sentence = "这是一句完整的中文测试句子。";
        let body = sentence.repeat(40);
        assert!(char_len(&body) > MAX_CHUNK_CHARS);
        let chunks = chunk_markdown(&body);
        assert!(chunks.len() >= 2, "{chunks:?}");
        for c in &chunks {
            let t = c.text.trim();
            // Every emitted piece (except possibly a tiny leftover) should end
            // on a sentence terminator when the source is all terminated.
            if char_len(t) > 5 {
                assert!(
                    t.ends_with('。') || t.ends_with('！') || t.ends_with('？'),
                    "mid-sentence cut: {t:?}"
                );
            }
            assert!(
                char_len(&c.text) <= MAX_CHUNK_CHARS + 5,
                "over budget: {}",
                char_len(&c.text)
            );
        }
    }

    #[test]
    fn english_period_does_not_split_decimals() {
        let s = split_sentences("Use 3.14 as pi. Next sentence!");
        assert_eq!(s.len(), 2, "{s:?}");
        assert!(s[0].contains("3.14"));
        assert!(s[1].contains("Next"));
    }

    #[test]
    fn oversized_paragraph_is_split_under_budget() {
        let para = "字。".repeat(MAX_CHUNK_CHARS);
        let body = format!("# T\n\n{para}\n");
        let chunks = chunk_markdown(&body);
        assert!(chunks.len() >= 2);
        for c in &chunks {
            assert!(
                char_len(&c.text) <= MAX_CHUNK_CHARS + CHUNK_OVERLAP_CHARS,
                "chunk too large: {}",
                char_len(&c.text)
            );
        }
    }

    #[test]
    fn keeps_char_boundaries_for_cjk() {
        let body = "中文内容。".repeat(100);
        let chunks = chunk_markdown(&body);
        for c in chunks {
            assert!(c.text.is_char_boundary(0));
            assert!(c.text.is_char_boundary(c.text.len()));
        }
    }

    #[test]
    fn fence_stays_together_when_small() {
        let body = "intro\n\n```rust\nfn main() {}\n```\n\noutro\n";
        let chunks = chunk_markdown(body);
        assert!(chunks
            .iter()
            .any(|c| c.text.contains("```rust") && c.text.contains("fn main")));
    }

    #[test]
    fn empty_body_yields_nothing() {
        assert!(chunk_markdown("").is_empty());
        assert!(chunk_markdown("   \n\n").is_empty());
    }
}
