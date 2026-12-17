//! In-memory JSONL log index: line spans, record map, turn map.
//!
//! Design iron rule: no request / tool-read path may load or count every line
//! of a session log. Line counts, pagination windows, and incremental tails
//! are served from this index. A full byte scan happens at most once per
//! session per process (first-touch reconciliation via [`calibrate_open`]).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use super::entry::{hidden_flag, transcript_row, TranscriptRow};

/// Classification of one physical JSONL line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LogLineKind {
    /// A conversation entry (possibly corrupt JSON — it still counts as a
    /// line, matching the pre-index pagination `total` semantics).
    Data,
    /// Whitespace-only line — skipped by pagination.
    Blank,
    /// Legacy v1 metadata header on line 0 — skipped by pagination.
    Header,
}

/// Byte extent of one physical line in the log.
#[derive(Debug, Clone, Copy)]
pub(super) struct LogSpan {
    /// Absolute byte offset of the line's first byte.
    pub(super) offset: u64,
    /// Byte length including the trailing newline.
    pub(super) len: u64,
    /// Whether the line ended with a newline on disk.
    pub(super) terminated: bool,
    pub(super) kind: LogLineKind,
    /// Position among the `Data` lines (pagination / ADR-050 coordinates).
    pub(super) data_index: Option<u64>,
}

/// Incremental index over one JSONL log file.
#[derive(Debug, Default)]
pub(super) struct LogIndex {
    /// Physical lines in file order. `read_messages_since*` numbering matches
    /// `BufRead::lines().enumerate()` exactly — blanks and a final
    /// unterminated line are counted, nothing else.
    pub(super) spans: Vec<LogSpan>,
    /// Number of `Data` lines: the pagination `total`.
    pub(super) total_data: u64,
    /// `record_continues[i]` — does the data row at coordinate `i` continue the
    /// record next to it instead of starting one ([`continues_record`]: an
    /// explore-run member or an invisible row)? Built and reconciled alongside
    /// `spans`, so a page boundary can be moved onto a RECORD boundary without
    /// touching the file: the record stream is a property of the log, not of the
    /// window a caller happened to ask for. One bool per row, appended
    /// incrementally like `spans`.
    pub(super) record_continues: Vec<bool>,
    /// `turn_starts[i]` — does the data row at coordinate `i` OPEN a turn (a
    /// human `user` row)? One bool per row, appended in the same breath as
    /// `record_continues`, so the turn stream is a property of the log and not
    /// of whatever window a caller asked for. This is what lets
    /// `GET /sessions/{sid}/turns` answer "how many turns are there" and "which
    /// coordinates is turn N" without re-reading the file per request.
    pub(super) turn_starts: Vec<bool>,
    /// Byte length of the file at the last scan; equal to the file size when
    /// the index is up to date.
    pub(super) end: u64,
}

/// Process-wide registry of per-log-path indexes.
static LOG_INDEXES: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<LogIndex>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Get (or register) the shared index for `path`.
pub(super) fn log_index_for(path: &Path) -> Arc<Mutex<LogIndex>> {
    let mut map = LOG_INDEXES.lock().unwrap();
    map.entry(path.to_path_buf())
        .or_insert_with(|| Arc::new(Mutex::new(LogIndex::default())))
        .clone()
}

/// Drop any scanned state for `path` (fresh / truncated file).
pub(super) fn reset_log_index(path: &Path) {
    let index = log_index_for(path);
    if let Ok(mut idx) = index.lock() {
        *idx = LogIndex::default();
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len()
        && haystack.windows(needle.len()).any(|w| w == needle)
}

fn is_blank_bytes(body: &[u8]) -> bool {
    body.iter().all(u8::is_ascii_whitespace)
}

/// The marker pair legacy readers used to recognise the v1 metadata header
/// line. Only checked against line 0 (a mid-file data line whose *content*
/// happens to mention both markers must not vanish from pagination).
///
/// A genuine data line always serializes a `ConversationEntry`, which carries
/// both `role` and `content`; the v1 metadata header carries neither. Requiring
/// their absence keeps a first message whose body happens to embed the two
/// marker tokens from being misread as a header — and, in
/// `strip_legacy_header_line`, from being physically deleted.
pub(super) fn looks_like_meta_header(body: &[u8]) -> bool {
    contains_bytes(body, b"\"version\"")
        && contains_bytes(body, b"\"session_id\"")
        && !contains_bytes(body, b"\"role\"")
        && !contains_bytes(body, b"\"content\"")
}

/// Bring `idx` up to date with the bytes currently on disk.
///
/// Cost is O(bytes appended since the last scan): only the new tail is read
/// and no JSON parsing happens beyond line classification. A truncated or
/// rotated file resets the index and forces one full re-scan. A previously
/// unterminated tail is re-scanned because the writer may have completed it.
pub(super) fn reconcile_log(path: &Path, idx: &mut LogIndex) -> std::io::Result<()> {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            *idx = LogIndex::default();
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    let file_len = file.metadata()?.len();
    if file_len < idx.end {
        // External truncation / rotation — rebuild from scratch.
        *idx = LogIndex::default();
    }
    let mut scan_from = idx.end;
    if let Some(last) = idx.spans.last().copied()
        && !last.terminated
    {
        // Re-scan the unterminated tail: bytes may have been appended.
        idx.spans.pop();
        if last.kind == LogLineKind::Data {
            idx.total_data -= 1;
            idx.record_continues.pop();
            idx.turn_starts.pop();
        }
        scan_from = last.offset;
    }
    if scan_from == file_len {
        idx.end = file_len;
        return Ok(());
    }
    let mut reader = BufReader::new(file);
    reader.seek(std::io::SeekFrom::Start(scan_from))?;
    let mut pos = scan_from;
    let mut buf: Vec<u8> = Vec::new();
    loop {
        buf.clear();
        if reader.read_until(b'\n', &mut buf)? == 0 {
            break;
        }
        let terminated = buf.last() == Some(&b'\n');
        let body = if terminated {
            &buf[..buf.len() - 1]
        } else {
            &buf[..]
        };
        let kind = if is_blank_bytes(body) {
            LogLineKind::Blank
        } else if pos == 0 && looks_like_meta_header(body) {
            LogLineKind::Header
        } else {
            LogLineKind::Data
        };
        let data_index = if kind == LogLineKind::Data {
            let i = idx.total_data;
            idx.total_data += 1;
            // Record classification happens HERE, in the same scan that
            // assigns the coordinate: the record stream and the pagination
            // coordinates are two views of one pass, so they cannot disagree
            // about where a run begins.
            idx.record_continues.push(continues_record_log_row(body));
            // …and the turn map, in the same pass for the same reason: a turn
            // boundary is a property of the row, not of a page read later.
            idx.turn_starts.push(starts_turn_log_row(body));
            Some(i)
        } else {
            None
        };
        idx.spans.push(LogSpan {
            offset: pos,
            len: buf.len() as u64,
            terminated,
            kind,
            data_index,
        });
        pos += buf.len() as u64;
        if !terminated {
            break;
        }
    }
    idx.end = pos;
    Ok(())
}

/// Read the raw text of one indexed span (without the line terminator).
///
/// Returns `None` when the byte range is no longer on disk (a concurrent
/// truncate raced the scan) — callers treat that like the corrupt lines the
/// legacy readers skipped. Invalid UTF-8 is lossily decoded; the subsequent
/// JSON parse then fails and the line is skipped, like before.
pub(super) fn read_log_span_text(
    file: &mut std::fs::File,
    span: &LogSpan,
) -> std::io::Result<Option<String>> {
    let mut buf = vec![0u8; span.len as usize];
    file.seek(std::io::SeekFrom::Start(span.offset))?;
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..])? {
            0 => break,
            n => filled += n,
        }
    }
    if filled == 0 {
        return Ok(None);
    }
    buf.truncate(filled);
    if buf.last() == Some(&b'\n') {
        buf.pop();
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

/// Cold-path physical line count for `read_messages_since`-style coordinates
/// when the writer's `committed_lines` counter is not yet populated.
///
/// Backed by the log index: the first call per session per process performs
/// one full scan (first-touch reconciliation); later calls only read appended
/// bytes. Replaces the old per-request `count_jsonl_lines` full pass.
pub fn physical_line_count(path: &Path) -> usize {
    let index = log_index_for(path);
    let mut idx = match index.lock() {
        Ok(g) => g,
        Err(_) => return 0,
    };
    if reconcile_log(path, &mut idx).is_err() {
        return 0;
    }
    idx.spans.len()
}

/// Open-time calibration (design iron rule 3: the ONE allowed full pass,
/// once per session per process).
///
/// 1. Strip a legacy v1 metadata header line from line 0 (rewrite-once).
/// 2. Full reconcile of the log index.
/// 3. Drop an unterminated tail line left by a crashed writer: the resume
///    path would otherwise append onto it and glue two entries together.
///
/// Returns the physical line count after calibration. MUST be called before
/// the writer opens the file handle: on Windows, renaming over a file with
/// open handles fails.
pub(super) fn calibrate_open(path: &Path) -> std::io::Result<usize> {
    strip_legacy_header_line(path)?;
    let index = log_index_for(path);
    let mut idx = index.lock().unwrap();
    reconcile_log(path, &mut idx)?;
    if let Some(last) = idx.spans.last().copied()
        && !last.terminated
    {
        let file = std::fs::OpenOptions::new().write(true).open(path)?;
        file.set_len(last.offset)?;
        idx.spans.pop();
        if last.kind == LogLineKind::Data {
            idx.total_data -= 1;
            idx.record_continues.pop();
            idx.turn_starts.pop();
        }
        idx.end = last.offset;
        tracing::warn!(
            offset = last.offset,
            "conversation: truncated unterminated tail line (crash repair)"
        );
    }
    Ok(idx.spans.len())
}

/// Remove a legacy metadata header line at line 0 (v1 files, or hand-edited
/// JSONL). One-time migration rewrite — the read paths no longer classify
/// every line against the header markers.
pub(super) fn strip_legacy_header_line(path: &Path) -> std::io::Result<()> {
    let mut file = match std::fs::OpenOptions::new().read(true).write(true).open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut first = Vec::new();
    {
        let mut reader = BufReader::new(&mut file);
        reader.read_until(b'\n', &mut first)?;
    }
    let body = if first.last() == Some(&b'\n') {
        &first[..first.len() - 1]
    } else {
        &first[..]
    };
    if first.is_empty() || !looks_like_meta_header(body) {
        return Ok(());
    }
    // Read everything after the header line and rewrite the file without it.
    file.seek(std::io::SeekFrom::Start(first.len() as u64))?;
    let mut rest = Vec::new();
    file.read_to_end(&mut rest)?;
    drop(file);
    let tmp = {
        let mut name = path.as_os_str().to_os_string();
        name.push(".header-strip.tmp");
        PathBuf::from(name)
    };
    std::fs::write(&tmp, &rest)?;
    std::fs::rename(&tmp, path)?;
    reset_log_index(path);
    tracing::info!("conversation: stripped legacy metadata header line at open");
    Ok(())
}

/// [`continues_record`] for one log LINE, read off its raw bytes.
///
/// The index scan classifies a row as it assigns its coordinate, and it must not
/// materialise a whole `ConversationEntry` (content, metadata, display…) to do
/// it: the probe keeps exactly the three fields the taxonomy reads and goes
/// through the same [`transcript_row`] the entry-level path uses. Two copies of
/// the rule would let the record boundary and the collapse disagree about where
/// a run begins.
pub(super) fn continues_record_log_row(body: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct RowProbe {
        #[serde(default)]
        role: String,
        #[serde(default)]
        metadata: Option<serde_json::Value>,
    }
    let Ok(probe) = serde_json::from_slice::<RowProbe>(body) else {
        // A line that does not parse is not a record anyone can project; the
        // page reader skips it too. Treating it as "a record of its own" keeps
        // the boundary walk honest — it can only ever stop at a broken line.
        return false;
    };
    transcript_row(&probe.role, hidden_flag(probe.metadata.as_ref())) != TranscriptRow::Barrier
}

/// The turn-boundary rule, over the two facts it actually uses.
///
/// Split out because the index scan cannot afford to materialise a whole entry
/// per row, and the rule must not exist twice (see [`hidden_flag`] for the same
/// argument about the record map).
pub(super) fn opens_turn_row(role: &str, metadata: Option<&serde_json::Value>) -> bool {
    if role != "user" {
        return false;
    }
    // A row the transcript never shows cannot open an exchange the reader can
    // navigate to.
    if hidden_flag(metadata) {
        return false;
    }
    // A `user` row the Runtime wrote to wake or steer the model (`"system"`)
    // is not a person typing. The key and the value live in the data model —
    // a second copy here is how the turn map and the restorer start disagreeing
    // about whether a row is human.
    acowork_core::message_origin::persisted_user_row_name(role, metadata)
        != Some(acowork_core::message_origin::INJECTED_NOTICE_NAME)
}

/// [`starts_turn`] over a raw log line, for the index scan.
///
/// A line that does not parse is never a boundary: the page readers skip it
/// too, and treating a corrupt line as "a turn of its own" would invent turns
/// nobody can navigate to.
pub(super) fn starts_turn_log_row(body: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct RowProbe {
        #[serde(default)]
        role: String,
        #[serde(default)]
        metadata: Option<serde_json::Value>,
    }
    match serde_json::from_slice::<RowProbe>(body) {
        Ok(probe) => opens_turn_row(&probe.role, probe.metadata.as_ref()),
        Err(_) => false,
    }
}

