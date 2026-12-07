//! The archive transaction — one model call, one frozen branch (ADR-129 §3).
//!
//! This is the **business** layer: it decides the cut (via
//! [`crate::branch::boundary`]), asks the model for the detail + brief +
//! intents, validates the answer, and commits the branch files. It does not
//! touch the live writer, the in-memory history or the tool surface — the agent
//! loop does the first two, the tool does the third.
//!
//! ## Why the cut is not the model's decision
//!
//! A model that both chooses what to forget and writes what to remember will
//! eventually choose wrong in a way nothing can check. Here the model's only
//! job is prose: one call, one branch, frozen afterwards (design §6 invariant
//! 1). Everything mechanical — where the cut lands, whether the intents cover
//! every user message, whether the brief is a conclusion or a diary entry — is
//! checked by code.
//!
//! ## Commit order (crash safety, design §2.3)
//!
//! ```text
//! ① read the log → boundary → side call → validate   (no side effects)
//! ② write branches/B-*.jsonl (the span, verbatim)     fsync
//! ③ write branches/B-*.detail.md                      fsync
//! ④ append index.jsonl                                fsync   ← catalog commit
//! ⑤ caller appends the projection anchor row and reloads the trunk
//! ```
//!
//! A crash before ④ leaves an orphan branch file, which
//! [`crate::branch::layout::recover_orphans`] indexes from the detail's first
//! line — content is never deleted to make a transaction look clean.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use acowork_core::providers::traits::{ChatMessage, ChatRequest, MessageRole, Provider};

use crate::branch::boundary::{archive_boundary, is_projection};
use crate::branch::layout::{
    self, BranchIndexEntry, BranchKind, BRANCHES_DIR,
};
use crate::branch::recall::{brief_from_text, split_detail, validate_brief};
use crate::branch::projection::{one_line_brief, render, MAX_BRIEF_CHARS};
use crate::conversation::ConversationEntry;

/// Hard ceiling on the side call. The tool path blocks a turn on this, so a
/// hanging provider must fail the archive, not the session (design §11 risk 14).
pub const ARCHIVE_TIMEOUT: Duration = Duration::from_secs(30);

/// Character cap per archived message when building the side-call transcript.
/// A single 30 KB tool result must not crowd out the twenty rounds around it:
/// the detail is a summary, and a summary needs the shape of the work, not
/// every byte of one output.
const TRANSCRIPT_MESSAGE_CHARS: usize = 1_500;

/// What an archive needs from the session it runs in.
pub struct ArchiveRequest<'a> {
    /// `{work_dir}/conversations`.
    pub conversations_dir: &'a Path,
    pub session_id: &'a str,
    /// The model that writes the detail (the session's distill target).
    pub provider: Arc<dyn Provider>,
    pub model: String,
    /// Session language directive (`identity_context`), so the summary lands in
    /// the user's language instead of the prompt's.
    pub identity: Option<String>,
    /// How many index rows the projection shows.
    pub window: usize,
    /// Model's optional hint about what mattered in this stretch. Advisory only:
    /// it steers the prose, never the boundary.
    pub hint: Option<String>,
}

/// A committed branch plus what the caller needs to finish the job.
#[derive(Debug, Clone)]
pub struct ArchiveOutcome {
    pub entry: BranchIndexEntry,
    /// Byte offset in the live log of the **first row that stayed**. This is
    /// what the restore anchor records, so the next load replays the trunk
    /// instead of the whole history.
    pub keep_from_offset: u64,
    /// The freshly rendered projection (index window + tail note).
    pub projection: String,
    /// Index size after the commit, for the tool's return line.
    pub index_len: usize,
}

/// Why an archive did not happen.
#[derive(Debug, Clone)]
pub enum ArchiveError {
    /// Nothing older than the protected tail: nothing to archive.
    NothingToArchive,
    /// The side call failed / timed out / returned unusable text.
    SideCall(String),
    /// The model's answer broke the brief or intents contract.
    Contract(String),
    /// Disk.
    Io(String),
}

impl std::fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ArchiveError::NothingToArchive => write!(
                f,
                "没有可归档的内容：至少要保留最近两个完整往返（当前上下文就是全部历史）"
            ),
            ArchiveError::SideCall(e) => write!(f, "归档摘要生成失败：{e}"),
            ArchiveError::Contract(e) => write!(f, "归档被拒绝（内容契约）：{e}"),
            ArchiveError::Io(e) => write!(f, "归档写入失败：{e}"),
        }
    }
}

impl std::error::Error for ArchiveError {}

/// One log row with its byte offset, so the caller can anchor the trunk.
struct Row {
    offset: u64,
    entry: ConversationEntry,
    raw: String,
}

/// Run one archive transaction. Read-only until the validation passes.
pub async fn perform(req: &ArchiveRequest<'_>) -> Result<ArchiveOutcome, ArchiveError> {
    let path = layout::live_messages_path(req.conversations_dir, req.session_id);
    let all_rows = read_rows(&path).map_err(|e| ArchiveError::Io(e.to_string()))?;
    let session_dir = layout::session_dir(req.conversations_dir, req.session_id);

    // Only the live trunk is archivable. The log is append-only, so the rows an
    // earlier archive already moved into a branch are still *in the file* —
    // archives are separated by rows, not by a rewrite. The last anchor's
    // `keep_from_offset` is the trunk start, and re-archiving from the top would
    // both duplicate the catalog and archive what the previous cut protected
    // (design §3 step ①: `last_archive_point` → newest round boundary).
    let trunk_start = layout::last_branch_anchor_offset(&path).unwrap_or(0);
    let first_live = all_rows
        .iter()
        .position(|r| r.offset >= trunk_start)
        .unwrap_or(all_rows.len());
    let rows = &all_rows[first_live..];

    let entries: Vec<ConversationEntry> = rows.iter().map(|r| r.entry.clone()).collect();
    let boundary = archive_boundary(&entries).ok_or(ArchiveError::NothingToArchive)?;

    // The trunk starts at the first row that stays. Leading system rows sit
    // before it and are re-collected by the restorer, so the anchor only has to
    // name the tail.
    let keep_from_offset = rows[boundary.span_end].offset;

    let span: Vec<&Row> = rows[boundary.span_start..boundary.span_end]
        .iter()
        .filter(|r| !is_projection(&r.entry))
        .collect();
    let intents: Vec<String> = span
        .iter()
        .filter(|r| is_human_user(&r.entry))
        .map(|r| r.entry.content.trim().to_string())
        .collect();
    if span.is_empty() {
        return Err(ArchiveError::NothingToArchive);
    }

    // ── ① the one model call ───────────────────────────────────────────
    let transcript = render_transcript(&span);
    let raw_answer = side_call(req, &transcript).await?;
    let parsed = ArchiveAnswer::parse(&raw_answer)?;

    validate_brief(&parsed.brief).map_err(ArchiveError::Contract)?;
    if parsed.conclusion.trim().is_empty() {
        return Err(ArchiveError::Contract("结论段为空".to_string()));
    }
    if parsed.intents.len() != intents.len() {
        return Err(ArchiveError::Contract(format!(
            "intents 有 {} 条，但这一段里有 {} 条用户消息（必须逐条覆盖）",
            parsed.intents.len(),
            intents.len()
        )));
    }

    // ── ② branch files ─────────────────────────────────────────────────
    std::fs::create_dir_all(session_dir.join(BRANCHES_DIR))
        .map_err(|e| ArchiveError::Io(e.to_string()))?;
    let raw_id = layout::next_id(&session_dir, BranchKind::Archive);
    let raw_rel = format!("{BRANCHES_DIR}/{raw_id}.jsonl");
    let detail_rel = format!("{BRANCHES_DIR}/{raw_id}.detail.md");

    let raw_bytes = span
        .iter()
        .map(|r| r.raw.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    layout::write_atomic(&session_dir.join(&raw_rel), format!("{raw_bytes}\n").as_bytes())
        .map_err(|e| ArchiveError::Io(e.to_string()))?;

    let detail = format!(
        "## 结论\n{}\n\n## 细节\n{}\n",
        parsed.conclusion.trim(),
        parsed.details.trim()
    );
    layout::write_atomic(&session_dir.join(&detail_rel), detail.as_bytes())
        .map_err(|e| ArchiveError::Io(e.to_string()))?;

    // ③ verify what actually landed before telling the catalog it exists.
    let written = layout::count_lines(&session_dir.join(&raw_rel));
    if written != span.len() {
        return Err(ArchiveError::Io(format!(
            "分支文件写入 {} 行，期望 {} 行 —— 索引未追加",
            written,
            span.len()
        )));
    }

    // ── ④ catalog commit ───────────────────────────────────────────────
    let entry = BranchIndexEntry {
        id: raw_id,
        kind: BranchKind::Archive,
        // The stored brief is the model's own first sentence, rule-trimmed: the
        // projection must be byte-identical to what the frontend card shows.
        brief: one_line_brief(&parsed.brief),
        intents,
        messages: span.len(),
        tokens: crate::token::count_text(&transcript) as u64,
        detail: detail_rel,
        raw: raw_rel,
        at: layout::iso_now(),
    };
    layout::append_index(&session_dir, &entry).map_err(|e| ArchiveError::Io(e.to_string()))?;

    let index = layout::read_index(&session_dir);
    Ok(ArchiveOutcome {
        projection: render(&index, req.window),
        entry,
        keep_from_offset,
        index_len: index.len(),
    })
}

/// A `user` row a human wrote (not a runtime notice, not a marker).
fn is_human_user(entry: &ConversationEntry) -> bool {
    entry.role == "user"
        && entry.kind.is_none()
        && acowork_core::message_origin::persisted_user_row_name(
            &entry.role,
            entry.metadata.as_ref(),
        )
        .is_none()
}

/// Read the log into offset-stamped rows.
///
/// A torn last line (process killed mid-write) is dropped, exactly as the
/// session-open calibration does; archiving must never act on half a row.
fn read_rows(path: &Path) -> std::io::Result<Vec<Row>> {
    let text = std::fs::read_to_string(path)?;
    let mut rows = Vec::new();
    let mut offset = 0u64;
    for line in text.split_inclusive('\n') {
        let len = line.len() as u64;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            offset += len;
            continue;
        }
        match serde_json::from_str::<ConversationEntry>(trimmed) {
            Ok(entry) => rows.push(Row {
                offset,
                entry,
                raw: trimmed.to_string(),
            }),
            Err(e) => tracing::warn!(
                path = %path.display(),
                offset,
                error = %e,
                "archive: skipping unparseable log line"
            ),
        }
        offset += len;
    }
    Ok(rows)
}

/// Turn the archived span into the side-call transcript.
///
/// Labels mirror the compaction transcript (`[User]` / `[Assistant]` /
/// `[Tool:name]`) so the model recognizes the shape, and runtime notices are
/// labelled as machinery — otherwise they come back quoted as user intents.
fn render_transcript(span: &[&Row]) -> String {
    let mut out = String::new();
    for row in span {
        let entry = &row.entry;
        let content = truncate_chars(entry.content.trim(), TRANSCRIPT_MESSAGE_CHARS);
        if entry.role == "tool_call" {
            continue; // arguments are repeated in the tool result line below it
        }
        let label = match entry.role.as_str() {
            "user" if is_human_user(entry) => "User",
            "user" => "Notice",
            "assistant" => "Assistant",
            "tool_result" => "Tool",
            "system" => "System",
            _ => continue,
        };
        let name = if label == "Tool" {
            entry
                .metadata
                .as_ref()
                .and_then(|m| m.get("tool_name"))
                .and_then(|v| v.as_str())
                .map(|n| format!(":{n}"))
                .unwrap_or_default()
        } else {
            String::new()
        };
        out.push_str(&format!("[{label}{name}]: {content}\n"));
    }
    out
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max).collect();
    format!("{head}…")
}

/// The model's JSON answer.
struct ArchiveAnswer {
    conclusion: String,
    details: String,
    brief: String,
    intents: Vec<String>,
}

impl ArchiveAnswer {
    fn parse(raw: &str) -> Result<Self, ArchiveError> {
        let text = strip_code_fence(raw);
        let start = text.find('{').ok_or_else(|| {
            ArchiveError::SideCall("返回内容里没有 JSON 对象".to_string())
        })?;
        let end = text.rfind('}').ok_or_else(|| {
            ArchiveError::SideCall("返回的 JSON 没有闭合".to_string())
        })?;
        let slice = &text[start..=end];
        let value: serde_json::Value = serde_json::from_str(slice)
            .map_err(|e| ArchiveError::SideCall(format!("JSON 解析失败：{e}")))?;
        let field = |k: &str| -> String {
            value
                .get(k)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .trim()
                .to_string()
        };
        let intents = value
            .get("intents")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .collect()
            })
            .unwrap_or_default();
        let mut answer = Self {
            conclusion: field("conclusion"),
            details: field("details"),
            brief: field("brief"),
            intents,
        };
        // A model that omits `brief` but writes a conclusion is one rule-step
        // away from usable — take the conclusion's first sentence rather than
        // failing the archive on a formatting slip.
        if answer.brief.is_empty() {
            answer.brief = brief_from_text(&answer.conclusion);
        }
        Ok(answer)
    }
}

fn strip_code_fence(raw: &str) -> String {
    let mut text = raw.trim().to_string();
    if text.starts_with("```") {
        // Drop the opening fence (with its optional language tag) and the
        // closing one.
        if let Some(pos) = text.find('\n') {
            text = text[pos + 1..].to_string();
        }
        if let Some(pos) = text.rfind("```") {
            text.truncate(pos);
        }
    }
    text
}

/// One non-streaming call, thinking disabled, bounded by [`ARCHIVE_TIMEOUT`].
async fn side_call(req: &ArchiveRequest<'_>, transcript: &str) -> Result<String, ArchiveError> {
    let system = crate::prompt::archive_system_prompt(req.identity.as_deref());
    let mut user = format!("<conversation>\n{transcript}\n</conversation>");
    if let Some(hint) = req.hint.as_deref().map(str::trim).filter(|h| !h.is_empty()) {
        user.push_str(&format!("\n\n<focus>\n{hint}\n</focus>"));
    }

    let request = ChatRequest {
        model: req.model.clone(),
        messages: vec![
            ChatMessage {
                role: MessageRole::System,
                content: system,
                ..Default::default()
            },
            ChatMessage::user(user),
        ],
        temperature: None,
        max_tokens: Some(2_000),
        tools: None,
        reasoning_effort: None,
        thinking_mode: Some("disabled".to_string()),
    };

    let call = req.provider.chat(request);
    match tokio::time::timeout(ARCHIVE_TIMEOUT, call).await {
        Ok(Ok(response)) => Ok(response.content),
        Ok(Err(e)) => Err(ArchiveError::SideCall(e.to_string())),
        Err(_) => Err(ArchiveError::SideCall(format!(
            "超时（{}s）",
            ARCHIVE_TIMEOUT.as_secs()
        ))),
    }
}

/// Split a job result into `(brief, detail)` — rule-based, no model call
/// (design §8.2: the subagent's own first line is the brief; if it did not
/// follow the format, cut the first paragraph instead of paying a second LLM
/// round for a worse sentence).
pub fn job_brief_and_detail(result: &str) -> (String, String) {
    let first = result
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let brief = one_line_brief(first);
    let brief = if brief.is_empty() {
        one_line_brief(&truncate_chars(result.trim(), MAX_BRIEF_CHARS))
    } else {
        brief
    };
    (brief, result.to_string())
}

/// Write one `kind=Job` branch: raw job context, result-as-detail, index row.
///
/// Returns the committed entry so the host can inject the one-line pointer.
pub fn commit_job_branch(
    conversations_dir: &Path,
    session_id: &str,
    result: &str,
    transcript: &[String],
    spent_tokens: u64,
) -> std::io::Result<BranchIndexEntry> {
    let session_dir = layout::session_dir(conversations_dir, session_id);
    std::fs::create_dir_all(session_dir.join(layout::JOBS_DIR))?;
    let id = layout::next_id(&session_dir, BranchKind::Job);
    let raw_rel = format!("{}/{id}.jsonl", layout::JOBS_DIR);
    let detail_rel = format!("{}/{id}.result.md", layout::JOBS_DIR);

    layout::write_atomic(
        &session_dir.join(&raw_rel),
        format!("{}\n", transcript.join("\n")).as_bytes(),
    )?;
    layout::write_atomic(&session_dir.join(&detail_rel), result.as_bytes())?;

    let (brief, _) = job_brief_and_detail(result);
    let entry = BranchIndexEntry {
        id,
        kind: BranchKind::Job,
        brief,
        intents: Vec::new(),
        messages: transcript.len(),
        tokens: spent_tokens,
        detail: detail_rel,
        raw: raw_rel,
        at: layout::iso_now(),
    };
    layout::append_index(&session_dir, &entry)?;
    Ok(entry)
}

/// Read a branch detail (archive summary or job result) by id.
pub fn read_detail(conversations_dir: &Path, session_id: &str, id: &str) -> Option<(BranchIndexEntry, String)> {
    let session_dir = layout::session_dir(conversations_dir, session_id);
    let entry = layout::read_index(&session_dir)
        .into_iter()
        .find(|e| e.id == id)?;
    let text = std::fs::read_to_string(entry.detail_path(&session_dir)).ok()?;
    Some((entry, text))
}

/// Detail halves for a recall: `(served_text, is_full)`.
pub fn detail_view(detail: &str, full: bool) -> (String, bool) {
    use crate::branch::recall::{truncate_to_tokens, CONCLUSION_TOKENS, FULL_TOKENS};
    let (conclusion, _) = split_detail(detail);
    if !full {
        return (truncate_to_tokens(&conclusion, CONCLUSION_TOKENS), false);
    }
    (truncate_to_tokens(detail, FULL_TOKENS), true)
}

/// The conversation directory a session's files live in.
pub fn conversations_dir_of(work_dir: &Path) -> PathBuf {
    work_dir.join("conversations")
}