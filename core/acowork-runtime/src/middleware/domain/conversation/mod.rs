//! Session lifecycle management and JSONL conversation file writing.
//!
//! Provides `ConversationSession` for managing a single session's JSONL file
//! and `ConversationWriter` for channel-based single-writer thread architecture.
//!
//! Split into focused sibling modules (entry / log_index / writer / session /
//! meta / read) without changing behaviour; this file owns the public surface
//! via re-exports so existing `crate::middleware::domain::conversation::Foo`
//! paths keep compiling.

pub mod conversation_index;
pub mod conversation_index_impl;
pub mod entry;
pub mod log_index;
pub mod message_view;
pub mod meta;
pub mod read;
pub mod round_read_impl;
pub mod rounds;
pub mod session;
pub mod writer;

// Re-export session meta types from `acowork_core::session_meta` so callers
// using `crate::middleware::domain::conversation::SessionMeta` keep compiling while the data model
// lives where the `SessionMetaStore` trait lives.
//
// `TodoItem` / `TodoStatus` are NOT re-exported here: they live in
// `crate::middleware::domain::agent::session_state` (kept as a thin re-export) and the two
// surfaces use the same type via `pub use` aliasing.
pub use acowork_core::session_meta::{
    ConfigField, ModelUsageEntry, SessionAuthority, SessionCapabilities, SessionMeta,
    SessionMetaStore, SessionPerf, SessionScope, SessionTokens, SessionToolPolicy,
    SessionVisibility, TitleSource, TokenStatsRow, model_usage_key,
};
// Plan D3: the provenance record a `user` row carries. Re-exported here because
// every writer of such a row already reaches the transcript through this module,
// and a second import path would invite a second name for the same fact.
pub use acowork_core::turn_speaker::{META_KEY_TURN_SPEAKER, SpeakerOrigin, TurnSpeaker};

pub use entry::{
    ATTACHMENT_TYPE_ATTACHED_FILE, ATTACHMENT_TYPE_ATTACHED_FOLDER,
    ATTACHMENT_TYPE_ATTACHED_SELECTION, ATTACHMENT_TYPE_FILE_UPLOAD, ATTACHMENT_TYPE_IMAGE_UPLOAD,
    AppendedRow, AttachedFileMeta, AttachedFolderMeta, AttachedSelectionMeta, AttachmentMeta,
    CompactionEventMeta, CompactionMode, ContextRefMeta, ConversationEntry, ENTRY_KIND_COMPACTION,
    ENTRY_KIND_EXPLORE_STUB, FileUploadMeta, ImageUploadMeta, MESSAGE_PART_TYPE_CONTEXT_REF,
    META_KEY_INTERNAL, META_KEY_ROTATION_HANDOFF, MessagePartMeta, RecordIdentity, RecordTracker,
    TranscriptRow, annotate_record_identities, annotate_record_identities_from, continues_record,
    record_seed_at, seed_record_tracker, transcript_row, transcript_row_of,
};

pub use log_index::physical_line_count;

pub use meta::{
    SessionInfo, delete_session_meta, generate_session_id, install_session_meta_backend,
    install_session_sqlite_backend, read_session_meta, read_session_meta_in_agent_tree,
    scan_sessions_from_meta, session_meta_exists, write_session_meta,
};
pub(crate) use meta::{session_meta_store, working_time_store};
// Used by `tests` via `use super::*` (and by `session` via `super::meta`); keep the
// crate-level path `conversation::prune_excess_sessions` / `session_sqlite_store`
// stable for any external caller that already imports them here.
#[allow(unused_imports)]
pub(crate) use meta::{prune_excess_sessions, session_sqlite_store};

pub use read::{
    DeliveryCursor, FirstUserTurn, IndexedMessagesPage, MetaFilter, PageUnit, PaginatedMessages,
    ReadMessagesSinceCursorResult, ReadMessagesSinceResult, StreamingLine, StreamingLineDelta,
    StreamingStateMap, ThoughtSegment, TurnSpan, collapse_explore_runs, find_latest_session,
    read_first_user_message, read_first_user_turn, read_messages_paginated,
    read_messages_paginated_indexed, read_messages_since, read_messages_since_cursor,
    scan_sessions_async, scan_sessions_async_filtered, starts_turn, turn_spans, turn_spans_from_flags,
};
pub(crate) use read::read_entries_indexed;

pub use session::{
    ConfigChange, ConversationSession, ModelUsageAttribution, SessionConfig, StateChange,
    estimate_call_cost,
};

pub use writer::{ConversationWriter, WriterCommand};

// Bring package-private helpers into this module's namespace so `tests` can keep
// calling them via `use super::*` (same as when they lived in this file).
#[cfg(test)]
use entry::CONVERSATION_FORMAT_VERSION;
#[cfg(test)]
use log_index::{continues_record_log_row, looks_like_meta_header, starts_turn_log_row};
#[cfg(test)]
use meta::session_meta_db_path;
#[cfg(test)]
use read::snap_to_record_boundaries;

#[cfg(test)]
mod tests {

    use super::*;
    use crate::middleware::domain::agent::session_state::TodoItem;
    use acowork_core::providers::traits::UsageInfo;
    use std::collections::HashMap;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Arc, RwLock};
    use tempfile::TempDir;

    #[test]
    fn turns_open_on_human_rows_and_cover_every_row() {
        // A turn is one human message plus the agent's response. The bitmap is
        // one bool per row (`starts_turn`), and the spans must tile the log with
        // no gaps: a reader that cannot place a row inside a turn cannot restore
        // to it.
        let flags = [true, false, false, true, false];
        let spans = turn_spans_from_flags(&flags);
        assert_eq!(
            spans,
            vec![
                TurnSpan { index: 0, start: 0, end: 3 },
                TurnSpan { index: 1, start: 3, end: 5 },
            ]
        );
        assert_eq!(spans[0].message_count(), 3);
    }

    #[test]
    fn leading_rows_before_the_first_human_row_belong_to_turn_zero() {
        // A log may open with an assistant row or a system banner. Dropping those
        // rows would leave the oldest screen unreachable, so they join turn 0.
        let spans = turn_spans_from_flags(&[false, false, true, false]);
        assert_eq!(spans[0], TurnSpan { index: 0, start: 0, end: 2 });
        assert_eq!(spans[1], TurnSpan { index: 1, start: 2, end: 4 });
    }

    #[test]
    fn a_log_without_a_human_row_is_one_turn() {
        let spans = turn_spans_from_flags(&[false, false, false]);
        assert_eq!(spans, vec![TurnSpan { index: 0, start: 0, end: 3 }]);
        assert!(turn_spans_from_flags(&[]).is_empty());
    }

    #[test]
    fn consecutive_human_rows_are_separate_turns() {
        // Two messages typed back to back (a stop, then a correction) — each one
        // is its own exchange, so each gets its own turn and its own rail mark.
        let spans = turn_spans_from_flags(&[true, true, true]);
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[1], TurnSpan { index: 1, start: 1, end: 2 });
    }

    #[test]
    fn an_injected_user_row_does_not_open_a_turn() {
        // The Runtime wakes the model by appending a `user` row (a shell-job
        // completion notice, a budget warning) tagged `metadata.name = "system"`.
        // Treating it as a boundary invented a phantom turn between two real
        // exchanges: one extra rail mark, and every position below it off by one —
        // "I clicked a user message and the marker landed on the wrong exchange".
        let entry = |role: &str, metadata: Option<serde_json::Value>| ConversationEntry {
            id: "m1".to_string(),
            ts: "2026-01-01T00:00:00.000Z".to_string(),
            role: role.to_string(),
            content: "x".to_string(),
            metadata,
            kind: None,
        };
        assert!(starts_turn(&entry("user", None)));
        assert!(!starts_turn(&entry(
            "user",
            Some(serde_json::json!({"name": "system", "type": "shell_job_completed"}))
        )));
        // A hidden row is not something a reader can navigate to either.
        assert!(!starts_turn(&entry(
            "user",
            Some(serde_json::json!({"internal": true}))
        )));
        assert!(!starts_turn(&entry("assistant", None)));
    }

    #[test]
    fn the_index_scan_applies_the_same_boundary_rule() {
        // The scan cannot afford a full entry per row (see `opens_turn_row`), so
        // its light probe must reach the SAME verdict — a divergence here is a
        // turn map that disagrees with the rows it was built from.
        let human = br#"{"id":"a","role":"user","content":"hi"}"#;
        let notice =
            br#"{"id":"b","role":"user","content":"[shell job finished]","metadata":{"name":"system"}}"#;
        let assistant = br#"{"id":"c","role":"assistant","content":"ok"}"#;
        assert!(starts_turn_log_row(human));
        assert!(!starts_turn_log_row(notice));
        assert!(!starts_turn_log_row(assistant));
        assert!(!starts_turn_log_row(b"{not json"));
    }

    #[test]
    fn the_writer_appends_the_turn_map_with_the_coordinate() {
        // Same invariant class as `writer_fast_path_keeps_the_record_map_in_sync`:
        // the coordinate, the record map and the turn map are three views of one
        // row. A fast path that advances one without the others makes every turn
        // after it describe the wrong rows.
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        let session_id = generate_session_id();
        let (session, _cfg, _state) = ConversationSession::new(
            work_dir,
            &session_id,
            SessionConfig {
                agent_id: "com.test.agent".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();
        session.append_message("user", "first", None);
        session.append_message("assistant", "reply", None);
        session.append_message("user", "second", None);
        session.append_message("assistant", "reply 2", None);

        let path = work_dir
            .join("conversations")
            .join(format!("{}.jsonl", session_id));
        // The writer is a thread: wait until every row is on disk AND indexed,
        // exactly as the record-map test does — otherwise the assertion races the
        // flush and reads a half-scanned log.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let spans = loop {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let spans = turn_spans(&path).unwrap();
            if spans.last().is_some_and(|s| s.end == 4) || std::time::Instant::now() > deadline {
                break spans;
            }
        };
        assert_eq!(spans.len(), 2, "two human rows → two turns");
        assert_eq!(spans[0].start, 0);
        assert_eq!(spans[1].start, 2);
        assert_eq!(spans[1].end, 4, "the turn runs to the end of the log");
    }

    #[test]
    fn meta_header_detector_never_matches_a_real_entry() {
        // The v1 metadata header carries both marker tokens and neither of the
        // fields a real `ConversationEntry` always serializes.
        assert!(looks_like_meta_header(br#"{"version":1,"session_id":"sess-1"}"#));
        // A genuine first message whose *body* happens to embed both marker
        // tokens must NOT be classified as a header: `strip_legacy_header_line`
        // physically rewrites the file, so a false positive would delete a real
        // row (the data-loss guard for ADR-096 open calibration).
        let real = r#"{"id":"x","ts":"2026-01-01T00:00:00.000Z","role":"assistant","content":"{\"version\":1,\"session_id\":\"sess-1\"}","metadata":null}"#;
        assert!(!looks_like_meta_header(real.as_bytes()));
    }

    #[test]
    fn test_generate_session_id() {
        let id = generate_session_id();
        // Format: YYYYMMDD_HHMMSS_xxxxxx (6-char short UUID)
        let parts: Vec<&str> = id.split('_').collect();
        assert_eq!(
            parts.len(),
            3,
            "Session ID should have 3 parts separated by underscores"
        );
        assert_eq!(parts[0].len(), 8, "Date part should be 8 chars (YYYYMMDD)");
        assert_eq!(parts[1].len(), 6, "Time part should be 6 chars (HHMMSS)");
        assert_eq!(parts[2].len(), 6, "Short UUID should be 6 chars");
        assert!(
            parts[0].chars().all(|c| c.is_ascii_digit()),
            "Date should be digits"
        );
        assert!(
            parts[1].chars().all(|c| c.is_ascii_digit()),
            "Time should be digits"
        );
    }

    #[test]
    fn writer_fast_path_keeps_the_record_map_in_sync() {
        // Regression: the writer's append fast path advanced the coordinate
        // count without appending the row's classification, so the record map
        // fell behind the coordinates and the next `groups=stub` page read went
        // out of bounds — the request 500'd and the chat surface rendered with
        // no rows at all (reported: "switching sessions shows nothing").
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        let session_id = generate_session_id();
        let (session, _cfg, _state) = ConversationSession::new(
            work_dir,
            &session_id,
            SessionConfig {
                agent_id: "com.test.agent".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();
        session.append_message("user", "go", None);
        session.append_message("thought", "looking around", None);
        session.append_message(
            "tool_call",
            "{}",
            Some(serde_json::json!({"tool_name": "bash", "tool_call_id": "c1"})),
        );
        session.append_message(
            "tool_result",
            "ok",
            Some(serde_json::json!({"tool_call_id": "c1"})),
        );
        session.append_message("assistant", "done", None);

        let file_path = work_dir
            .join("conversations")
            .join(format!("{}.jsonl", session_id));
        // The writer is a thread; wait until every row is on disk AND indexed.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let Ok(page) = read_messages_paginated_indexed(
                &file_path,
                0,
                50,
                false,
                PageUnit::Records,
            ) else {
                continue;
            };
            if page.total == 5 {
                assert_eq!(page.offset, 0);
                assert_eq!(page.limit, 5);
                let reaches_tail = page.reaches_log_tail();
                let records = collapse_explore_runs(page.messages, reaches_tail);
                assert_eq!(records.len(), 3, "user + one stub + assistant");
                let meta = records[1].metadata.as_ref().expect("stub metadata");
                assert_eq!(meta["start"], 1);
                assert_eq!(meta["end"], 4);
                assert_eq!(meta["steps"], 2, "thought + tool_call, result folds in");
                let rt = tokio::runtime::Runtime::new().unwrap();
                rt.block_on(async { session.close().await.unwrap() });
                return;
            }
        }
        panic!("writer never published 5 rows of index");
    }

    /// A user message that lands MID-RUN must not leave the run with two block
    /// identities.
    ///
    /// Two derivations exist for "which record does this row belong to": the
    /// writer's rolling tracker (`record_complete`) and the page's window
    /// annotation. They are only equal if the page's window starts on a record
    /// boundary — the insertion row is a barrier, so it is one, but the rows
    /// written AFTER it must still all name the same record on both paths.
    /// When they disagree the client holds one run twice (a chip beside its own
    /// rows) — the reported "explore block split in two after a mid-run
    /// message".
    #[test]
    fn mid_run_user_insertion_leaves_one_block_identity_for_the_run() {
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        let session_id = generate_session_id();
        let (session, _cfg, _state) = ConversationSession::new(
            work_dir,
            &session_id,
            SessionConfig {
                agent_id: "com.test.agent".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();

        let mut written: Vec<(String, AppendedRow)> = Vec::new();
        let mut push = |role: &str, content: &str, meta: Option<serde_json::Value>| {
            let id = uuid::Uuid::new_v4().to_string();
            let row = session.append_message_with_id(role, content, meta, Some(id.clone()));
            written.push((id, row));
        };
        let call = |n: &str| {
            Some(serde_json::json!({"tool_name": "bash", "tool_call_id": n}))
        };

        push("user", "first ask", None);
        push("thought", "looking", None);
        push("tool_call", "{}", call("c1"));
        push("tool_result", "ok", Some(serde_json::json!({"tool_call_id": "c1"})));
        // The human types again while the turn is still running.
        push("user", "stop, do it this way", None);
        push("thought", "understood", None);
        push("tool_call", "{}", call("c2"));
        push("tool_result", "ok", Some(serde_json::json!({"tool_call_id": "c2"})));
        push("thought", "wrapping up", None);

        let file_path = work_dir
            .join("conversations")
            .join(format!("{}.jsonl", session_id));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut last_err = String::new();
        while std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let Ok(page) =
                read_messages_paginated_indexed(&file_path, 0, 50, false, PageUnit::Records)
            else {
                last_err = "page read failed".into();
                continue;
            };
            let rows = std::mem::take(&mut { page.messages });
            if rows.len() < written.len() {
                last_err = format!("{}/{} rows indexed", rows.len(), written.len());
                continue;
            }
            // Path 1: what the live stream told the client when each row landed.
            let mut live: std::collections::HashMap<String, String> = Default::default();
            for (id, row) in written.iter() {
                live.insert(id.clone(), row.identity.block_id.clone());
            }
            // Path 2: what the page annotates the same rows with.
            let ids = annotate_record_identities(rows.iter().map(|(_, e)| e), true);
            for ((_, entry), page_id) in rows.iter().zip(ids.iter()) {
                if transcript_row_of(entry) != TranscriptRow::Member {
                    continue;
                }
                assert_eq!(
                    live.get(&entry.id).cloned().unwrap_or_default(),
                    page_id.block_id,
                    "row {} ({}) names a different record on the live path than on the page",
                    entry.id,
                    entry.role
                );
            }
            // And the post-insertion run is ONE record: the rows after the
            // second user row all carry the same block id.
            let after_insert = written[5..]
                .iter()
                .map(|(_, i)| i.identity.block_id.clone());
            let distinct: std::collections::BTreeSet<String> = after_insert.collect();
            assert_eq!(
                distinct.len(),
                1,
                "the run after the insertion reported {} block ids: {distinct:?}",
                distinct.len()
            );
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(async { session.close().await.unwrap() });
            return;
        }
        panic!("writer never published the rows: {last_err}");
    }

    #[test]
    fn test_conversation_writer_basic() {
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        let session_id = generate_session_id();
        let agent_id = "com.test.agent";

        // Create session and write messages
        let (session, _config_rx, _state_rx) = ConversationSession::new(
            work_dir,
            &session_id,
            SessionConfig {
                agent_id: agent_id.to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            Arc::new(AtomicUsize::new(0)), // unlimited in tests
        )
        .unwrap();
        session.append_message("user", "Hello", None);
        session.append_message(
            "assistant",
            "Hi there!",
            Some(serde_json::json!({"model": "test-model"})),
        );
        session.append_message("tool_call", r#"{"path": "test.txt"}"#, None);

        // Give writer thread time to process
        std::thread::sleep(std::time::Duration::from_millis(50));

        // Close session
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            session.close().await.unwrap();
        });

        // Verify file contents
        let file_path = work_dir
            .join("conversations")
            .join(format!("{}.jsonl", session_id));
        let content = std::fs::read_to_string(&file_path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 3, "ADR-024: 3 data lines, no metadata header");

        // First line is user message
        let entry: ConversationEntry = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(entry.role, "user");
        assert_eq!(entry.content, "Hello");
        assert!(entry.metadata.is_none());

        // Second line is assistant message
        let entry: ConversationEntry = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(entry.role, "assistant");
        assert_eq!(entry.content, "Hi there!");
        assert_eq!(
            entry.metadata,
            Some(serde_json::json!({"model": "test-model"}))
        );

        // Third line is tool_call
        let entry: ConversationEntry = serde_json::from_str(lines[2]).unwrap();
        assert_eq!(entry.role, "tool_call");
        assert_eq!(entry.content, r#"{"path": "test.txt"}"#);

        // Verify the meta row exists in the session-meta store (SQLite).
        let meta = read_session_meta(&work_dir.join("conversations"), &session_id)
            .expect("Per-session meta row must exist");
        assert_eq!(meta.version, CONVERSATION_FORMAT_VERSION);
        assert_eq!(meta.session_id, session_id);
        assert_eq!(meta.agent_id, agent_id);
    }

    /// ADR-076 §决策 4: `initiator` is an additive, optional field — meta
    /// files written before the account system load as `None` (legacy /
    /// local mode), and a session with an owner round-trips.
    #[test]
    fn session_meta_initiator_is_backward_compatible() {
        let legacy = r#"{"version":1,"session_id":"s-1","agent_id":"a","created_at":"t",
            "message_count":0,"last_active_at":"t","corrupted":false}"#;
        let meta: SessionMeta = serde_json::from_str(legacy).unwrap();
        assert_eq!(meta.initiator, None);

        let mut owned = meta.clone();
        owned.initiator = Some("u-alice".into());
        let json = serde_json::to_string(&owned).unwrap();
        assert!(json.contains("u-alice"));
        let back: SessionMeta = serde_json::from_str(&json).unwrap();
        assert_eq!(back.initiator.as_deref(), Some("u-alice"));

        // An unowned session must not carry the key at all (the disk
        // format stays byte-identical to pre-ADR-076 for local mode).
        assert!(!serde_json::to_string(&meta).unwrap().contains("initiator"));

        // A sidecar file written by the `user_id` era still loads: the
        // rename is a vocabulary change, not a data migration.
        let old_name = r#"{"version":1,"session_id":"s-2","agent_id":"a","created_at":"t",
            "message_count":0,"last_active_at":"t","corrupted":false,"user_id":"u-bob"}"#;
        let meta: SessionMeta = serde_json::from_str(old_name).unwrap();
        assert_eq!(meta.initiator.as_deref(), Some("u-bob"));
    }

    /// ADR-076 §决策 4: `visibility` is absent-on-disk by default and
    /// **absent means public** — upgrading must not retroactively hide
    /// every pre-existing session from its user.
    #[test]
    fn session_meta_visibility_is_absent_by_default_and_means_public() {
        let legacy = r#"{"version":1,"session_id":"s-1","agent_id":"a","created_at":"t",
            "message_count":0,"last_active_at":"t","corrupted":false}"#;
        let meta: SessionMeta = serde_json::from_str(legacy).unwrap();
        assert_eq!(meta.visibility, None);
        assert!(!meta.visibility.is_some_and(SessionVisibility::is_private));

        // Explicitly private round-trips, and explicitly public is
        // serializable too.
        for (v, wire) in [
            (SessionVisibility::Private, "\"private\""),
            (SessionVisibility::Public, "\"public\""),
        ] {
            let mut m = meta.clone();
            m.visibility = Some(v);
            let json = serde_json::to_string(&m).unwrap();
            assert!(json.contains(wire), "{json} should contain {wire}");
            assert_eq!(
                serde_json::from_str::<SessionMeta>(&json).unwrap().visibility,
                Some(v)
            );
        }

        // Unset visibility leaves no key behind — the disk format stays
        // byte-identical to pre-ADR-076.
        assert!(!serde_json::to_string(&meta).unwrap().contains("visibility"));
    }

    /// Dropping a **clone** must not touch the meta row.
    ///
    /// The relays hold a clone taken at session creation (no title, no
    /// message count) purely to keep their channels open, and they are
    /// dropped *after* the owning instance. Persisting from that snapshot
    /// wiped the row back to its creation state — the "a titled session
    /// shows up as Untitled in the history list" defect.
    #[test]
    fn clone_drop_does_not_persist_stale_meta() {
        let dir = std::env::temp_dir().join(format!(
            "acowork-meta-clone-drop-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (session, _cfg, _state) = ConversationSession::new(
            &dir,
            "clone-drop",
            SessionConfig {
                agent_id: "a".into(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            10,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();

        // Exactly what `create_frontend_session` hands the two relays.
        let snapshot = session.clone();

        assert!(session.set_generated_title("把workflow的默认图标换成这个"));
        let conversations = dir.join("conversations");
        let before = read_session_meta(&conversations, "clone-drop").unwrap();
        assert_eq!(
            before.title.as_deref(),
            Some("把workflow的默认图标换成这个")
        );

        drop(snapshot);

        let after = read_session_meta(&conversations, "clone-drop").unwrap();
        assert_eq!(
            after.title.as_deref(),
            Some("把workflow的默认图标换成这个"),
            "dropping a snapshot must not wipe the persisted title"
        );
        assert_eq!(after.message_count, before.message_count);

        // The owner still persists on its own drop.
        session.set_user_title("renamed");
        drop(session);
        let owned = read_session_meta(&conversations, "clone-drop").unwrap();
        assert_eq!(owned.title.as_deref(), Some("renamed"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `set_visibility` persists, is idempotent, and clearing it restores
    /// the public default (ADR-076 §决策 4).
    #[test]
    fn set_visibility_persists_and_clears_back_to_public() {
        let dir = std::env::temp_dir().join(format!(
            "acowork-meta-visibility-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (session, _cfg, _state) = ConversationSession::new(
            &dir,
            "visibility",
            SessionConfig {
                agent_id: "a".into(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            10,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();

        assert!(!session.is_private(), "default must be public");

        session.set_visibility(Some(SessionVisibility::Private));
        assert!(session.is_private());
        assert!(session.build_meta().visibility.is_some_and(|v| v.is_private()));

        // Persisted, not just in memory.
        let on_disk = read_session_meta(&dir.join("conversations"), "visibility").unwrap();
        assert_eq!(on_disk.visibility, Some(SessionVisibility::Private));

        // Clearing restores the public default.
        session.set_visibility(None);
        assert!(!session.is_private());
        let on_disk = read_session_meta(&dir.join("conversations"), "visibility").unwrap();
        assert_eq!(on_disk.visibility, None);
    }

    /// `set_initiator` is the single writer and is immutable after the
    /// first call (ADR-076 §决策 4).
    #[test]
    fn set_initiator_is_write_once() {
        let dir = std::env::temp_dir().join(format!(
            "acowork-meta-owner-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (session, _cfg, _state) = ConversationSession::new(
            &dir,
            "owned",
            SessionConfig {
                agent_id: "a".into(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            10,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();

        session.set_initiator(Some("u-alice".into()));
        assert_eq!(session.initiator().as_deref(), Some("u-alice"));
        session.set_initiator(Some("u-bob".into()));
        assert_eq!(session.initiator().as_deref(), Some("u-alice"));
        assert_eq!(session.build_meta().initiator.as_deref(), Some("u-alice"));
    }

    /// Seed a session-meta row plus an empty JSONL so the prune path has
    /// something to archive.  Avoids spinning up a `ConversationSession` (and
    /// its background writer thread) for what is a pure store-layout test.
    fn seed_session(conv: &Path, sid: &str, owner: Option<&str>, last_active_at: &str) {
        std::fs::create_dir_all(conv).unwrap();
        let meta = SessionMeta {
            interveners: Vec::new(),
            aware_users: Vec::new(),
            version: 1,
            session_id: sid.to_string(),
            agent_id: "com.test.agent".to_string(),
            created_at: "2026-09-01T00:00:00Z".to_string(),
            initiator: owner.map(str::to_string),
            visibility: None,
            title: None,
            workspace_id: None,
            model: None,
            provider: None,
            account_id: None,
            reasoning_effort: None,
            temperature: None,
            context_window: None,
            shell_approval_threshold: None,
            todos: None,
            tool_policy: None,
            message_count: 0,
            last_active_at: last_active_at.to_string(),
            tokens: None,
            llm_call_counter: None,
            perf: None,
            model_ratio: None,
            last_compaction_offset: None,
            corrupted: false,
        chat_session_id: None,
        panel_root: None,
            model_usage: None,
            title_source: None,
        };
        std::fs::write(conv.join(format!("{}.jsonl", sid)), "").unwrap();
        // ADR-106 D4: a session's round side table sits next to its transcript,
        // so the prune path has one to carry along.
        crate::middleware::domain::conversation::rounds::append_record(
            &crate::middleware::domain::conversation::rounds::rounds_path(conv, sid),
            &crate::middleware::domain::conversation::rounds::RoundRecord {
                round_id: format!("r:{sid}"),
                user: Some(1),
                answer: Some(1),
                card: None,
                terminal: true,
                status: Some("completed".to_string()),
                ts: last_active_at.to_string(),
            },
        )
        .unwrap();
        write_session_meta(conv, &meta).unwrap();
    }

    #[test]
    fn prune_excess_sessions_is_per_owner_not_per_agent() {
        // ADR-076 §决策 4: the cap is per **owner**. Before the account
        // system an agent had exactly one user, so a global cap was the
        // same thing; with a shared agent a global cap lets one account's
        // activity archive another account's history.
        //
        // Alice's sessions are deliberately the OLDEST files on disk: the
        // pre-ADR-076 global cap would prune hers first, which is exactly
        // the bug this test pins down.
        let temp_dir = TempDir::new().unwrap();
        let conv = temp_dir.path().join("conversations");

        for i in 0..2 {
            seed_session(
                &conv,
                &format!("alice_{i}"),
                Some("u-alice"),
                &format!("2026-09-01T00:00:0{i}Z"),
            );
        }
        for i in 0..3 {
            seed_session(
                &conv,
                &format!("bob_{i}"),
                Some("u-bob"),
                &format!("2026-09-02T00:00:0{i}Z"),
            );
        }
        for i in 0..3 {
            seed_session(
                &conv,
                &format!("legacy_{i}"),
                None,
                &format!("2026-09-03T00:00:0{i}Z"),
            );
        }

        // 8 sessions total, cap 2 → only the two over-cap buckets shed one
        // session each. A global cap would have pruned 6.
        assert_eq!(prune_excess_sessions(&conv, 2), 2);

        // Alice is at the cap → untouched, even though she owns the oldest
        // files. This is the assertion the old implementation failed.
        for i in 0..2 {
            assert!(conv.join(format!("alice_{i}.jsonl")).exists());
            assert!(session_meta_exists(&conv, &format!("alice_{i}")));
        }

        // Bob is over the cap → exactly his oldest session is archived.
        assert!(conv.join("bob_0.jsonl.archive").exists());
        assert!(!conv.join("bob_0.jsonl").exists());
        assert!(!session_meta_exists(&conv, "bob_0"));
        // ADR-106 D4: the side table is archived with the transcript it indexes,
        // so no orphaned round index is left naming a session the list no longer
        // has — and the surviving session keeps its own.
        assert!(conv.join("bob_0.jsonl.rounds.archive").exists());
        assert!(!crate::middleware::domain::conversation::rounds::rounds_path(&conv, "bob_0").exists());
        assert!(crate::middleware::domain::conversation::rounds::rounds_path(&conv, "bob_1").exists());
        for i in 1..3 {
            assert!(conv.join(format!("bob_{i}.jsonl")).exists());
            assert!(session_meta_exists(&conv, &format!("bob_{i}")));
        }

        // Ownerless sessions (pre-ADR-076 / local mode) form one bucket and
        // keep the pre-existing semantics.
        assert!(conv.join("legacy_0.jsonl.archive").exists());
        assert!(!session_meta_exists(&conv, "legacy_0"));
        assert!(conv.join("legacy_2.jsonl").exists());

        // Nothing is over a cap of 100.
        assert_eq!(prune_excess_sessions(&conv, 100), 0);
    }

    /// `delete_session_meta` must drop the store row, so the next listing no
    /// longer advertises a session whose history is gone.
    #[test]
    fn delete_session_meta_drops_the_session_from_the_listing() {
        let temp_dir = TempDir::new().unwrap();
        let conv = temp_dir.path().join("conversations");
        seed_session(&conv, "s-keep", None, "2026-01-01T00:00:00Z");
        seed_session(&conv, "s-drop", None, "2026-01-02T00:00:00Z");
        assert_eq!(scan_sessions_from_meta(&conv).len(), 2);

        delete_session_meta(&conv, "s-drop").unwrap();

        let ids: Vec<String> = scan_sessions_from_meta(&conv)
            .into_iter()
            .map(|(sid, _)| sid)
            .collect();
        assert_eq!(ids, vec!["s-keep".to_string()]);
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "must not live inside")]
    fn doubled_conversations_dir_trips_the_session_meta_guard() {
        // ADR-076 regression: `POST /sessions/{sid}/open` passed an already
        // joined `…/conversations` dir to a helper that joined it again, so
        // the store opened (and filled) `…/conversations/memory/private.sqlite`
        // — a second, empty DB next to the JSONL logs.
        let temp_dir = TempDir::new().unwrap();
        let conv = temp_dir.path().join("conversations");
        assert_eq!(
            session_meta_db_path(&conv),
            temp_dir.path().join("memory").join("private.sqlite")
        );
        session_meta_db_path(&conv.join("conversations"));
    }

    #[test]
    fn write_meta_skips_when_jsonl_deleted() {
        // Regression: `ConversationSession::write_meta` used to rewrite the
        // session meta unconditionally. A detached distill task holding an
        // `Arc<ConversationSession>` could therefore re-create a meta row for
        // a session whose JSONL had already been deleted by
        // `SessionManager::delete_session`. On the next startup the orphan row
        // was scanned as the "latest" session and resume failed because the
        // JSONL was gone. Fix: `write_meta` returns early when the JSONL file
        // no longer exists.
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        let session_id = generate_session_id();

        let (session, _config_rx, _state_rx) = ConversationSession::new(
            work_dir,
            &session_id,
            SessionConfig {
                agent_id: "com.test.agent".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();

        let conversations_dir = work_dir.join("conversations");
        let jsonl_path = conversations_dir.join(format!("{}.jsonl", session_id));

        // Pre-condition: the JSONL exists and the meta row is present.
        assert!(jsonl_path.exists());
        assert!(session_meta_exists(&conversations_dir, &session_id));

        // Shut down the writer so the JSONL handle is released (required
        // to delete the file on Windows), then simulate the delete path:
        // `SessionManager::delete_session` removes BOTH the JSONL and the
        // meta row. The guard must then prevent `write_meta` from
        // re-creating the orphan row.
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            session.close().await.unwrap();
        });
        std::fs::remove_file(&jsonl_path).unwrap();
        delete_session_meta(&conversations_dir, &session_id).unwrap();
        assert!(!jsonl_path.exists());
        assert!(!session_meta_exists(&conversations_dir, &session_id));

        // The guard must prevent the meta row from being re-created.
        session.write_meta();
        assert!(
            !session_meta_exists(&conversations_dir, &session_id),
            "write_meta must not re-create a meta row once its JSONL is gone"
        );
    }

    #[test]
    fn test_find_latest_session() {
        let temp_dir = TempDir::new().unwrap();
        let conv_dir = temp_dir.path().join("conversations");
        std::fs::create_dir_all(&conv_dir).unwrap();

        // ADR-082 §4 step 3: find_latest_session reads the SQLite meta store.
        let base = chrono::Utc::now();
        let ids = vec![
            (
                "20260503_100000_aaaaaa",
                (base - chrono::Duration::hours(3))
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            ),
            (
                "20260503_120000_bbbbbb",
                base.to_rfc3339_opts(chrono::SecondsFormat::Millis, true), // newest
            ),
            (
                "20260503_110000_cccccc",
                (base - chrono::Duration::hours(1))
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            ),
        ];
        for (id, ts) in &ids {
            let meta = SessionMeta {
                interveners: Vec::new(),
                aware_users: Vec::new(),
                version: CONVERSATION_FORMAT_VERSION,
                session_id: id.to_string(),
                agent_id: "com.test".to_string(),
                created_at: ts.clone(),
                initiator: None,
                visibility: None,
                title: None,
                workspace_id: None,
                model: None,
                provider: None,
                account_id: None,
                reasoning_effort: None,
                temperature: None,
                context_window: None,
                shell_approval_threshold: None,
                todos: None,
                tool_policy: None,
                message_count: 0,
                last_active_at: ts.clone(),
                tokens: None,
                llm_call_counter: None,
            perf: None,
                model_ratio: None,
                last_compaction_offset: None,
                corrupted: false,
            chat_session_id: None,
            panel_root: None,
                model_usage: None,
                title_source: None,
            };
            write_session_meta(&conv_dir, &meta).unwrap();
        }

        let latest = find_latest_session(&conv_dir);
        assert_eq!(latest, Some("20260503_120000_bbbbbb".to_string()));
    }

    #[test]
    fn test_read_messages_paginated() {
        let temp_dir = TempDir::new().unwrap();
        let conv_dir = temp_dir.path().join("conversations");
        std::fs::create_dir_all(&conv_dir).unwrap();

        let session_id = "20260503_100000_test01";
        let file_path = conv_dir.join(format!("{}.jsonl", session_id));

        // ADR-024: write 5 messages directly (no metadata header).
        {
            let mut file = std::fs::File::create(&file_path).unwrap();

            for i in 0..5 {
                let entry = ConversationEntry {
                    id: format!("msg-{}", i),
                    ts: chrono::Utc::now().to_rfc3339(),
                    role: if i % 2 == 0 { "user" } else { "assistant" }.to_string(),
                    content: format!("Message {}", i),
                    metadata: None,
                    kind: None,
                };
                serde_json::to_writer(&mut file, &entry).unwrap();
                writeln!(file).unwrap();
            }
        }

        // Page 1: offset=0, limit=10 → first 5 (full conversation).
        let page = read_messages_paginated(&file_path, 0, 10, false).unwrap();
        assert_eq!(page.offset, 0);
        assert_eq!(page.limit, 5);
        assert_eq!(page.total, 5);
        assert_eq!(page.messages.len(), 5);
        assert_eq!(page.messages[0].content, "Message 0");
        assert_eq!(page.messages[4].content, "Message 4");

        // Page 2: offset=0, limit=2 → oldest 2 messages (Message 0, 1).
        let page = read_messages_paginated(&file_path, 0, 2, false).unwrap();
        assert_eq!(page.offset, 0);
        assert_eq!(page.limit, 2);
        assert_eq!(page.total, 5);
        assert_eq!(page.messages.len(), 2);
        assert_eq!(page.messages[0].content, "Message 0");
        assert_eq!(page.messages[1].content, "Message 1");

        // Page 3: offset=2, limit=2 → entries [2, 4) (Message 2, 3).
        let page2 = read_messages_paginated(&file_path, 2, 2, false).unwrap();
        assert_eq!(page2.offset, 2);
        assert_eq!(page2.limit, 2);
        assert_eq!(page2.total, 5);
        assert_eq!(page2.messages.len(), 2);
        assert_eq!(page2.messages[0].content, "Message 2");
        assert_eq!(page2.messages[1].content, "Message 3");

        // Page 4: offset=4, limit=2 → entries [4, 6) clamped to total → Message 4 only.
        let page3 = read_messages_paginated(&file_path, 4, 2, false).unwrap();
        assert_eq!(page3.offset, 4);
        assert_eq!(page3.limit, 1);
        assert_eq!(page3.total, 5);
        assert_eq!(page3.messages.len(), 1);
        assert_eq!(page3.messages[0].content, "Message 4");

        // Page 5: offset past the end → empty page, offset/total still meaningful.
        let out_of_range = read_messages_paginated(&file_path, 10, 2, false).unwrap();
        assert_eq!(out_of_range.offset, 10);
        assert_eq!(out_of_range.limit, 0);
        assert_eq!(out_of_range.total, 5);
        assert!(out_of_range.messages.is_empty());

        // Page 6: offset=0, limit=3 → first 3 messages (Message 0, 1, 2).
        let first3 = read_messages_paginated(&file_path, 0, 3, false).unwrap();
        assert_eq!(first3.offset, 0);
        assert_eq!(first3.limit, 3);
        assert_eq!(first3.total, 5);
        assert_eq!(first3.messages[0].content, "Message 0");
        assert_eq!(first3.messages[1].content, "Message 1");
        assert_eq!(first3.messages[2].content, "Message 2");

        // from_tail=true, limit=3 → latest 3 messages (Message 2, 3, 4).
        // Mirrors the pre-ADR-050 "latest 3" page for regression coverage.
        let tail3 = read_messages_paginated(&file_path, 0, 3, true).unwrap();
        assert_eq!(tail3.offset, 2);
        assert_eq!(tail3.limit, 3);
        assert_eq!(tail3.total, 5);
        assert_eq!(tail3.messages[0].content, "Message 2");
        assert_eq!(tail3.messages[1].content, "Message 3");
        assert_eq!(tail3.messages[2].content, "Message 4");

        // from_tail=true with limit > total → full conversation.
        let tail_all = read_messages_paginated(&file_path, 0, 10, true).unwrap();
        assert_eq!(tail_all.offset, 0);
        assert_eq!(tail_all.limit, 5);
        assert_eq!(tail_all.messages[0].content, "Message 0");
        assert_eq!(tail_all.messages[4].content, "Message 4");

        // Symmetric scroll-newer step: from offset=2 (got Message 2,3), ask
        // for offset=4 to load Message 4.
        let next = read_messages_paginated(&file_path, 4, 2, false).unwrap();
        assert_eq!(next.messages[0].content, "Message 4");

        // Empty file → empty page with zeroed totals.
        std::fs::write(&file_path, "").unwrap();
        let empty = read_messages_paginated(&file_path, 0, 10, false).unwrap();
        assert_eq!(empty.offset, 0);
        assert_eq!(empty.limit, 0);
        assert_eq!(empty.total, 0);
        assert!(empty.messages.is_empty());
    }

    /// §6: the seek/`data_index` windowing must be a faithful re-implementation
    /// of the old forward-parse reader. On a 10k-line log every data window
    /// equals the matching slice of one full sequential read, and a `from_tail`
    /// window equals the last `limit` entries with the correct echoed offset.
    #[test]
    fn read_messages_paginated_forward_tail_equivalence_large() {
        let dir = TempDir::new().unwrap();
        const N: u64 = 10_000;
        let entries: Vec<ConversationEntry> = (0..N)
            .map(|i| make_entry(&format!("msg-{i}"), "user", &format!("Message {i}")))
            .collect();
        let path = write_test_jsonl(&dir, "big", &entries);

        // Ground truth: one full forward read (bounded by total, not the log).
        let all = read_messages_paginated(&path, 0, N as u32, false).unwrap();
        assert_eq!(all.total, N);
        assert_eq!(all.messages.len() as u64, N);
        let contents: Vec<String> = all.messages.iter().map(|m| m.content.clone()).collect();

        // Forward windows at assorted (offset, limit) equal the ground slice.
        for (off, lim) in [
            (0u64, 1u32),
            (0, 100),
            (9_999, 1),
            (4_990, 20),
            (9_000, 2_000), // clamps to the last 1_000
            (12_000, 50),   // past the end -> empty
        ] {
            let page = read_messages_paginated(&path, off, lim, false).unwrap();
            let start = off.min(N) as usize;
            let end = (off + lim as u64).min(N) as usize;
            let got: Vec<String> = page.messages.iter().map(|m| m.content.clone()).collect();
            assert_eq!(got, contents[start..end], "forward off={off} lim={lim}");
            assert_eq!(page.total, N);
        }

        // `from_tail` windows equal the last `lim` entries; the echoed offset
        // is the forward offset the caller "should have asked for".
        for lim in [1u32, 20, 500, 10_000, 20_000] {
            let page = read_messages_paginated(&path, 0, lim, true).unwrap();
            let want_start = N.saturating_sub(lim as u64) as usize;
            let got: Vec<String> = page.messages.iter().map(|m| m.content.clone()).collect();
            assert_eq!(got, contents[want_start..], "from_tail lim={lim}");
            assert_eq!(page.offset as usize, want_start);
            assert_eq!(page.total, N);
        }
    }

    /// §7: the incremental tail reader resolves line-number coordinates against
    /// the byte-offset index rather than re-scanning from the head. The cold
    /// path (writer counter absent) reconciles once via the log index; the warm
    /// path uses the caller's cached count. Both return the identical trailing
    /// window, and a coordinate past the end clamps to empty.
    #[test]
    fn read_messages_since_uses_byte_cursor_cold_and_warm() {
        let dir = TempDir::new().unwrap();
        const N: usize = 50;
        let entries: Vec<ConversationEntry> = (0..N)
            .map(|i| make_entry(&format!("m{i}"), "user", &format!("Message {i}")))
            .collect();
        let path = write_test_jsonl(&dir, "tail", &entries);
        let empty_map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        for line_number in [0usize, 1, 20, 49, 50, 100] {
            // Warm (cached count present) and cold (cached = 0) must agree.
            let warm = read_messages_since(&path, line_number, 0, &empty_map, "tail", N).unwrap();
            let cold = read_messages_since(&path, line_number, 0, &empty_map, "tail", 0).unwrap();
            assert_eq!(warm.total_lines, N, "warm physical count");
            assert_eq!(cold.total_lines, N, "cold physical count via log index");

            let want: Vec<String> = (line_number.min(N)..N)
                .map(|i| format!("Message {i}"))
                .collect();
            let warm_got: Vec<String> = warm.messages.iter().map(|m| m.content.clone()).collect();
            assert_eq!(warm_got, want, "warm window from line {line_number}");
            let cold_got: Vec<String> = cold.messages.iter().map(|m| m.content.clone()).collect();
            assert_eq!(cold_got, want, "cold window from line {line_number}");
            assert!(warm.streaming.is_none(), "no active streaming line");
        }
    }

    #[test]
    fn test_session_resume() {
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        let session_id = "20260503_100000_resume";
        let agent_id = "com.test.resume";

        // Create initial session
        let (session, _config_rx, _state_rx) = ConversationSession::new(
            work_dir,
            session_id,
            SessionConfig {
                agent_id: agent_id.to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            Arc::new(AtomicUsize::new(0)), // unlimited in tests
        )
        .unwrap();
        session.append_message("user", "First message", None);
        std::thread::sleep(std::time::Duration::from_millis(50));

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            session.close().await.unwrap();
        });

        // Resume session
        let (resumed, _config_rx2, _state_rx2) =
            ConversationSession::resume(work_dir, session_id, Arc::new(AtomicUsize::new(0)))
                .unwrap();
        assert_eq!(resumed.session_id(), session_id);
        assert_eq!(resumed.agent_id(), agent_id);

        resumed.append_message("assistant", "Resumed response", None);
        std::thread::sleep(std::time::Duration::from_millis(50));

        rt.block_on(async {
            resumed.close().await.unwrap();
        });

        // Verify file has both messages (ADR-024: no metadata header)
        let file_path = work_dir
            .join("conversations")
            .join(format!("{}.jsonl", session_id));
        let content = std::fs::read_to_string(&file_path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2, "ADR-024: 2 data lines, no metadata header");

        let entry1: ConversationEntry = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(entry1.content, "First message");

        let entry2: ConversationEntry = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(entry2.content, "Resumed response");
    }

    #[test]
    fn test_scan_sessions_includes_corrupted() {
        let temp_dir = TempDir::new().unwrap();
        let conv_dir = temp_dir.path().join("conversations");
        std::fs::create_dir_all(&conv_dir).unwrap();

        // ADR-082 §4 step 3: sessions live in the SQLite meta store.
        // Create a valid session with a meta row.
        let valid_id = "20260503_100000_valid";
        let valid_meta = SessionMeta {
            interveners: Vec::new(),
            aware_users: Vec::new(),
            version: CONVERSATION_FORMAT_VERSION,
            session_id: valid_id.to_string(),
            agent_id: "com.test".to_string(),
            created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            initiator: None,
            visibility: None,
            title: Some("Valid".to_string()),
            workspace_id: None,
            model: None,
            provider: None,
            account_id: None,
            reasoning_effort: None,
            temperature: None,
            context_window: None,
            shell_approval_threshold: None,
            todos: None,
            tool_policy: None,
            message_count: 0,
            last_active_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            tokens: None,
            llm_call_counter: None,
            perf: None,
            model_ratio: None,
            last_compaction_offset: None,
            corrupted: false,
        chat_session_id: None,
        panel_root: None,
            model_usage: None,
            title_source: None,
        };
        write_session_meta(&conv_dir, &valid_meta).unwrap();

        // Create a corrupted session (corrupted flag set).
        let corrupt_id = "20260503_110000_corrupt";
        let corrupt_meta = SessionMeta {
            aware_users: Vec::new(),
            panel_root: None,
            session_id: corrupt_id.to_string(),
            corrupted: true,
            title: None,
            ..valid_meta.clone()
        };
        write_session_meta(&conv_dir, &corrupt_meta).unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let (sessions, _total, _agent_totals) =
            rt.block_on(async { scan_sessions_async(conv_dir, None, None, SessionScope::Unfiltered).await.unwrap() });

        assert_eq!(
            sessions.len(),
            2,
            "Should find both valid and corrupted sessions"
        );

        let valid_session = sessions.iter().find(|s| s.session_id == valid_id).unwrap();
        assert!(!valid_session.corrupted);

        let corrupt_session = sessions
            .iter()
            .find(|s| s.session_id == corrupt_id)
            .unwrap();
        assert!(corrupt_session.corrupted);
        // ADR-024: corrupted sessions report whatever the meta file says;
        // title may be None (no recovery inference from JSONL header).
        assert_eq!(corrupt_session.title, None);
    }

    #[test]
    fn test_session_meta_serde_backward_compatible() {
        // ADR-024: SessionMeta uses `last_active_at` (new field) instead of
        // `updated_at`.  Old fields like `message_count` use `u64` with
        // `#[serde(default)]`.  Verify missing fields deserialize correctly.
        let old_json = r#"{"version":2,"session_id":"test","agent_id":"com.test","created_at":"2026-01-01T00:00:00Z","last_active_at":"2026-01-01T00:00:00Z","message_count":0,"corrupted":false}"#;
        let meta: SessionMeta = serde_json::from_str(old_json).unwrap();
        assert!(!meta.corrupted);
        assert_eq!(meta.session_id, "test");
    }

    // ── ADR-027: SessionTokens accumulation tests ─────────────────

    #[test]
    fn test_accumulate_llm_usage_basic() {
        // Two reliable calls accumulate correctly.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_acc_basic", cfg, 0, committed).unwrap();

            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 1_000,
                completion_tokens: 200,
                ..Default::default()
            }, &ModelUsageAttribution::default());
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 3_500,
                completion_tokens: 450,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            let tokens = session.tokens().expect("tokens should be set");
            assert_eq!(
                tokens.last_input, 3_500,
                "last_input is the most recent raw value"
            );
            assert_eq!(tokens.last_output, 450);
            assert_eq!(tokens.total_input, 4_500);
            assert_eq!(tokens.total_output, 650);
        });
    }

    #[test]
    fn test_bump_llm_call_counter_monotonic_and_persists() {
        // Per-session lifetime LLM-call counter ("Iterations" display):
        // 1-based, monotonic, persisted to meta.json, and a resumed
        // session starts from the persisted value — so the count survives
        // Continue-after-max_iterations and process restarts.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_acc_iter", cfg, 0, committed.clone()).unwrap();

            // None before the first LLM call.
            assert_eq!(session.llm_call_counter(), None);
            // 1-based and monotonic — never reset by Continue.
            assert_eq!(session.bump_llm_call_counter(), 1);
            assert_eq!(session.bump_llm_call_counter(), 2);
            assert_eq!(session.llm_call_counter(), Some(2));

            // Persisted to meta.json on disk.
            let meta = read_session_meta(&dir.join("conversations"), "tok_acc_iter").unwrap();
            assert_eq!(meta.llm_call_counter, Some(2));

            // Resumed session loads the persisted counter and keeps growing.
            session.close().await.unwrap();
            let (resumed, _config_rx, _state_rx) =
                ConversationSession::resume(&dir, "tok_acc_iter", committed).unwrap();
            assert_eq!(resumed.llm_call_counter(), Some(2));
            assert_eq!(resumed.bump_llm_call_counter(), 3);
        });
    }

    #[test]
    fn test_record_llm_round_folds_usage_perf_and_counter_once() {
        // One LLM round = one meta write carrying all three accumulators.
        // A call that measured only TTFT must not dilute the speed mean —
        // each field keeps its own sample count.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "perf_round", cfg, 0, committed.clone()).unwrap();

            assert_eq!(
                session.record_llm_round(
                    &UsageInfo {
                        prompt_tokens: 1_000,
                        completion_tokens: 200,
                        total_tokens: 1_200,
                        ..Default::default()
                    },
                    Some(100.0),
                    Some(300.0),
                    &ModelUsageAttribution::default(),
                ),
                1
            );
            // A TTFT-only round: speed mean stays on its own single sample.
            assert_eq!(
                session.record_llm_round(
                    &UsageInfo {
                        prompt_tokens: 2_500,
                        completion_tokens: 0,
                        total_tokens: 2_500,
                        ..Default::default()
                    },
                    None,
                    Some(140.0),
                    &ModelUsageAttribution::default(),
                ),
                2
            );

            let tokens = session.tokens().expect("tokens recorded");
            assert_eq!(tokens.total_input, 3_500);
            assert_eq!(tokens.total_output, 200);
            let perf = session.perf().expect("perf recorded");
            assert_eq!(perf.avg_tps(), Some(100.0), "TTFT-only round dilutes speed");
            assert_eq!(perf.avg_ttft_ms(), Some(220.0));
            assert_eq!(session.llm_call_counter(), Some(2));

            // A round with no perf observation still counts the call.
            assert_eq!(
                session.record_llm_round(
                    &UsageInfo {
                        prompt_tokens: 0,
                        completion_tokens: 50,
                        total_tokens: 50,
                        ..Default::default()
                    },
                    None,
                    None,
                    &ModelUsageAttribution::default(),
                ),
                3
            );

            session.close().await.unwrap();
            let meta = read_session_meta(&dir.join("conversations"), "perf_round").expect("meta");
            assert_eq!(meta.llm_call_counter, Some(3));
            let disk = meta.perf.expect("perf persisted");
            assert_eq!(disk.tps_samples, 1);
            assert_eq!(disk.ttft_ms_samples, 2);

            let (resumed, _config_rx, _state_rx) =
                ConversationSession::resume(&dir, "perf_round", committed).unwrap();
            let rperf = resumed.perf().expect("perf survives resume");
            assert_eq!(rperf.avg_tps(), Some(100.0));
            assert_eq!(rperf.avg_ttft_ms(), Some(220.0));
            assert_eq!(resumed.llm_call_counter(), Some(3));
        });
    }

    #[test]
    fn test_accumulate_llm_usage_skips_input_when_zero() {
        // Provider fallback (prompt_tokens == 0) must NOT pollute total_input
        // but MUST still record last_input as raw zero (ADR-027 honesty).
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_acc_zero", cfg, 0, committed).unwrap();

            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 1_000,
                completion_tokens: 100,
                ..Default::default()
            }, &ModelUsageAttribution::default());
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 0, // Provider fallback
                completion_tokens: 50,
                ..Default::default()
            }, &ModelUsageAttribution::default());
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 2_000,
                completion_tokens: 80,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            let tokens = session.tokens().expect("tokens should be set");
            assert_eq!(
                tokens.last_input, 2_000,
                "last_input reflects the most recent raw Provider value"
            );
            assert_eq!(
                tokens.total_input, 3_000,
                "total_input skipped the prompt_tokens=0 call (1000 + 2000)"
            );
            assert_eq!(
                tokens.total_output, 230,
                "total_output accumulates every call (100 + 50 + 80)"
            );
        });
    }

    #[test]
    fn test_accumulate_llm_usage_saturating_overflow() {
        // saturating_add guards against pathological Provider counters.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_acc_overflow", cfg, 0, committed).unwrap();

            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: u64::MAX,
                completion_tokens: u64::MAX,
                ..Default::default()
            }, &ModelUsageAttribution::default());
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 1,
                completion_tokens: 1,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            let tokens = session.tokens().expect("tokens should be set");
            assert_eq!(
                tokens.last_input, 1,
                "last_input is the most recent raw value, not the sum"
            );
            assert_eq!(
                tokens.total_input,
                u64::MAX,
                "saturating_add caps total_input at u64::MAX"
            );
            assert_eq!(tokens.total_output, u64::MAX);
        });
    }

    #[test]
    fn test_session_tokens_serde_roundtrip() {
        let t = SessionTokens {
            last_input: 100,
            last_output: 20,
            total_input: 500,
            total_output: 80,
            // ADR-066: cache fields round-trip alongside the legacy 4.
            last_cache_read: 40,
            last_cache_write: 10,
            total_cache_read: 200,
            total_cache_write: 50,
        };
        let json = serde_json::to_string(&t).unwrap();
        let parsed: SessionTokens = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, t);
    }

    /// ADR-066: a v3 meta file written by an older Runtime has no cache
    /// fields.  Deserializing it must succeed with all cache counters at
    /// 0 (matches the "宁可 miss 也不估计" policy — the absence of cache
    /// data is treated as "0 reported", not as a sentinel).
    #[test]
    fn test_session_tokens_serde_backward_compat_without_cache_fields() {
        let legacy_json = r#"{
            "last_input": 100,
            "last_output": 20,
            "total_input": 500,
            "total_output": 80
        }"#;
        let parsed: SessionTokens = serde_json::from_str(legacy_json)
            .expect("old v3 meta without cache fields must still parse");
        assert_eq!(parsed.last_input, 100);
        assert_eq!(parsed.last_output, 20);
        assert_eq!(parsed.total_input, 500);
        assert_eq!(parsed.total_output, 80);
        assert_eq!(parsed.last_cache_read, 0);
        assert_eq!(parsed.last_cache_write, 0);
        assert_eq!(parsed.total_cache_read, 0);
        assert_eq!(parsed.total_cache_write, 0);
    }

    #[test]
    fn test_session_tokens_default_is_all_zero() {
        let t = SessionTokens::default();
        assert_eq!(t.last_input, 0);
        assert_eq!(t.last_output, 0);
        assert_eq!(t.total_input, 0);
        assert_eq!(t.total_output, 0);
        // ADR-066: cache fields are also 0 in a default-constructed
        // SessionTokens (no LLM call recorded yet).
        assert_eq!(t.last_cache_read, 0);
        assert_eq!(t.last_cache_write, 0);
        assert_eq!(t.total_cache_read, 0);
        assert_eq!(t.total_cache_write, 0);
    }

    /// Regression: a compaction summary LLM call must NOT overwrite
    /// `last_input` with the summary's `prompt_tokens`. The summary LLM
    /// was given the full pre-compaction history as input, so its prompt
    /// size is unrepresentative of the post-compaction session state.
    /// Overwriting would inflate the displayed context usage until the
    /// next main-dialog LLM call recalibrates it.
    #[test]
    fn test_accumulate_compaction_usage_preserves_last_input() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_compaction_preserve", cfg, 0, committed)
                    .unwrap();

            // Simulate a previous main-dialog LLM call: 10_000 input, 500 output.
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 10_000,
                completion_tokens: 500,
                ..Default::default()
            }, &ModelUsageAttribution::default());
            let before = session.tokens().expect("tokens should be set");
            assert_eq!(before.last_input, 10_000);
            assert_eq!(before.last_output, 500);
            assert_eq!(before.total_input, 10_000);
            assert_eq!(before.total_output, 500);

            // Simulate the compaction summary LLM call: the summary was
            // generated from the full pre-compaction history, so its
            // prompt_tokens are large (much larger than the post-compaction
            // session state). Its completion_tokens count the summary output.
            let summary_prompt_tokens = 80_000;
            let summary_completion_tokens = 1_200;
            session.accumulate_compaction_usage(&UsageInfo {
                prompt_tokens: summary_prompt_tokens,
                completion_tokens: summary_completion_tokens,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            let after = session.tokens().expect("tokens should be set");
            // last_input / last_output MUST be preserved — the compaction
            // LLM's prompt is not a representative measurement of the
            // current session's input size.
            assert_eq!(
                after.last_input, 10_000,
                "accumulate_compaction_usage must preserve last_input"
            );
            assert_eq!(
                after.last_output, 500,
                "accumulate_compaction_usage must preserve last_output"
            );
            // Cumulative totals MUST still absorb the summary LLM's tokens
            // for billing/metrics parity with main-dialog calls.
            assert_eq!(
                after.total_input,
                10_000 + summary_prompt_tokens,
                "accumulate_compaction_usage must accumulate total_input"
            );
            assert_eq!(
                after.total_output,
                500 + summary_completion_tokens,
                "accumulate_compaction_usage must accumulate total_output"
            );
        });
    }

    /// Regression: `set_history_anchor` must overwrite `last_input` to the
    /// post-compaction history size so `emit_session_state()` reports the
    /// new (smaller) `usage_percent` immediately. `last_output` resets to 0
    /// because no completion event is associated with the compaction event
    /// itself; the summary's completion tokens were already counted into
    /// `total_output` by `accumulate_compaction_usage`.
    #[test]
    fn test_set_history_anchor_overwrites_last_input() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_history_anchor", cfg, 0, committed).unwrap();

            // Pre-anchor state: simulate a previous main-dialog call (last_input
            // = 10_000) followed by a compaction summary call that preserves
            // last_input.
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 10_000,
                completion_tokens: 500,
                ..Default::default()
            }, &ModelUsageAttribution::default());
            session.accumulate_compaction_usage(&UsageInfo {
                prompt_tokens: 80_000,
                completion_tokens: 1_200,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            // Anchor to the post-compaction history size. Typical numbers:
            // pre-compaction history ~80K tokens, summary trims it to ~20K.
            let post_compaction_tokens: u64 = 20_000;
            session.set_history_anchor(post_compaction_tokens);

            let after = session.tokens().expect("tokens should be set");
            assert_eq!(
                after.last_input, post_compaction_tokens,
                "set_history_anchor must overwrite last_input with the post-compaction size"
            );
            assert_eq!(
                after.last_output, 0,
                "set_history_anchor must reset last_output (no completion event)"
            );
            // Cumulative totals must NOT change — anchor only updates the
            // display anchor.
            assert_eq!(after.total_input, 10_000 + 80_000);
            assert_eq!(after.total_output, 500 + 1_200);
        });
    }

    /// Regression: ordering matters — `set_history_anchor` must run AFTER
    /// `accumulate_compaction_usage` so the final `last_input` is the
    /// post-compaction history size (heuristic), not the summary LLM's
    /// pre-compaction prompt size. Simulates the exact ordering in
    /// `AgentLoop::compact_history_if_needed`.
    #[test]
    fn test_compaction_pipeline_ordering() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_compaction_order", cfg, 0, committed).unwrap();

            // 1. Last main-dialog LLM call before compaction.
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 144_000,
                completion_tokens: 600,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            // 2. Compaction summary LLM call (preserves last_input=144_000).
            session.accumulate_compaction_usage(&UsageInfo {
                prompt_tokens: 144_000,
                completion_tokens: 1_500,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            // 3. History replace_middle_with_summary — token_count() drops
            //    to ~20K. Anchor to that.
            session.set_history_anchor(20_000);

            // 4. Next user message → main-dialog LLM call.
            //    This overwrites last_input with the real API value.
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 23_500,
                completion_tokens: 800,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            let final_tokens = session.tokens().expect("tokens should be set");
            assert_eq!(
                final_tokens.last_input, 23_500,
                "final last_input must come from the most recent main-dialog call"
            );
            assert_eq!(final_tokens.last_output, 800);
            // Cumulative totals include all four events.
            assert_eq!(final_tokens.total_input, 144_000 + 144_000 + 23_500);
            assert_eq!(final_tokens.total_output, 600 + 1_500 + 800);
        });
    }

    #[test]
    fn test_model_usage_folds_attribution_and_poisons_cost() {
        // Per-model detail folding mirrors the ADR-027/066 zero-skip gate,
        // attributes by provider|model (missing → "unknown|unknown"), and
        // poisons a bucket's cost on the first priceless contribution.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "mu_fold", cfg, 0, committed.clone()).unwrap();

            // Round 1: attributed, priced call.
            session.record_llm_round(
                &UsageInfo {
                    prompt_tokens: 1_000,
                    completion_tokens: 200,
                    cache_read_tokens: 400,
                    cache_write_tokens: 60,
                    ..Default::default()
                },
                None,
                None,
                &ModelUsageAttribution {
                    provider_id: Some("p1"),
                    model_id: Some("m1"),
                    cost_delta: Some(0.01),
                },
            );
            // Round 2: same bucket, price still known → cost accumulates.
            session.accumulate_llm_usage(
                &UsageInfo {
                    prompt_tokens: 500,
                    completion_tokens: 100,
                    ..Default::default()
                },
                &ModelUsageAttribution {
                    provider_id: Some("p1"),
                    model_id: Some("m1"),
                    cost_delta: Some(0.02),
                },
            );
            // Round 3: provider fallback (prompt = 0) without a price — the
            // zero-skip gate drops input/cache_read, and the missing price
            // poisons the bucket cost (Some(0.03) → None).
            session.accumulate_llm_usage(
                &UsageInfo {
                    prompt_tokens: 0,
                    completion_tokens: 50,
                    cache_read_tokens: 999,
                    ..Default::default()
                },
                &ModelUsageAttribution {
                    provider_id: Some("p1"),
                    model_id: Some("m1"),
                    cost_delta: None,
                },
            );
            // Round 4: unattributed compaction call → "unknown|unknown".
            session.accumulate_compaction_usage(
                &UsageInfo {
                    prompt_tokens: 8_000,
                    completion_tokens: 900,
                    ..Default::default()
                },
                &ModelUsageAttribution::default(),
            );

            let meta = read_session_meta(&dir.join("conversations"), "mu_fold").unwrap();
            let usage = meta.model_usage.expect("detail map persisted");
            let p1m1 = &usage["p1|m1"];
            assert_eq!(p1m1.input, 1_500);
            assert_eq!(p1m1.output, 350);
            assert_eq!(p1m1.cache_read, 400, "round-3 cache_read skipped (prompt=0)");
            assert_eq!(p1m1.cache_write, 60);
            assert_eq!(p1m1.cost, None, "a priceless contribution poisons the bucket cost");
            let unk = &usage["unknown|unknown"];
            assert_eq!(unk.input, 8_000);
            assert_eq!(unk.output, 900);
            assert_eq!(unk.cost, None);

            // Σ detail == tokens totals — the store's diff invariant.
            let t = meta.tokens.expect("totals set");
            assert_eq!(p1m1.input + unk.input, t.total_input);
            assert_eq!(p1m1.output + unk.output, t.total_output);
            assert_eq!(p1m1.cache_read + unk.cache_read, t.total_cache_read);
            assert_eq!(p1m1.cache_write + unk.cache_write, t.total_cache_write);

            // Resume hydrates the map; the next attributed round keeps
            // folding into the existing buckets.
            session.close().await.unwrap();
            let (resumed, _config_rx, _state_rx) =
                ConversationSession::resume(&dir, "mu_fold", committed).unwrap();
            resumed.accumulate_llm_usage(
                &UsageInfo {
                    prompt_tokens: 100,
                    completion_tokens: 10,
                    ..Default::default()
                },
                &ModelUsageAttribution {
                    provider_id: Some("p1"),
                    model_id: Some("m1"),
                    cost_delta: None,
                },
            );
            let after = resumed.build_meta();
            let usage = after.model_usage.expect("map survives resume");
            assert_eq!(usage["p1|m1"].input, 1_600);
            assert_eq!(usage["p1|m1"].cost, None, "poison stays poisoned");
        });
    }

    #[test]
    fn test_estimate_call_cost_requires_prices_and_gates_zero_prompt() {
        let priced = acowork_core::protocol::ModelCostInfo {
            input_per_million: Some(3.0),
            output_per_million: Some(15.0),
        };
        // ADR-027 zero-skip mirror: prompt_tokens == 0 bills no input.
        let cost = estimate_call_cost(
            Some(&priced),
            &UsageInfo { prompt_tokens: 0, completion_tokens: 1_000, ..Default::default() },
        )
        .unwrap();
        assert!((cost - 0.015).abs() < 1e-12);
        let cost = estimate_call_cost(
            Some(&priced),
            &UsageInfo { prompt_tokens: 1_000_000, completion_tokens: 1_000_000, ..Default::default() },
        )
        .unwrap();
        assert!((cost - 18.0).abs() < 1e-12);
        // Half-priced or missing tables fold as "unknown", never 0.
        let half = acowork_core::protocol::ModelCostInfo {
            input_per_million: Some(3.0),
            output_per_million: None,
        };
        assert!(estimate_call_cost(Some(&half), &UsageInfo::default()).is_none());
        assert!(estimate_call_cost(None, &UsageInfo::default()).is_none());
    }

    #[test]
    fn test_session_meta_parses_without_model_usage() {
        // Meta written before the per-model breakdown existed must still
        // deserialize (serde default → None), the same contract as `tokens`.
        let old_json = r#"{"version":3,"session_id":"pre_mu","agent_id":"com.test","created_at":"2026-01-01T00:00:00Z","last_active_at":"2026-01-01T00:00:00Z","message_count":0,"corrupted":false}"#;
        let meta: SessionMeta = serde_json::from_str(old_json).unwrap();
        assert_eq!(meta.model_usage, None);
    }

    #[test]
    fn test_session_meta_tokens_field_default_to_none() {
        // ADR-027: backward compatibility — pre-ADR-027 meta files have no
        // `tokens` field; they should deserialize with `tokens: None`.
        let old_json = r#"{"version":2,"session_id":"pre027","agent_id":"com.test","created_at":"2026-01-01T00:00:00Z","last_active_at":"2026-01-01T00:00:00Z","message_count":0,"corrupted":false}"#;
        let meta: SessionMeta = serde_json::from_str(old_json).unwrap();
        assert_eq!(meta.tokens, None);
    }

    #[test]
    fn test_session_meta_serde_roundtrip() {
        // ADR-024: full round-trip with SessionMeta fields.
        let meta = SessionMeta {
            interveners: Vec::new(),
            aware_users: Vec::new(),
            version: CONVERSATION_FORMAT_VERSION,
            session_id: "roundtrip_test".to_string(),
            agent_id: "com.test".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            initiator: None,
            visibility: None,
            title: Some("Test session".to_string()),
            workspace_id: None,
            model: Some("gpt-4".to_string()),
            provider: Some("openai".to_string()),
            account_id: None,
            reasoning_effort: None,
            temperature: Some(0.7),
            context_window: None,
            shell_approval_threshold: None,
            todos: None,
            tool_policy: None,
            message_count: 5,
            last_active_at: "2026-01-01T00:00:00Z".to_string(),
            tokens: Some(SessionTokens {
                last_input: 45_000,
                last_output: 1_200,
                total_input: 120_000,
                total_output: 3_400,
                last_cache_read: 8_000,
                last_cache_write: 1_500,
                total_cache_read: 22_000,
                total_cache_write: 4_000,
            }),
            llm_call_counter: Some(7),
            perf: Some(SessionPerf {
                tps_sum: 402.5,
                tps_samples: 7,
                ttft_ms_sum: 2170.0,
                ttft_ms_samples: 7,
            }),
            model_ratio: None,
            last_compaction_offset: None,
            corrupted: false,
        chat_session_id: None,
        panel_root: None,
            model_usage: None,
            title_source: None,
        };
        let json = serde_json::to_string(&meta).unwrap();
        let parsed: SessionMeta = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.llm_call_counter, Some(7));
        // The accumulator round-trips as sum + count, and the derived means
        // are what the UI reads.
        assert_eq!(parsed.perf.as_ref().and_then(|p| p.avg_tps()), Some(57.5));
        assert_eq!(
            parsed.perf.as_ref().and_then(|p| p.avg_ttft_ms()),
            Some(310.0)
        );
        assert_eq!(
            parsed.tokens,
            Some(SessionTokens {
                last_input: 45_000,
                last_output: 1_200,
                total_input: 120_000,
                total_output: 3_400,
                last_cache_read: 8_000,
                last_cache_write: 1_500,
                total_cache_read: 22_000,
                total_cache_write: 4_000,
            })
        );
        assert_eq!(parsed.last_compaction_offset, None);
        assert_eq!(parsed.version, CONVERSATION_FORMAT_VERSION);
        assert_eq!(parsed.model.as_deref(), Some("gpt-4"));
    }

    // ── ADR-066: SessionTokens cache accumulation tests ────────────

    /// Two reliable calls accumulate cache_read + cache_write via
    /// saturating_add.  Per-turn (`last_cache_*`) tracks the most
    /// recent call's raw Provider values.
    #[test]
    fn test_accumulate_llm_usage_accumulates_cache_tokens() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_acc_cache_basic", cfg, 0, committed).unwrap();

            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 1_000,
                completion_tokens: 200,
                cache_read_tokens: 400,  // Anthropic-style cache hit
                cache_write_tokens: 200, // Anthropic-style cache write
                ..Default::default()
            }, &ModelUsageAttribution::default());
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 3_500,
                completion_tokens: 450,
                cache_read_tokens: 1_200,
                cache_write_tokens: 0,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            let tokens = session
                .tokens()
                .expect("tokens should be set after 2 calls");
            // Per-turn: most recent raw Provider value.
            assert_eq!(tokens.last_cache_read, 1_200);
            assert_eq!(tokens.last_cache_write, 0);
            // Cumulative: saturating_add.
            assert_eq!(tokens.total_cache_read, 1_600);
            assert_eq!(tokens.total_cache_write, 200);
            // Sanity: in/out unchanged.
            assert_eq!(tokens.total_input, 4_500);
            assert_eq!(tokens.total_output, 650);
        });
    }

    /// Provider-fallback semantics: a zero-input call must NOT add to
    /// `total_cache_read` (the same zero-skip gate as `total_input`),
    /// but `total_cache_write` IS always accumulated — Anthropic cache
    /// writes are real, billable events independent of the regular
    /// input count.
    #[test]
    fn test_accumulate_llm_usage_cache_zero_input_skip() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_acc_cache_zero", cfg, 0, committed).unwrap();

            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 1_000,
                completion_tokens: 100,
                cache_read_tokens: 300,
                cache_write_tokens: 50,
                ..Default::default()
            }, &ModelUsageAttribution::default());
            // Provider fallback: prompt=0, but a (bogus) cache_write
            // is still recorded as-is.
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 0,
                completion_tokens: 50,
                cache_read_tokens: 999, // should be skipped
                cache_write_tokens: 30, // should be added
                ..Default::default()
            }, &ModelUsageAttribution::default());
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 2_000,
                completion_tokens: 80,
                cache_read_tokens: 800,
                cache_write_tokens: 0,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            let tokens = session.tokens().expect("tokens should be set");
            // cache_read: 300 + 800 = 1_100 (999 skipped due to zero-input gate)
            assert_eq!(
                tokens.total_cache_read, 1_100,
                "cache_read follows the same zero-skip gate as total_input"
            );
            // cache_write: 50 + 30 + 0 = 80 (always accumulated)
            assert_eq!(
                tokens.total_cache_write, 80,
                "cache_write is always accumulated regardless of input"
            );
        });
    }

    /// Saturating overflow on cache counters — mirror of the existing
    /// overflow test for in/out.  Near-u64::MAX `cache_write_tokens`
    /// must not panic.
    #[test]
    fn test_accumulate_llm_usage_cache_saturating_overflow() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_acc_cache_overflow", cfg, 0, committed)
                    .unwrap();

            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 1,
                completion_tokens: 0,
                cache_read_tokens: u64::MAX,
                cache_write_tokens: u64::MAX,
                ..Default::default()
            }, &ModelUsageAttribution::default());
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 1,
                completion_tokens: 0,
                cache_read_tokens: 5,
                cache_write_tokens: 7,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            let tokens = session.tokens().expect("tokens should be set");
            assert_eq!(
                tokens.total_cache_read,
                u64::MAX,
                "saturating_add caps total_cache_read at u64::MAX"
            );
            assert_eq!(
                tokens.total_cache_write,
                u64::MAX,
                "saturating_add caps total_cache_write at u64::MAX"
            );
        });
    }

    /// `accumulate_compaction_usage` must NOT pollute the per-turn
    /// `last_cache_*` snapshot — the compaction LLM was given the
    /// full pre-compaction history, so its cache figures are
    /// unrepresentative of the post-compaction state.
    ///
    /// Cumulative `total_cache_*` are still accumulated for parity
    /// with in/out (the tokens really were spent on a meta-call).
    #[test]
    fn test_accumulate_compaction_usage_preserves_last_cache_but_accumulates_total() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_acc_compaction_cache", cfg, 0, committed)
                    .unwrap();

            // Main-dialog LLM call establishes the per-turn baseline.
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 10_000,
                completion_tokens: 500,
                cache_read_tokens: 4_000,
                cache_write_tokens: 800,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            // Compaction LLM call: huge prompt, big cache hit — must NOT
            // overwrite `last_cache_*` (otherwise the next push would
            // show inflated cache numbers until the next main call).
            session.accumulate_compaction_usage(&UsageInfo {
                prompt_tokens: 144_000,
                completion_tokens: 2_000,
                cache_read_tokens: 100_000,
                cache_write_tokens: 0,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            let tokens = session.tokens().expect("tokens should be set");
            // last_cache_* preserved from the pre-compaction call.
            assert_eq!(tokens.last_cache_read, 4_000);
            assert_eq!(tokens.last_cache_write, 800);
            // total_cache_* accumulated.
            assert_eq!(tokens.total_cache_read, 104_000);
            assert_eq!(tokens.total_cache_write, 800);
        });
    }

    /// `set_history_anchor` must NOT reset cumulative cache totals
    /// (they are Provider-reported, not local history estimates), and
    /// must zero `last_cache_*` in lock-step with `last_output = 0`
    /// (there is no fresh per-turn cache breakdown until the next
    /// `accumulate_llm_usage` call).
    #[test]
    fn test_set_history_anchor_preserves_total_cache_zeros_last_cache() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_anchor_cache", cfg, 0, committed).unwrap();

            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 10_000,
                completion_tokens: 500,
                cache_read_tokens: 4_000,
                cache_write_tokens: 800,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            // Anchor to post-compaction history size.
            session.set_history_anchor(3_500);

            let tokens = session.tokens().expect("tokens should be set");
            // total_cache_* preserved.
            assert_eq!(tokens.total_cache_read, 4_000);
            assert_eq!(tokens.total_cache_write, 800);
            // last_cache_* zeroed — there is no "current call" snapshot.
            assert_eq!(tokens.last_cache_read, 0);
            assert_eq!(tokens.last_cache_write, 0);
            // last_input still overwritten by the anchor (existing behavior).
            assert_eq!(tokens.last_input, 3_500);
            assert_eq!(tokens.last_output, 0);
        });
    }

    /// `scan_sessions_async` returns 4-tuple agent totals.  Two sessions
    /// with non-zero cache totals must aggregate correctly into the
    /// `(input, output, cache_read, cache_write)` tuple.  Cache fields
    /// default to 0 in legacy meta files (older Runtime), so old
    /// sessions contribute 0 — not undefined.
    #[test]
    fn test_scan_sessions_async_aggregates_cache_totals() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let conv_dir = temp_dir.path().join("conversations");
            std::fs::create_dir_all(&conv_dir).unwrap();

            let base = SessionMeta {
                interveners: Vec::new(),
                aware_users: Vec::new(),
                version: 3,
                session_id: String::new(),
                agent_id: "com.test".to_string(),
                created_at: "2026-01-01T00:00:00Z".to_string(),
                initiator: None,
                visibility: None,
                title: None,
                workspace_id: None,
                model: None,
                provider: None,
                account_id: None,
                reasoning_effort: None,
                temperature: None,
                context_window: None,
                shell_approval_threshold: None,
                todos: None,
                tool_policy: None,
                message_count: 5,
                last_active_at: "2026-01-02T00:00:00Z".to_string(),
                tokens: None,
                llm_call_counter: None,
            perf: None,
                model_ratio: None,
                last_compaction_offset: None,
                corrupted: false,
            chat_session_id: None,
            panel_root: None,
                model_usage: None,
                title_source: None,
            };

            // Session A: full cache breakdown.
            let meta_a = SessionMeta {
                aware_users: Vec::new(),
                panel_root: None,
                session_id: "scan_cache_a".to_string(),
                tokens: Some(SessionTokens {
                    last_input: 1000,
                    last_output: 200,
                    total_input: 1000,
                    total_output: 200,
                    last_cache_read: 400,
                    last_cache_write: 100,
                    total_cache_read: 400,
                    total_cache_write: 100,
                }),
                ..base.clone()
            };
            write_session_meta(&conv_dir, &meta_a).unwrap();

            // Session B: legacy meta (cache fields default to 0).
            let meta_b = SessionMeta {
                aware_users: Vec::new(),
                panel_root: None,
                session_id: "scan_cache_b".to_string(),
                created_at: "2026-01-03T00:00:00Z".to_string(),
                last_active_at: "2026-01-04T00:00:00Z".to_string(),
                tool_policy: None,
                message_count: 3,
                tokens: Some(SessionTokens {
                    last_input: 500,
                    last_output: 100,
                    total_input: 500,
                    total_output: 100,
                    last_cache_read: 0,
                    last_cache_write: 0,
                    total_cache_read: 0,
                    total_cache_write: 0,
                }),
                ..base.clone()
            };
            write_session_meta(&conv_dir, &meta_b).unwrap();

            let join = scan_sessions_async(conv_dir, None, None, SessionScope::Unfiltered);
            let (sessions, _total, (agent_in, agent_out, agent_cr, agent_cw)) = join.await.unwrap();

            assert_eq!(sessions.len(), 2);
            assert_eq!(
                agent_in, 1500,
                "total_input aggregated across both sessions"
            );
            assert_eq!(agent_out, 300, "total_output aggregated");
            assert_eq!(
                agent_cr, 400,
                "total_cache_read aggregated; legacy session contributes 0"
            );
            assert_eq!(
                agent_cw, 100,
                "total_cache_write aggregated; legacy session contributes 0"
            );
        });
    }

    #[test]
    fn test_session_meta_fields_default_to_none() {
        // ADR-024: old JSON without optional fields defaults correctly.
        let old_json = r#"{"version":2,"session_id":"old","agent_id":"com.test","created_at":"2026-01-01T00:00:00Z","last_active_at":"2026-01-01T00:00:00Z","message_count":0,"corrupted":false}"#;
        let meta: SessionMeta = serde_json::from_str(old_json).unwrap();
        assert_eq!(
            meta.tokens, None,
            "old JSON without tokens field should default to None"
        );
        assert_eq!(meta.model, None);
        assert_eq!(meta.provider, None);
        assert_eq!(
            meta.todos, None,
            "pre-ADR-060 JSON without todos field should default to None"
        );
    }

    #[test]
    fn test_todos_persist_across_resume() {
        // ADR-060 §6.1: the todo snapshot survives a session restart —
        // `set_todos` writes meta immediately (metadata-mutation policy,
        // no cooldown swallow even right after `new`), and `resume`
        // hydrates it back into the session.
        let temp_dir = TempDir::new().unwrap();
        let sid = "20260503_090000_todos";
        let committed = Arc::new(AtomicUsize::new(0));

        let (session, _cfg_rx, _state_rx) = ConversationSession::new(
            temp_dir.path(),
            sid,
            SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            committed,
        )
        .unwrap();

        let items = vec![
            TodoItem {
                id: "t1".to_string(),
                content: "First task".to_string(),
                status: crate::middleware::domain::agent::session_state::TodoStatus::InProgress,
            },
            TodoItem {
                id: "t2".to_string(),
                content: "Second task".to_string(),
                status: crate::middleware::domain::agent::session_state::TodoStatus::Pending,
            },
        ];
        session.set_todos(&items);

        // Restart: a fresh session resumes from the persisted meta file.
        let (resumed, _cfg_rx, _state_rx) =
            ConversationSession::resume(temp_dir.path(), sid, Arc::new(AtomicUsize::new(0)))
                .unwrap();
        assert_eq!(
            resumed.todos(),
            Some(items),
            "todos must be restored from meta after session restart"
        );

        // Clearing the list also persists: an emptied todo list resumes as None.
        resumed.set_todos(&[]);
        let (resumed2, _cfg_rx, _state_rx) =
            ConversationSession::resume(temp_dir.path(), sid, Arc::new(AtomicUsize::new(0)))
                .unwrap();
        assert_eq!(
            resumed2.todos(),
            None,
            "emptied todo list must persist as None"
        );
    }

    /// Per-session tool narrowing survives a restart, and clearing it
    /// returns the session to "inherit the agent layer" rather than leaving
    /// an empty override behind. The second half is the one that matters:
    /// `write_meta` persists the whole row from in-memory state, so a field
    /// the session does not carry would be erased by the next unrelated meta
    /// write — this asserts it is carried.
    #[test]
    fn test_tool_policy_persists_across_resume() {
        use acowork_core::session_meta::SessionToolPolicy;

        let temp_dir = TempDir::new().unwrap();
        let sid = "20260503_090000_tool_policy";
        let committed = Arc::new(AtomicUsize::new(0));

        let (session, _cfg_rx, _state_rx) = ConversationSession::new(
            temp_dir.path(),
            sid,
            SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            committed,
        )
        .unwrap();

        // A fresh session inherits the agent layer.
        assert_eq!(session.tool_policy(), None);

        let mut policy = SessionToolPolicy::default();
        policy.disabled_builtin_tools.insert("web_fetch".to_string());
        policy.disabled_mcp_servers.insert("playwright".to_string());
        policy
            .disabled_mcp_tools
            .entry("pm".to_string())
            .or_default()
            .insert("pm_submit_task".to_string());
        session.set_tool_policy(Some(policy.clone()));

        let (resumed, _cfg_rx, _state_rx) =
            ConversationSession::resume(temp_dir.path(), sid, Arc::new(AtomicUsize::new(0)))
                .unwrap();
        assert_eq!(
            resumed.tool_policy(),
            Some(policy),
            "tool policy must be restored from meta after session restart"
        );

        // An unrelated meta write must not drop the override.
        resumed.set_user_title("renamed");
        let (resumed_after_title, _cfg_rx, _state_rx) =
            ConversationSession::resume(temp_dir.path(), sid, Arc::new(AtomicUsize::new(0)))
                .unwrap();
        assert!(
            resumed_after_title.tool_policy().is_some(),
            "a title write must not erase the tool policy"
        );

        // Clearing persists as None (= inherit), and an all-empty policy is
        // normalised to the same state.
        resumed_after_title.set_tool_policy(Some(SessionToolPolicy::default()));
        let (cleared, _cfg_rx, _state_rx) =
            ConversationSession::resume(temp_dir.path(), sid, Arc::new(AtomicUsize::new(0)))
                .unwrap();
        assert_eq!(
            cleared.tool_policy(),
            None,
            "an empty policy must persist as None (inherit the agent layer)"
        );
    }

    /// M2: "a human rename wins" is a **persisted fact**, not a timing
    /// convention.
    ///
    /// Gating the automatic title path on "does a title exist" only holds
    /// inside one process lifetime: after a restart the resume path seeds the
    /// title from `SessionMeta` and the next turn spawns the title task again.
    /// `title_source` is what tells that task the field belongs to a human, so
    /// it has to come back from disk — an in-memory flag would be forgotten by
    /// exactly the event (restart) it is supposed to survive.
    #[test]
    fn a_user_rename_outlives_a_restart_and_closes_the_automatic_path() {
        let temp_dir = TempDir::new().unwrap();
        let sid = "20261124_104538_2cf37c";
        let cfg = || SessionConfig {
            agent_id: "com.test".to_string(),
            workspace_id: None,
            model: None,
            provider: None,
        };

        let (session, _cfg_rx, _state_rx) = ConversationSession::new(
            temp_dir.path(),
            sid,
            cfg(),
            0,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();
        // The automatic path titles the session once, from its first turn.
        assert!(session.set_generated_title("第一条消息"));
        assert_eq!(
            session.title_source(),
            TitleSource::Generated
        );
        // A human renames it.
        assert!(session.set_user_title("分支出重构"));
        drop(session);

        // Restart: everything the rule needs must come back from disk.
        let (resumed, _cfg_rx, _state_rx) =
            ConversationSession::resume(temp_dir.path(), sid, Arc::new(AtomicUsize::new(0)))
                .unwrap();
        assert_eq!(resumed.title().as_deref(), Some("分支出重构"));
        assert_eq!(
            resumed.title_source(),
            TitleSource::User
        );
        assert!(
            !resumed.set_generated_title("迟到的自动标题"),
            "the automatic path is closed to a renamed session for good"
        );
        assert_eq!(resumed.title().as_deref(), Some("分支出重构"));

        // The other side of the same rule: a session that was never titled can
        // still be titled after a restart — the gate must not freeze the
        // automatic path for everyone.
        let sid2 = "20261124_110000_aaaaaa";
        let (untitled, _cfg_rx, _state_rx) = ConversationSession::new(
            temp_dir.path(),
            sid2,
            cfg(),
            0,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();
        assert_eq!(untitled.title(), None);
        drop(untitled);
        let (resumed_untitled, _cfg_rx, _state_rx) =
            ConversationSession::resume(temp_dir.path(), sid2, Arc::new(AtomicUsize::new(0)))
                .unwrap();
        assert!(
            resumed_untitled.set_generated_title("重启后生成"),
            "an untitled session is still the automatic path's to name"
        );
        assert_eq!(
            resumed_untitled.title_source(),
            TitleSource::Generated
        );
    }

    // ── raw-entry pagination tests ───────────────────────────────
    //
    // Both `offset` and `limit` are in raw-entry units (one JSONL line
    // each).  Display-group collapsing (think + tool_call + tool_result
    // → 1 chip) is a **frontend UI abstraction** and is not tested
    // here.  See `displayMessages` in `ChatPanel.tsx`.

    /// Helper: write a JSONL file with entries (ADR-024: no metadata header).
    fn write_test_jsonl(dir: &TempDir, session_id: &str, entries: &[ConversationEntry]) -> PathBuf {
        let conv_dir = dir.path().join("conversations");
        std::fs::create_dir_all(&conv_dir).unwrap();
        let file_path = conv_dir.join(format!("{}.jsonl", session_id));
        let mut file = std::fs::File::create(&file_path).unwrap();
        // ADR-024: no metadata header — entries start at line 0.
        for e in entries {
            serde_json::to_writer(&mut file, e).unwrap();
            writeln!(file).unwrap();
        }
        file_path
    }

    fn make_entry(id: &str, role: &str, content: &str) -> ConversationEntry {
        ConversationEntry {
            id: id.to_string(),
            ts: chrono::Utc::now().to_rfc3339(),
            role: role.to_string(),
            content: content.to_string(),
            metadata: None,
            kind: None,
        }
    }

    #[test]
    fn read_first_user_message_skips_non_user_and_internal_rows() {
        // Title generation must describe the FIRST real user turn: session-init
        // system rows and internal runtime nudges are not user input.
        let dir = TempDir::new().unwrap();
        let mut nudge = make_entry("nudge", "user", "budget nudge");
        nudge.metadata = Some(serde_json::json!({ "internal": true }));
        let entries = vec![
            make_entry("sys", "system", "session init"),
            nudge,
            make_entry("u1", "user", "第一条用户消息"),
            make_entry("a1", "assistant", "reply"),
            make_entry("u2", "user", "第二条用户消息"),
        ];
        let path = write_test_jsonl(&dir, "first-user", &entries);

        assert_eq!(
            read_first_user_message(&path).as_deref(),
            Some("第一条用户消息"),
            "must return the first real user row, not the internal nudge"
        );
    }

    #[test]
    fn the_title_seed_prefers_the_human_display_over_the_envelope() {
        // An agent-origin first turn: the row body is the machine envelope, and
        // `metadata.intent.summary` is the sentence the Chat block already shows.
        // Titling the session from the envelope made an exec tab read
        // `[intent:2f3c…:analyze] …`.
        let dir = TempDir::new().unwrap();
        let mut agent_turn = make_entry("u1", "user", "[intent:inst-a:analyze] {\"title\":\"x\"}");
        agent_turn.metadata = Some(serde_json::json!({
            "round_id": "r:u1",
            "intent": { "origin": "request", "action": "analyze", "summary": "审计 usecase 分层", "body": "…" }
        }));
        let entries = vec![
            make_entry("sys", "system", "session init"),
            agent_turn,
            make_entry("a1", "assistant", "reply"),
        ];
        let path = write_test_jsonl(&dir, "title-seed", &entries);
        let turn = read_first_user_turn(&path).expect("first user turn");
        assert_eq!(turn.display_summary.as_deref(), Some("审计 usecase 分层"));
        assert_eq!(turn.title_seed(), Some("审计 usecase 分层"));
        // The envelope is still there — the model's copy, not the title's.
        assert!(turn.body.starts_with("[intent:inst-a:analyze]"));

        // A human first turn has no display projection: the title falls back to
        // the row body, i.e. exactly today's behaviour.
        let human = vec![make_entry("u1", "user", "修复分页")];
        let path = write_test_jsonl(&dir, "title-seed-human", &human);
        let turn = read_first_user_turn(&path).expect("first user turn");
        assert_eq!(turn.display_summary, None);
        assert_eq!(turn.title_seed(), Some("修复分页"));
    }

    #[test]
    fn a_first_turn_with_nothing_to_name_has_no_title_seed() {
        // A session opened by uploading files without typing: the body holds
        // attachment context, not words. The caller falls back to the current
        // message rather than titling the tab with whitespace.
        let dir = TempDir::new().unwrap();
        let mut blank = make_entry("u1", "user", "  
 ");
        blank.metadata = Some(serde_json::json!({
            "intent": { "origin": "request", "action": "analyze", "summary": " ", "body": "
" }
        }));
        let path = write_test_jsonl(&dir, "title-seed-blank", &[blank]);
        let turn = read_first_user_turn(&path).expect("first user turn");
        assert_eq!(turn.display_summary, None, "whitespace is not a projection");
        assert_eq!(turn.title_seed(), None);
    }

    #[test]
    fn read_first_user_message_returns_none_without_a_user_row() {
        let dir = TempDir::new().unwrap();
        let path = write_test_jsonl(&dir, "no-user", &[make_entry("a1", "assistant", "reply")]);
        assert_eq!(read_first_user_message(&path), None);

        // A missing file (brand-new session) is a clean `None`, not an error.
        assert_eq!(
            read_first_user_message(&dir.path().join("conversations").join("missing.jsonl")),
            None
        );
    }

    #[test]
    fn is_internal_only_for_internal_marker() {
        let mut e = make_entry("1", "user", "hello");
        assert!(!e.is_internal(), "no metadata → not internal");

        e.metadata = Some(serde_json::json!({ "tool_name": "echo" }));
        assert!(!e.is_internal(), "unrelated metadata → not internal");

        e.metadata = Some(serde_json::json!({ "internal": false }));
        assert!(!e.is_internal(), "explicit false → not internal");

        e.metadata = Some(serde_json::json!({ "internal": true }));
        assert!(e.is_internal(), "internal:true → internal");

        // The marker is the exact shape `append_internal_message` writes.
        assert_eq!(META_KEY_INTERNAL, "internal");
        let mut meta = serde_json::Map::new();
        meta.insert(META_KEY_INTERNAL.to_string(), serde_json::Value::Bool(true));
        e.metadata = Some(serde_json::Value::Object(meta));
        assert!(e.is_internal());
    }

    #[test]
    fn raw_limit_returns_first_n_raw_entries() {
        // 10 raw entries; limit=3 → first 3 entries (chronological order).
        // ADR-050: forward semantics — offset=0 anchors at the OLDEST end.
        let dir = TempDir::new().unwrap();
        let entries: Vec<ConversationEntry> = (1..=10)
            .map(|i| {
                make_entry(
                    &i.to_string(),
                    if i % 2 == 0 { "assistant" } else { "user" },
                    &format!("m{}", i),
                )
            })
            .collect();
        let path = write_test_jsonl(&dir, "sess-raw-limit", &entries);

        let page = read_messages_paginated(&path, 0, 3, false).unwrap();
        assert_eq!(page.messages.len(), 3);
        assert_eq!(page.total, 10);
        assert_eq!(page.messages[0].content, "m1");
        assert_eq!(page.messages[1].content, "m2");
        assert_eq!(page.messages[2].content, "m3");
    }

    #[test]
    fn raw_from_tail_returns_last_n_raw_entries() {
        // 10 raw entries; from_tail=true, limit=3 → last 3 entries.
        let dir = TempDir::new().unwrap();
        let entries: Vec<ConversationEntry> = (1..=10)
            .map(|i| {
                make_entry(
                    &i.to_string(),
                    if i % 2 == 0 { "assistant" } else { "user" },
                    &format!("m{}", i),
                )
            })
            .collect();
        let path = write_test_jsonl(&dir, "sess-raw-tail", &entries);

        let page = read_messages_paginated(&path, 0, 3, true).unwrap();
        assert_eq!(page.messages.len(), 3);
        assert_eq!(page.total, 10);
        // from_tail returns the last 3 entries: m8, m9, m10.
        assert_eq!(page.offset, 7, "tail offset = total - limit");
        assert_eq!(page.messages[0].content, "m8");
        assert_eq!(page.messages[1].content, "m9");
        assert_eq!(page.messages[2].content, "m10");
    }

    #[test]
    fn raw_offset_pagination_arithmetic() {
        // ADR-050: forward semantics — page_n = read(offset = n * limit, limit)
        // returns entries [n*limit, (n+1)*limit).  Every page exposes
        // exactly `limit` raw entries (no group boundary alignment), and
        // the union of all pages covers the whole file.
        let dir = TempDir::new().unwrap();
        let entries: Vec<ConversationEntry> = (1..=12)
            .map(|i| make_entry(&i.to_string(), "user", &format!("e{}", i)))
            .collect();
        let path = write_test_jsonl(&dir, "sess-paginate", &entries);

        let p0 = read_messages_paginated(&path, 0, 5, false).unwrap();
        assert_eq!(p0.messages.len(), 5);
        assert_eq!(p0.messages.first().unwrap().content, "e1");
        assert_eq!(p0.messages.last().unwrap().content, "e5");

        let p1 = read_messages_paginated(&path, 5, 5, false).unwrap();
        assert_eq!(p1.messages.len(), 5);
        assert_eq!(p1.messages.first().unwrap().content, "e6");
        assert_eq!(p1.messages.last().unwrap().content, "e10");

        let p2 = read_messages_paginated(&path, 10, 5, false).unwrap();
        assert_eq!(p2.messages.len(), 2, "tail page only has 2 entries left");
        assert_eq!(p2.messages.first().unwrap().content, "e11");
        assert_eq!(p2.messages.last().unwrap().content, "e12");

        // Union of pages = whole file. Sort with a numeric-aware comparator
        // so the assertion reads the natural order (`e1..e12`), not the
        // lexicographic order (`e1, e10, e11, e12, e2, ...`).
        let mut all: Vec<&str> = p0
            .messages
            .iter()
            .chain(&p1.messages)
            .chain(&p2.messages)
            .map(|e| e.content.as_str())
            .collect();
        all.sort_by_key(|s| s.trim_start_matches('e').parse::<u32>().unwrap());
        let expected: Vec<String> = (1..=12).map(|i| format!("e{}", i)).collect();
        assert_eq!(all, expected.iter().map(|s| s.as_str()).collect::<Vec<_>>());
    }

    #[test]
    fn raw_offset_past_total_returns_empty() {
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "u1"),
            make_entry("2", "assistant", "a1"),
        ];
        let path = write_test_jsonl(&dir, "sess-empty-page", &entries);

        let page = read_messages_paginated(&path, 100, 5, false).unwrap();
        assert_eq!(page.messages.len(), 0);
        assert_eq!(page.total, 2);
        assert_eq!(page.limit, 0);
    }

    #[test]
    fn raw_limit_exceeds_total_returns_all() {
        // limit=50 on a 4-entry file must return all 4 entries —
        // the frontend default of 50 should always comfortably cover
        // any new session.
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "u1"),
            make_entry("2", "assistant", "a1"),
            make_entry("3", "user", "u2"),
            make_entry("4", "assistant", "a2"),
        ];
        let path = write_test_jsonl(&dir, "sess-under-limit", &entries);

        let page = read_messages_paginated(&path, 0, 50, false).unwrap();
        assert_eq!(page.messages.len(), 4);
        assert_eq!(page.total, 4);
        assert_eq!(page.limit, 4);
    }

    #[test]
    fn raw_pagination_does_not_hide_user_messages_in_tool_heavy_session() {
        // Regression: with `limit=50` raw entries (frontend default),
        // a session of 1 user + 60 tool rows + 1 assistant = 62 raw
        // entries must surface the user message (which lives at idx 0,
        // well within the default page).  We verify two regimes:
        //   (a) Forward offset=0, limit=50: returns the FIRST 50 entries
        //       (idx 0..50) — user message MUST be in there.
        //   (b) Forward offset=50, limit=50: returns entries [50..62) —
        //       idx 50..61 (the tail 12 entries), user message MUST NOT.
        let dir = TempDir::new().unwrap();
        let mut entries = vec![make_entry("1", "user", "user-msg")];
        for i in 0..20 {
            entries.push(make_entry(
                &format!("t{}", i * 3 + 2),
                "thought",
                &format!("think-{}", i),
            ));
            entries.push(make_entry(
                &format!("c{}", i * 3 + 3),
                "tool_call",
                &format!("call-{}", i),
            ));
            entries.push(make_entry(
                &format!("r{}", i * 3 + 4),
                "tool_result",
                &format!("result-{}", i),
            ));
        }
        entries.push(make_entry("last", "assistant", "final-reply"));
        assert_eq!(entries.len(), 62);
        let path = write_test_jsonl(&dir, "sess-tool-heavy", &entries);

        // Page 1: first 50 raw entries (idx 0..50).  Includes user-msg.
        let page1 = read_messages_paginated(&path, 0, 50, false).unwrap();
        assert_eq!(page1.messages.len(), 50);
        assert_eq!(page1.total, 62);
        assert!(
            page1
                .messages
                .iter()
                .any(|m| m.role == "user" && m.content == "user-msg"),
            "page 1 (offset=0, limit=50) MUST include the user message at idx 0"
        );

        // Page 2: forward offset=50 → entries [50..62), idx 50..61 (12 entries).
        let page2 = read_messages_paginated(&path, 50, 50, false).unwrap();
        assert_eq!(page2.messages.len(), 12);
        assert!(
            !page2.messages.iter().any(|m| m.content == "user-msg"),
            "page 2 (idx 50..62) must NOT include the user message (it's at idx 0)"
        );
        // The last entry of the tail is the final assistant reply.
        assert_eq!(
            page2.messages.last().unwrap().content,
            "final-reply",
            "page 2 ends on the final assistant reply"
        );
    }

    fn make_compaction_entry(id: &str, summary: &str) -> ConversationEntry {
        ConversationEntry {
            id: id.to_string(),
            ts: chrono::Utc::now().to_rfc3339(),
            role: "system".to_string(),
            content: summary.to_string(),
            metadata: Some(serde_json::json!({
                "compacted_from_id": "first-id",
                "compacted_to_id": "last-id",
                "level": 1,
                "model": "test-model",
                "before_tokens": 1000u64,
                "after_tokens": 200u64,
            })),
            kind: Some(ENTRY_KIND_COMPACTION.to_string()),
        }
    }

    #[test]
    fn pagination_shows_full_history_with_compaction() {
        // 4 pre-compaction entries + compaction marker + 2 post-compaction entries.
        // Display path must show ALL entries — compaction boundary is only
        // enforced on the context path (restorer), not the display path.
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "old-u1"),
            make_entry("2", "assistant", "old-a1"),
            make_entry("3", "user", "old-u2"),
            make_entry("4", "assistant", "old-a2"),
            make_compaction_entry("5", "<summary>compacted old-u1..old-a2</summary>"),
            make_entry("6", "user", "new-u3"),
            make_entry("7", "assistant", "new-a3"),
        ];
        let path = write_test_jsonl(&dir, "sess-compaction", &entries);

        // limit large enough to span the entire file in raw entries
        let page = read_messages_paginated(&path, 0, 50, false).unwrap();
        // Expect: all 7 entries (4 pre-compaction + compaction + 2 post-compaction)
        assert_eq!(
            page.messages.len(),
            7,
            "display path must show full history"
        );
        assert_eq!(page.total, 7);

        // Pre-compaction content must appear.
        assert!(
            page.messages.iter().any(|m| m.content == "old-u1"),
            "pre-compaction history must be visible in display path"
        );

        // Compaction marker must appear at the correct position (index 4).
        assert_eq!(
            page.messages[4].kind.as_deref(),
            Some(ENTRY_KIND_COMPACTION),
            "compaction marker must be at index 4"
        );

        // Post-compaction content must appear.
        assert_eq!(page.messages[5].content, "new-u3");
        assert_eq!(page.messages[6].content, "new-a3");
    }

    #[test]
    fn pagination_cursor_walks_forward_through_compaction_boundary() {
        // ADR-050 forward semantics: pagination cursor walks from the
        // oldest end forward (`offset += limit`).  Tight limit so the first
        // page does NOT include the tail of the conversation; the second
        // page (offset=2, limit=50) covers the remaining 5 entries,
        // crossing the compaction boundary.
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "old-u1"),
            make_entry("2", "assistant", "old-a1"),
            make_compaction_entry("3", "<summary>...</summary>"),
            make_entry("4", "user", "new-u2"),
            make_entry("5", "assistant", "new-a2"),
            make_entry("6", "user", "new-u3"),
            make_entry("7", "assistant", "new-a3"),
        ];
        let path = write_test_jsonl(&dir, "sess-cap-boundary", &entries);

        // Page 1: oldest 2 raw entries (old-u1, old-a1).
        let page1 = read_messages_paginated(&path, 0, 2, false).unwrap();
        assert_eq!(page1.messages.len(), 2);
        assert_eq!(page1.messages[0].content, "old-u1");
        assert_eq!(page1.messages[1].content, "old-a1");

        // Page 2: forward offset=2 → entries [2..7) = 5 entries (compaction,
        // new-u2..new-a3), crossing the compaction boundary.
        let page2 = read_messages_paginated(&path, 2, 50, false).unwrap();
        assert_eq!(page2.messages.len(), 5, "5 entries after the first 2");
        assert!(
            page2
                .messages
                .iter()
                .any(|m| m.kind.as_deref() == Some(ENTRY_KIND_COMPACTION)),
            "page 2 must include the compaction marker"
        );
        assert!(
            page2.messages.iter().any(|m| m.content.starts_with("new-")),
            "page 2 must include post-compaction history"
        );
        // page2 covers everything from idx 2 to the end: union with page1
        // = the whole file.
        assert_eq!(page2.total, 7);
        assert_eq!(page2.offset + page2.limit as u64, page2.total);
    }

    #[test]
    fn forward_pagination_with_stale_cursor() {
        // Forward pagination with a stale cursor pointing at offset 0
        // (below the data section start). The cursor is clamped to 0,
        // and all entries including pre-compaction history are returned.
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "old-u1"),
            make_entry("2", "assistant", "old-a1"),
            make_compaction_entry("3", "<summary>...</summary>"),
            make_entry("4", "user", "new-u2"),
            make_entry("5", "assistant", "new-a2"),
        ];
        let path = write_test_jsonl(&dir, "sess-forward-clamp", &entries);

        // offset=0 anchors at the OLDEST entry (clamped).
        let page = read_messages_paginated(&path, 0, 50, false).unwrap();
        // Expect: all 5 entries (old-u1, old-a1, compaction, new-u2, new-a2)
        assert_eq!(
            page.messages.len(),
            5,
            "forward pagination must show full history"
        );
        assert!(
            page.messages
                .iter()
                .any(|m| m.kind.as_deref() == Some(ENTRY_KIND_COMPACTION)),
            "compaction marker must appear"
        );
        assert!(
            page.messages.iter().any(|m| m.content.starts_with("old-")),
            "pre-compaction history must be visible in forward pagination"
        );
    }

    #[test]
    fn pagination_without_compaction_is_unchanged() {
        // Regression: existing behavior (no compaction in file) must be preserved.
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "u1"),
            make_entry("2", "assistant", "a1"),
            make_entry("3", "user", "u2"),
            make_entry("4", "assistant", "a2"),
        ];
        let path = write_test_jsonl(&dir, "sess-no-compaction", &entries);

        let page = read_messages_paginated(&path, 0, 50, false).unwrap();
        assert_eq!(page.messages.len(), 4);
        assert_eq!(page.total, 4);
    }

    /// Build a StreamingStateMap with a single streaming line for `session_id`.
    fn make_streaming_map(
        session_id: &str,
        line_number: usize,
        role: &str,
        content: &str,
    ) -> StreamingStateMap {
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));
        map.write().unwrap().insert(
            session_id.to_string(),
            StreamingLine {
                line_number,
                role: role.to_string(),
                message_id: uuid::Uuid::new_v4().to_string(),
                accumulated_content: content.to_string(),
                started_at: chrono::Utc::now().to_rfc3339(),
                started_at_ms: chrono::Utc::now().timestamp_millis(),
                interleaved: None,
            },
        );
        map
    }

    /// ADR-022: streaming delta uses the requested `line_char_offset` when the
    /// frontend is already caught up to this streaming line's `line_number`.
    #[test]
    fn test_read_since_streaming_same_line_uses_offset() {
        let dir = TempDir::new().unwrap();
        let entries = vec![make_entry("1", "user", "hi")];
        let path = write_test_jsonl(&dir, "sess-same-line", &entries);
        // ADR-024: no metadata header — line 0 = user. total_lines = 1.
        // Streaming line will become line 1. Frontend already saw line 1 chars 0..3.
        let map = make_streaming_map("sess-same-line", 1, "assistant", "hello world");

        // Frontend line_number=1 (caught up), offset=3 → expect "lo world".
        let result = read_messages_since(&path, 1, 3, &map, "sess-same-line", 0).unwrap();
        let streaming = result.streaming.expect("streaming line expected");
        assert_eq!(streaming.line, 1);
        assert_eq!(streaming.content, "lo world");
        assert_eq!(streaming.char_offset, "hello world".chars().count());
    }

    /// ADR-022 regression: when a role transition flushed the previous
    /// streaming line to JSONL and started a NEW streaming line at a higher
    /// line_number, the frontend's stale `line_char_offset` (from the old
    /// line) must NOT be applied to the new line — otherwise the opening
    /// characters of the new line are silently dropped.
    #[test]
    fn test_read_since_streaming_new_line_ignores_stale_offset() {
        let dir = TempDir::new().unwrap();
        // ADR-024: line 0 = user, line 1 = assistant. Frontend last saw up to line 1.
        let entries = vec![
            make_entry("1", "user", "hi"),
            make_entry("2", "assistant", "previous assistant text"),
        ];
        let path = write_test_jsonl(&dir, "sess-new-line", &entries);
        // New streaming line is a thought that will become line 2.
        let map = make_streaming_map("sess-new-line", 2, "thought", "reasoning...");

        // Frontend sends line_number=1 (has NOT yet seen line 2) with a stale
        // offset of 10 that belonged to the old assistant line. The new thought
        // line must be returned in full, not skipped by 10 chars.
        let result = read_messages_since(&path, 1, 10, &map, "sess-new-line", 0).unwrap();
        let streaming = result.streaming.expect("streaming line expected");
        assert_eq!(streaming.line, 2);
        assert_eq!(
            streaming.content, "reasoning...",
            "stale offset from a flushed line must not truncate the new streaming line"
        );
        assert_eq!(streaming.char_offset, "reasoning...".chars().count());
    }

    /// ADR-022 regression: when the frontend's `line_number` matches the
    /// streaming line's `line_number` but `line_char_offset` exceeds the
    /// current content length (stale offset from a previous, longer streaming
    /// line that was flushed), the offset must be reset to 0 — not clamped
    /// to `current_len` (which would return an empty delta and lose content).
    #[test]
    fn test_read_since_streaming_stale_offset_exceeds_content() {
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "hi"),
            make_entry("2", "assistant", "previous long assistant text"),
        ];
        let path = write_test_jsonl(&dir, "sess-stale-exceeds", &entries);
        // ADR-024: line 0 = user, line 1 = assistant. Streaming line = 2.
        let map = make_streaming_map("sess-stale-exceeds", 2, "assistant", "Hello");

        // Frontend sends line_number=2 (matches streaming line) with a stale
        // offset of 100 that belonged to the previous (longer) assistant line.
        let result = read_messages_since(&path, 2, 100, &map, "sess-stale-exceeds", 0).unwrap();
        let streaming = result.streaming.expect("streaming line expected");
        assert_eq!(streaming.line, 2);
        assert_eq!(
            streaming.content, "Hello",
            "stale offset exceeding current content length must return full content"
        );
        assert_eq!(streaming.char_offset, "Hello".chars().count());
    }

    // ── read_messages_since_cursor tests (ADR-025) ──────────────────

    #[test]
    fn test_cursor_basic_no_streaming() {
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "hello"),
            make_entry("2", "assistant", "world"),
            make_entry("3", "user", "again"),
        ];
        let path = write_test_jsonl(&dir, "sess-cursor-basic", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        // Cursor at 0, limit 50 → all 3 messages, has_more=false
        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 0,
                char_offset: 0,
            },
            50,
            &map,
            "sess-cursor-basic",
            0,
        )
        .unwrap();
        assert_eq!(result.messages.len(), 3);
        assert!(!result.has_more);
        assert_eq!(result.new_cursor.line_number, 3);
        assert_eq!(result.new_cursor.char_offset, 0);
        assert!(result.streaming.is_none());
    }

    #[test]
    fn test_cursor_batch_limit() {
        let dir = TempDir::new().unwrap();
        let entries: Vec<ConversationEntry> = (0..10)
            .map(|i| make_entry(&format!("m{}", i), "user", &format!("msg{}", i)))
            .collect();
        let path = write_test_jsonl(&dir, "sess-cursor-batch", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        // Cursor at 0, limit 3 → first 3 messages, has_more=true
        let r1 = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 0,
                char_offset: 0,
            },
            3,
            &map,
            "sess-cursor-batch",
            0,
        )
        .unwrap();
        assert_eq!(r1.messages.len(), 3);
        assert!(r1.has_more);
        assert_eq!(r1.new_cursor.line_number, 3);
        assert_eq!(r1.messages[0].content, "msg0");
        assert_eq!(r1.messages[2].content, "msg2");

        // Cursor at 3, limit 3 → next 3 messages, has_more=true
        let r2 = read_messages_since_cursor(&path, r1.new_cursor, 3, &map, "sess-cursor-batch", 0)
            .unwrap();
        assert_eq!(r2.messages.len(), 3);
        assert!(r2.has_more);
        assert_eq!(r2.new_cursor.line_number, 6);
        assert_eq!(r2.messages[0].content, "msg3");

        // Cursor at 6, limit 3 → next 3, has_more=true
        let r3 = read_messages_since_cursor(&path, r2.new_cursor, 3, &map, "sess-cursor-batch", 0)
            .unwrap();
        assert_eq!(r3.messages.len(), 3);
        assert!(r3.has_more);
        assert_eq!(r3.new_cursor.line_number, 9);

        // Cursor at 9, limit 3 → last 1 message, has_more=false
        let r4 = read_messages_since_cursor(&path, r3.new_cursor, 3, &map, "sess-cursor-batch", 0)
            .unwrap();
        assert_eq!(r4.messages.len(), 1);
        assert!(!r4.has_more);
        assert_eq!(r4.new_cursor.line_number, 10);
        assert_eq!(r4.messages[0].content, "msg9");
    }

    #[test]
    fn test_cursor_streaming_same_line_uses_offset() {
        let dir = TempDir::new().unwrap();
        let entries = vec![make_entry("1", "user", "hi")];
        let path = write_test_jsonl(&dir, "sess-cursor-same", &entries);
        // total_lines=1, streaming line at 1 with "hello world"
        let map = make_streaming_map("sess-cursor-same", 1, "assistant", "hello world");

        // Cursor at line 1 (caught up), char_offset 3 → delta "lo world"
        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 1,
                char_offset: 3,
            },
            50,
            &map,
            "sess-cursor-same",
            0,
        )
        .unwrap();
        assert_eq!(result.messages.len(), 0); // no new complete lines
        assert!(!result.has_more);
        let streaming = result.streaming.expect("streaming line expected");
        assert_eq!(streaming.line, 1);
        assert_eq!(streaming.content, "lo world");
        assert_eq!(streaming.char_offset, "hello world".chars().count());
        // Cursor advances char_offset to full length
        assert_eq!(result.new_cursor.line_number, 1);
        assert_eq!(result.new_cursor.char_offset, "hello world".chars().count());
    }

    #[test]
    fn test_cursor_streaming_new_line_resets_offset() {
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "hi"),
            make_entry("2", "assistant", "previous text"),
        ];
        let path = write_test_jsonl(&dir, "sess-cursor-newline", &entries);
        // Streaming line at 2 (new), content "reasoning..."
        let map = make_streaming_map("sess-cursor-newline", 2, "thought", "reasoning...");

        // Cursor at line 1 (behind streaming line 2), stale char_offset 10
        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 1,
                char_offset: 10,
            },
            50,
            &map,
            "sess-cursor-newline",
            0,
        )
        .unwrap();
        // Should return line 1 (the complete assistant message)
        assert_eq!(result.messages.len(), 1);
        assert_eq!(result.messages[0].content, "previous text");
        // Streaming delta should be full "reasoning..." (stale offset reset)
        let streaming = result.streaming.expect("streaming line expected");
        assert_eq!(streaming.content, "reasoning...");
        // Cursor advances to line 2, char_offset = full streaming content length
        assert_eq!(result.new_cursor.line_number, 2);
        assert_eq!(
            result.new_cursor.char_offset,
            "reasoning...".chars().count()
        );
    }

    #[test]
    fn test_cursor_streaming_stale_offset_exceeds_content() {
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "hi"),
            make_entry("2", "assistant", "previous long text"),
        ];
        let path = write_test_jsonl(&dir, "sess-cursor-stale", &entries);
        // Streaming line at 2, short content "Hello"
        let map = make_streaming_map("sess-cursor-stale", 2, "assistant", "Hello");

        // Cursor at line 2 (matches streaming line), stale char_offset 100
        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 2,
                char_offset: 100,
            },
            50,
            &map,
            "sess-cursor-stale",
            0,
        )
        .unwrap();
        assert_eq!(result.messages.len(), 0); // no new complete lines
        let streaming = result.streaming.expect("streaming line expected");
        assert_eq!(streaming.content, "Hello");
        assert_eq!(streaming.char_offset, "Hello".chars().count());
    }

    #[test]
    fn test_cursor_batch_with_streaming_delta() {
        // Background session scenario: 100 complete lines pending + streaming.
        // Streaming delta is NOT returned during batch catch-up (cursor behind
        // streaming line). It's only returned in the final batch when the
        // cursor catches up to the streaming line.
        let dir = TempDir::new().unwrap();
        let entries: Vec<ConversationEntry> = (0..100)
            .map(|i| make_entry(&format!("m{}", i), "user", &format!("msg{}", i)))
            .collect();
        let path = write_test_jsonl(&dir, "sess-cursor-bg", &entries);
        // Streaming line at 100, content "streaming content"
        let map = make_streaming_map("sess-cursor-bg", 100, "assistant", "streaming content");

        // Cursor at 0 (way behind), limit 50 — batch 1
        let r1 = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 0,
                char_offset: 0,
            },
            50,
            &map,
            "sess-cursor-bg",
            0,
        )
        .unwrap();
        assert_eq!(r1.messages.len(), 50);
        assert!(r1.has_more);
        assert_eq!(r1.new_cursor.line_number, 50);
        // Streaming delta NOT returned (cursor at 50 < streaming at 100)
        assert!(
            r1.streaming.is_none(),
            "no streaming delta during batch catch-up"
        );
        assert_eq!(r1.new_cursor.char_offset, 0);

        // Batch 2: cursor at 50, limit 50 — catches up to line 100
        let r2 = read_messages_since_cursor(&path, r1.new_cursor, 50, &map, "sess-cursor-bg", 0)
            .unwrap();
        assert_eq!(r2.messages.len(), 50);
        assert!(!r2.has_more);
        assert_eq!(r2.new_cursor.line_number, 100);
        // Streaming delta IS returned now (cursor at 100 == streaming at 100)
        let s2 = r2
            .streaming
            .as_ref()
            .expect("streaming should be returned when caught up");
        assert_eq!(
            s2.content, "streaming content",
            "full content on first caught-up poll"
        );
        assert_eq!(s2.char_offset, "streaming content".chars().count());
        assert_eq!(
            r2.new_cursor.char_offset,
            "streaming content".chars().count()
        );

        // Batch 3: cursor at 100, no new complete lines, streaming delta only
        let r3 = read_messages_since_cursor(&path, r2.new_cursor, 50, &map, "sess-cursor-bg", 0)
            .unwrap();
        assert_eq!(r3.messages.len(), 0);
        assert!(!r3.has_more);
        let s3 = r3
            .streaming
            .as_ref()
            .expect("streaming delta on caught-up poll");
        assert_eq!(s3.content, "", "no new streaming chars");
    }

    #[test]
    fn test_cursor_at_total_lines_no_messages() {
        // Cursor already caught up, no streaming → empty result
        let dir = TempDir::new().unwrap();
        let entries = vec![make_entry("1", "user", "hi")];
        let path = write_test_jsonl(&dir, "sess-cursor-caughtup", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 1,
                char_offset: 0,
            },
            50,
            &map,
            "sess-cursor-caughtup",
            0,
        )
        .unwrap();
        assert_eq!(result.messages.len(), 0);
        assert!(!result.has_more);
        assert_eq!(result.new_cursor.line_number, 1);
        assert!(result.streaming.is_none());
    }

    #[test]
    fn test_cursor_clamped_to_total_lines() {
        // Cursor exceeds total_lines (defensive: JSONL was truncated)
        let dir = TempDir::new().unwrap();
        let entries = vec![make_entry("1", "user", "hi")];
        let path = write_test_jsonl(&dir, "sess-cursor-clamp", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 999,
                char_offset: 0,
            },
            50,
            &map,
            "sess-cursor-clamp",
            0,
        )
        .unwrap();
        assert_eq!(result.messages.len(), 0);
        assert!(!result.has_more);
        // Cursor is clamped to total_lines (1)
        assert_eq!(result.new_cursor.line_number, 1);
    }

    #[test]
    fn test_cursor_uses_cached_total_lines() {
        // When cached_total_lines > 0, it takes precedence over file scan.
        // In production, committed_lines is always accurate (ADR-022: incremented
        // AFTER write).  This test verifies the precedence logic only.
        let dir = TempDir::new().unwrap();
        let entries: Vec<ConversationEntry> = (0..3)
            .map(|i| make_entry(&format!("m{}", i), "user", &format!("msg{}", i)))
            .collect();
        let path = write_test_jsonl(&dir, "sess-cursor-cached", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        // File has 3 lines, cache says 3 — should return all 3.
        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 0,
                char_offset: 0,
            },
            50,
            &map,
            "sess-cursor-cached",
            3,
        )
        .unwrap();
        assert_eq!(result.messages.len(), 3);
        assert!(!result.has_more);
        assert_eq!(result.new_cursor.line_number, 3);
        assert_eq!(result.total_lines, 3);

        // File has 3 lines, cache says 0 — should fall back to file scan.
        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 0,
                char_offset: 0,
            },
            50,
            &map,
            "sess-cursor-cached",
            0,
        )
        .unwrap();
        assert_eq!(result.messages.len(), 3);
        assert_eq!(result.total_lines, 3);
    }

    #[test]
    fn test_cursor_empty_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("conversations").join("empty.jsonl");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "").unwrap();
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 0,
                char_offset: 0,
            },
            50,
            &map,
            "empty",
            0,
        )
        .unwrap();
        assert_eq!(result.messages.len(), 0);
        assert!(!result.has_more);
        assert_eq!(result.total_lines, 0);
        assert_eq!(result.new_cursor.line_number, 0);
    }

    #[test]
    fn test_cursor_limit_zero() {
        // Edge case: limit=0 → no messages, but has_more may still be true
        let dir = TempDir::new().unwrap();
        let entries = vec![make_entry("1", "user", "hi")];
        let path = write_test_jsonl(&dir, "sess-cursor-lim0", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 0,
                char_offset: 0,
            },
            0,
            &map,
            "sess-cursor-lim0",
            0,
        )
        .unwrap();
        assert_eq!(result.messages.len(), 0);
        assert!(result.has_more); // 0 < 1
        assert_eq!(result.new_cursor.line_number, 0);
    }

    // ── End-to-end delivery flow tests (ADR-025) ─────────────────────
    //
    // These tests simulate the full delivery flow that SessionManager +
    // cli.rs perform: full load (reset cursor) → incremental poll →
    // batch catch-up → streaming flush → final poll.  They exercise
    // read_messages_since_cursor with realistic cursor management,
    // covering all branches and edge cases.

    /// Helper: append entries to an existing JSONL file (simulates writer
    /// thread flushing new lines while session is in background).
    fn append_test_jsonl(path: &Path, entries: &[ConversationEntry]) {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        for e in entries {
            serde_json::to_writer(&mut file, e).unwrap();
            writeln!(file).unwrap();
        }
    }

    /// E2E: Full lifecycle — full load resets cursor, then incremental
    /// polls deliver new data.
    #[test]
    fn e2e_full_load_then_incremental() {
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "hello"),
            make_entry("2", "assistant", "world"),
        ];
        let path = write_test_jsonl(&dir, "e2e-lifecycle", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));
        let sid = "e2e-lifecycle";

        // Step 1: Full load — read all messages via pagination.
        // SessionManager.reset_delivery_cursor(sid, total_lines=2)
        let mut cursor = DeliveryCursor {
            line_number: 2,
            char_offset: 0,
        };

        // Step 2: Incremental poll — no new data, cursor already at end.
        let r = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r.messages.len(), 0);
        assert!(!r.has_more);
        cursor = r.new_cursor;
        assert_eq!(cursor.line_number, 2);

        // Step 3: Writer appends a new line (simulates flush).
        append_test_jsonl(&path, &[make_entry("3", "user", "new message")]);

        // Step 4: Incremental poll — should return the new line.
        let r = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r.messages.len(), 1);
        assert_eq!(r.messages[0].content, "new message");
        assert!(!r.has_more);
        cursor = r.new_cursor;
        assert_eq!(cursor.line_number, 3);
    }

    /// E2E: Background session — 100 lines accumulate while "away",
    /// then batch catch-up delivers them in batches.
    #[test]
    fn e2e_background_session_batch_catchup() {
        let dir = TempDir::new().unwrap();
        // Initial 2 lines (already delivered via full load)
        let entries = vec![
            make_entry("1", "user", "initial"),
            make_entry("2", "assistant", "response"),
        ];
        let path = write_test_jsonl(&dir, "e2e-bg", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));
        let sid = "e2e-bg";

        // Full load done — cursor at 2
        let mut cursor = DeliveryCursor {
            line_number: 2,
            char_offset: 0,
        };

        // Session goes to background. Writer appends 100 more lines.
        let new_entries: Vec<ConversationEntry> = (0..100)
            .map(|i| make_entry(&format!("bg{}", i), "user", &format!("bg-msg{}", i)))
            .collect();
        append_test_jsonl(&path, &new_entries);

        // User returns — incremental poll with limit=50
        let r1 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r1.messages.len(), 50);
        assert!(r1.has_more);
        assert_eq!(r1.messages[0].content, "bg-msg0");
        assert_eq!(r1.messages[49].content, "bg-msg49");
        cursor = r1.new_cursor;
        assert_eq!(cursor.line_number, 52);

        // Immediate re-poll (batch catch-up)
        let r2 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r2.messages.len(), 50);
        assert!(!r2.has_more); // 102 == 102, all complete lines delivered
        assert_eq!(r2.messages[0].content, "bg-msg50");
        assert_eq!(r2.messages[49].content, "bg-msg99");
        cursor = r2.new_cursor;
        assert_eq!(cursor.line_number, 102);

        // Final poll — no more complete lines
        let r3 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r3.messages.len(), 0);
        assert!(!r3.has_more);
        assert_eq!(r3.new_cursor.line_number, 102);
    }

    /// E2E: Streaming line lifecycle — delta delivery, flush, new line.
    #[test]
    fn e2e_streaming_flush_lifecycle() {
        let dir = TempDir::new().unwrap();
        let entries = vec![make_entry("1", "user", "hi")];
        let path = write_test_jsonl(&dir, "e2e-stream", &entries);
        let sid = "e2e-stream";
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        // Full load — cursor at 1
        let mut cursor = DeliveryCursor {
            line_number: 1,
            char_offset: 0,
        };

        // Streaming line starts at line 1, content "Hello"
        {
            let mut m = map.write().unwrap();
            m.insert(
                sid.to_string(),
                StreamingLine {
                    line_number: 1,
                    role: "assistant".to_string(),
                    message_id: uuid::Uuid::new_v4().to_string(),
                    accumulated_content: "Hello".to_string(),
                    started_at: chrono::Utc::now().to_rfc3339(),
                    started_at_ms: 0,
                    interleaved: None,
                },
            );
        }

        // Poll 1: streaming delta "Hello" (full content, cursor caught up)
        let r1 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r1.messages.len(), 0); // no new complete lines
        let s1 = r1.streaming.as_ref().expect("streaming delta");
        assert_eq!(s1.content, "Hello");
        assert_eq!(s1.char_offset, 5);
        cursor = r1.new_cursor;
        assert_eq!(cursor.line_number, 1);
        assert_eq!(cursor.char_offset, 5);

        // More content arrives: " world" appended
        {
            let mut m = map.write().unwrap();
            m.get_mut(sid).unwrap().accumulated_content = "Hello world".to_string();
        }

        // Poll 2: streaming delta " world" (incremental)
        let r2 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r2.messages.len(), 0);
        let s2 = r2.streaming.as_ref().expect("streaming delta");
        assert_eq!(s2.content, " world");
        assert_eq!(s2.char_offset, 11);
        cursor = r2.new_cursor;
        assert_eq!(cursor.char_offset, 11);

        // Flush: write "Hello world" to JSONL, remove streaming line
        append_test_jsonl(&path, &[make_entry("2", "assistant", "Hello world")]);
        map.write().unwrap().remove(sid);

        // New streaming line starts at line 2, content "Next"
        {
            let mut m = map.write().unwrap();
            m.insert(
                sid.to_string(),
                StreamingLine {
                    line_number: 2,
                    role: "thought".to_string(),
                    message_id: uuid::Uuid::new_v4().to_string(),
                    accumulated_content: "Next".to_string(),
                    started_at: chrono::Utc::now().to_rfc3339(),
                    started_at_ms: 0,
                    interleaved: None,
                },
            );
        }

        // Poll 3: flushed line + new streaming delta
        let r3 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r3.messages.len(), 1);
        assert_eq!(r3.messages[0].content, "Hello world");
        let s3 = r3.streaming.as_ref().expect("new streaming delta");
        assert_eq!(s3.content, "Next", "full content of new streaming line");
        assert_eq!(s3.line, 2);
        cursor = r3.new_cursor;
        assert_eq!(cursor.line_number, 2); // advanced past flushed line
        assert_eq!(cursor.char_offset, 4); // "Next" = 4 chars
    }

    /// E2E: Full load resets cursor — incremental poll after full load
    /// returns nothing (all existing lines already delivered).
    #[test]
    fn e2e_full_load_resets_cursor() {
        let dir = TempDir::new().unwrap();
        let entries: Vec<ConversationEntry> = (0..10)
            .map(|i| make_entry(&format!("m{}", i), "user", &format!("msg{}", i)))
            .collect();
        let path = write_test_jsonl(&dir, "e2e-reset", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));
        let sid = "e2e-reset";

        // Simulate: cursor was at 3 (some incremental polls happened)
        let cursor_before = DeliveryCursor {
            line_number: 3,
            char_offset: 0,
        };

        // Full load happens — reset_delivery_cursor(sid, total_lines=10)
        let cursor = DeliveryCursor {
            line_number: 10,
            char_offset: 0,
        };

        // Incremental poll — should return nothing (cursor at end)
        let r = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r.messages.len(), 0);
        assert!(!r.has_more);

        // Verify the reset actually happened (cursor was 3, now 10)
        assert_ne!(cursor_before.line_number, cursor.line_number);
        assert_eq!(cursor.line_number, 10);
    }

    /// E2E: Batch catch-up with streaming — streaming delta is NOT
    /// returned during catch-up, only when cursor catches up.
    #[test]
    fn e2e_batch_catchup_with_streaming() {
        let dir = TempDir::new().unwrap();
        // 5 initial lines (delivered via full load)
        let entries: Vec<ConversationEntry> = (0..5)
            .map(|i| make_entry(&format!("i{}", i), "user", &format!("init{}", i)))
            .collect();
        let path = write_test_jsonl(&dir, "e2e-batch-stream", &entries);
        let sid = "e2e-batch-stream";

        // 10 more lines accumulate while "away"
        let new_entries: Vec<ConversationEntry> = (0..10)
            .map(|i| make_entry(&format!("n{}", i), "user", &format!("new{}", i)))
            .collect();
        append_test_jsonl(&path, &new_entries);

        // Streaming line at 15 (after all complete lines)
        let map = make_streaming_map(sid, 15, "assistant", "streaming content");

        // Cursor at 5 (after initial full load), limit=3
        let mut cursor = DeliveryCursor {
            line_number: 5,
            char_offset: 0,
        };

        // Batch 1: lines 5-7, has_more=true, NO streaming delta
        let r1 = read_messages_since_cursor(&path, cursor, 3, &map, sid, 0).unwrap();
        assert_eq!(r1.messages.len(), 3);
        assert!(r1.has_more);
        assert!(r1.streaming.is_none(), "no streaming during batch catch-up");
        cursor = r1.new_cursor;

        // Batch 2: lines 8-10, has_more=true, NO streaming delta
        let r2 = read_messages_since_cursor(&path, cursor, 3, &map, sid, 0).unwrap();
        assert_eq!(r2.messages.len(), 3);
        assert!(r2.has_more);
        assert!(r2.streaming.is_none());
        cursor = r2.new_cursor;

        // Batch 3: lines 11-13, has_more=true, NO streaming delta
        let r3 = read_messages_since_cursor(&path, cursor, 3, &map, sid, 0).unwrap();
        assert_eq!(r3.messages.len(), 3);
        assert!(r3.has_more);
        assert!(r3.streaming.is_none());
        cursor = r3.new_cursor;

        // Batch 4: lines 14, has_more=false (14 < 15), cursor at 14 < 15
        // Wait: 5 initial + 10 new = 15 total. cursor was 5, batches: 5→8→11→14→15
        // Batch 4: lines 14, has_more = 14 < 15 = true? No, 14+3=15=min(15,17)=15
        // So batch 4: lines[14..15) = 1 line, cursor→15, has_more=15<15=false
        let r4 = read_messages_since_cursor(&path, cursor, 3, &map, sid, 0).unwrap();
        assert_eq!(r4.messages.len(), 1);
        assert!(!r4.has_more);
        // Cursor at 15 == streaming.line_number(15) → streaming delta returned!
        let s4 = r4
            .streaming
            .as_ref()
            .expect("streaming delta when caught up");
        assert_eq!(s4.content, "streaming content");
        assert_eq!(s4.line, 15);
        cursor = r4.new_cursor;
        assert_eq!(cursor.line_number, 15);
        assert_eq!(cursor.char_offset, "streaming content".chars().count());
    }

    /// E2E: Multiple incremental polls with growing streaming content.
    /// Verifies char_offset advances correctly across polls.
    #[test]
    fn e2e_multiple_polls_streaming_growth() {
        let dir = TempDir::new().unwrap();
        let entries = vec![make_entry("1", "user", "start")];
        let path = write_test_jsonl(&dir, "e2e-growth", &entries);
        let sid = "e2e-growth";
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        // Full load — cursor at 1
        let mut cursor = DeliveryCursor {
            line_number: 1,
            char_offset: 0,
        };

        // Streaming line at 1, initially empty
        {
            map.write().unwrap().insert(
                sid.to_string(),
                StreamingLine {
                    line_number: 1,
                    role: "assistant".to_string(),
                    message_id: uuid::Uuid::new_v4().to_string(),
                    accumulated_content: String::new(),
                    started_at: chrono::Utc::now().to_rfc3339(),
                    started_at_ms: 0,
                    interleaved: None,
                },
            );
        }

        // Poll 1: streaming exists but empty → delta is "", char_offset=0
        let r1 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        let s1 = r1.streaming.as_ref().expect("streaming");
        assert_eq!(s1.content, "");
        assert_eq!(s1.char_offset, 0);
        cursor = r1.new_cursor;
        assert_eq!(cursor.char_offset, 0);

        // Content grows to "abc"
        map.write()
            .unwrap()
            .get_mut(sid)
            .unwrap()
            .accumulated_content = "abc".to_string();

        // Poll 2: delta = "abc" (from offset 0)
        let r2 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        let s2 = r2.streaming.as_ref().expect("streaming");
        assert_eq!(s2.content, "abc");
        assert_eq!(s2.char_offset, 3);
        cursor = r2.new_cursor;
        assert_eq!(cursor.char_offset, 3);

        // Content grows to "abcdef"
        map.write()
            .unwrap()
            .get_mut(sid)
            .unwrap()
            .accumulated_content = "abcdef".to_string();

        // Poll 3: delta = "def" (from offset 3)
        let r3 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        let s3 = r3.streaming.as_ref().expect("streaming");
        assert_eq!(s3.content, "def");
        assert_eq!(s3.char_offset, 6);
        cursor = r3.new_cursor;
        assert_eq!(cursor.char_offset, 6);
    }

    /// E2E: done event final poll — after all streaming is flushed,
    /// the final poll delivers the last flushed line.
    #[test]
    fn e2e_done_event_final_poll() {
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "question"),
            make_entry("2", "assistant", "partial"),
        ];
        let path = write_test_jsonl(&dir, "e2e-done", &entries);
        let sid = "e2e-done";
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        // Full load — cursor at 2
        let mut cursor = DeliveryCursor {
            line_number: 2,
            char_offset: 0,
        };

        // Streaming line at 2, content "final answer"
        {
            map.write().unwrap().insert(
                sid.to_string(),
                StreamingLine {
                    line_number: 2,
                    role: "assistant".to_string(),
                    message_id: uuid::Uuid::new_v4().to_string(),
                    accumulated_content: "final answer".to_string(),
                    started_at: chrono::Utc::now().to_rfc3339(),
                    started_at_ms: 0,
                    interleaved: None,
                },
            );
        }

        // Poll 1: streaming delta "final answer"
        let r1 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        let s1 = r1.streaming.as_ref().expect("streaming");
        assert_eq!(s1.content, "final answer");
        cursor = r1.new_cursor;

        // done event: flush streaming, remove from map
        append_test_jsonl(&path, &[make_entry("3", "assistant", "final answer")]);
        map.write().unwrap().remove(sid);

        // Final poll (done handler): should deliver the flushed line
        let r2 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r2.messages.len(), 1);
        assert_eq!(r2.messages[0].content, "final answer");
        assert!(!r2.has_more);
        assert!(r2.streaming.is_none(), "no streaming after flush");
        cursor = r2.new_cursor;
        assert_eq!(cursor.line_number, 3);

        // Another poll — nothing left
        let r3 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r3.messages.len(), 0);
        assert!(!r3.has_more);
        assert!(r3.streaming.is_none());
    }

    /// E2E: compacting_ended one-shot poll — compaction record written
    /// to JSONL, one-shot incremental poll delivers it.
    #[test]
    fn e2e_compacting_ended_oneshot_poll() {
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "msg1"),
            make_entry("2", "assistant", "reply1"),
        ];
        let path = write_test_jsonl(&dir, "e2e-compact", &entries);
        let sid = "e2e-compact";
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        // Full load — cursor at 2
        let mut cursor = DeliveryCursor {
            line_number: 2,
            char_offset: 0,
        };

        // Compaction happens: compaction record written to JSONL
        append_test_jsonl(
            &path,
            &[make_compaction_entry("3", "<summary>compacted</summary>")],
        );

        // compacting_ended: one-shot incremental poll
        let r = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r.messages.len(), 1);
        assert_eq!(r.messages[0].kind.as_deref(), Some(ENTRY_KIND_COMPACTION));
        assert!(!r.has_more);
        cursor = r.new_cursor;
        assert_eq!(cursor.line_number, 3);
    }

    /// E2E: Cursor survives multiple write-then-poll cycles.
    /// Verifies cursor advancement is cumulative and correct.
    #[test]
    fn e2e_cumulative_cursor_advancement() {
        let dir = TempDir::new().unwrap();
        let entries = vec![make_entry("0", "user", "base")];
        let path = write_test_jsonl(&dir, "e2e-cumulative", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));
        let sid = "e2e-cumulative";

        // Full load — cursor at 1
        let mut cursor = DeliveryCursor {
            line_number: 1,
            char_offset: 0,
        };
        let mut total_delivered = 0;

        // 5 rounds of: write 3 lines → poll → verify
        for round in 0..5 {
            let round_entries: Vec<ConversationEntry> = (0..3)
                .map(|i| {
                    make_entry(
                        &format!("r{}c{}", round, i),
                        "user",
                        &format!("round{}-msg{}", round, i),
                    )
                })
                .collect();
            append_test_jsonl(&path, &round_entries);

            let r = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
            assert_eq!(
                r.messages.len(),
                3,
                "round {} should deliver 3 messages",
                round
            );
            assert!(!r.has_more);
            total_delivered += r.messages.len();
            cursor = r.new_cursor;
        }

        assert_eq!(total_delivered, 15);
        // 1 initial + 15 new = 16 total lines
        assert_eq!(cursor.line_number, 16);

        // Final poll — nothing left
        let r = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r.messages.len(), 0);
        assert!(!r.has_more);
    }

    // ── ADR-047 tests ──────────────────────────────────────────────────

    /// Helper: create a ConversationSession for testing.
    fn make_test_session() -> ConversationSession {
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        let session_id = generate_session_id();
        let (session, _config_rx, _state_rx) = ConversationSession::new(
            work_dir,
            &session_id,
            SessionConfig {
                agent_id: "com.test.agent".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();
        // Leak the temp_dir so it stays alive for the session's lifetime.
        std::mem::forget(temp_dir);
        session
    }

    /// ADR-047 acceptance #2: apply_config writes to the meta store immediately.
    #[test]
    fn test_apply_config_persists_model_to_meta() {
        let session = make_test_session();

        let delta = crate::middleware::domain::agent::session_config::SessionConfigDelta {
            model: Some("gpt-4o".to_string()),
            provider: Some("openai".to_string()),
            ..Default::default()
        };
        session.apply_config(&delta);

        // Verify in-memory state
        let snapshot = session.config_snapshot();
        assert_eq!(snapshot.model.as_deref(), Some("gpt-4o"));
        assert_eq!(snapshot.provider.as_deref(), Some("openai"));

        // Verify the persisted meta row reflects the new values.
        let meta = read_session_meta(session.conversations_dir(), session.session_id()).unwrap();
        assert_eq!(meta.model.as_deref(), Some("gpt-4o"));
        assert_eq!(meta.provider.as_deref(), Some("openai"));
    }

    /// ADR-047 acceptance #2: apply_config writes temperature to the meta store.
    #[test]
    fn test_apply_config_persists_temperature_to_meta() {
        let session = make_test_session();

        let delta = crate::middleware::domain::agent::session_config::SessionConfigDelta {
            temperature: Some(0.7),
            ..Default::default()
        };
        session.apply_config(&delta);

        let snapshot = session.config_snapshot();
        assert_eq!(snapshot.temperature, Some(0.7));

        let meta = read_session_meta(session.conversations_dir(), session.session_id()).unwrap();
        assert_eq!(meta.temperature, Some(0.7));
    }

    /// ADR-047 acceptance #4: config_version increments after apply_config.
    #[test]
    fn test_config_version_increments() {
        let session = make_test_session();
        let v0 = session.config_version();
        assert_eq!(v0, 0);

        session.apply_config(&crate::middleware::domain::agent::session_config::SessionConfigDelta {
            model: Some("test-model".to_string()),
            ..Default::default()
        });
        let v1 = session.config_version();
        assert_eq!(v1, 1);

        // Empty delta (all None) should NOT increment version
        session.apply_config(&crate::middleware::domain::agent::session_config::SessionConfigDelta::default());
        let v2 = session.config_version();
        assert_eq!(v2, 1, "empty delta must not increment config_version");

        // Another change increments again
        session.apply_config(&crate::middleware::domain::agent::session_config::SessionConfigDelta {
            temperature: Some(0.5),
            ..Default::default()
        });
        let v3 = session.config_version();
        assert_eq!(v3, 2);
    }

    /// ADR-047 acceptance #3: apply_config triggers config_change_tx.
    #[test]
    fn test_apply_config_notifies_config_change() {
        let (session, mut config_rx) = {
            let temp_dir = TempDir::new().unwrap();
            let work_dir = temp_dir.path();
            let session_id = generate_session_id();
            let (s, config_rx, _state_rx) = ConversationSession::new(
                work_dir,
                &session_id,
                SessionConfig {
                    agent_id: "com.test.agent".to_string(),
                    workspace_id: None,
                    model: None,
                    provider: None,
                },
                0,
                Arc::new(AtomicUsize::new(0)),
            )
            .unwrap();
            std::mem::forget(temp_dir);
            (s, config_rx)
        };

        session.apply_config(&crate::middleware::domain::agent::session_config::SessionConfigDelta {
            model: Some("notify-test".to_string()),
            ..Default::default()
        });

        let rt = tokio::runtime::Runtime::new().unwrap();
        let change = rt.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(1), config_rx.recv()).await
        });
        assert!(
            change.is_ok(),
            "config_change_tx should have sent a notification"
        );
        let change = change.unwrap().unwrap();
        assert_eq!(change.snapshot.model_id, "notify-test");
    }

    /// ADR-047 acceptance #1: config_snapshot returns current state after multiple apply_config calls.
    #[test]
    fn test_config_snapshot_reflects_all_fields() {
        let session = make_test_session();

        session.apply_config(&crate::middleware::domain::agent::session_config::SessionConfigDelta {
            model: Some("claude-3".to_string()),
            ..Default::default()
        });
        session.apply_config(&crate::middleware::domain::agent::session_config::SessionConfigDelta {
            workspace_id: Some("ws-123".to_string()),
            ..Default::default()
        });
        session.apply_config(&crate::middleware::domain::agent::session_config::SessionConfigDelta {
            reasoning_effort: Some("high".to_string()),
            temperature: Some(0.3),
            title: Some("Test Title".to_string()),
            ..Default::default()
        });

        let snapshot = session.config_snapshot();
        assert_eq!(snapshot.model.as_deref(), Some("claude-3"));
        assert_eq!(snapshot.workspace_id.as_deref(), Some("ws-123"));
        assert_eq!(snapshot.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(snapshot.temperature, Some(0.3));
        assert_eq!(snapshot.title.as_deref(), Some("Test Title"));
    }

    /// ADR-047 acceptance #5: SessionConfigDelta supports partial construction.
    #[test]
    fn test_session_config_delta_partial_construction() {
        let d1 = crate::middleware::domain::agent::session_config::SessionConfigDelta {
            model: Some("m1".to_string()),
            ..Default::default()
        };
        assert!(d1.model.is_some());
        assert!(d1.provider.is_none());
        assert!(d1.temperature.is_none());

        let d2 = crate::middleware::domain::agent::session_config::SessionConfigDelta {
            temperature: Some(0.8),
            ..Default::default()
        };
        assert!(d2.model.is_none());
        assert!(d2.temperature.is_some());

        let d3 = crate::middleware::domain::agent::session_config::SessionConfigDelta::default();
        assert!(d3.model.is_none());
    }

    /// ADR-076 §决策 4: the `x-user-id` header is the whole identity
    /// contract with the Gateway. Absent must mean *unfiltered* (local
    /// mode), never "anonymous, deny everything" — the Gateway simply
    /// does not inject the header when the account system is off.
    #[test]
    fn session_scope_from_header_value() {
        let cases = [
            (None, SessionScope::Unfiltered),
            (Some(""), SessionScope::Unfiltered), // empty == absent
            (Some("*"), SessionScope::Unfiltered), // administrator
            (Some("u-alice"), SessionScope::user("u-alice")),
        ];
        for (input, expected) in cases {
            assert_eq!(
                SessionScope::from_header_value(input),
                expected,
                "input = {input:?}"
            );
        }
        // The unfiltered scope has no user id, so `create` records no owner.
        assert_eq!(SessionScope::Unfiltered.caller_uid(), None);
        assert_eq!(SessionScope::user("u-1").caller_uid(), Some("u-1"));
    }

    /// The read/write rules are the whole point of the visibility switch:
    /// public = visible to all, private = owner only, and **visible is not
    /// the same as writable**.
    #[test]
    fn visibility_and_ownership_gate_read_and_write() {
        let alice = SessionScope::user("u-alice");
        let bob = SessionScope::user("u-bob");
        // `Unfiltered` is local mode: no accounts, so no second identity to
        // protect a session from. The administrator case is the separate
        // test below — it reads everything but writes only its own.
        let local = SessionScope::Unfiltered;

        let meta = |owner: Option<&str>, visibility: Option<SessionVisibility>| SessionMeta {
            interveners: Vec::new(),
            aware_users: Vec::new(),
            version: 1,
            session_id: "s".into(),
            agent_id: "a".into(),
            created_at: "t".into(),
            initiator: owner.map(str::to_string),
            visibility,
            title: None,
            workspace_id: None,
            model: None,
            provider: None,
            account_id: None,
            reasoning_effort: None,
            temperature: None,
            context_window: None,
            shell_approval_threshold: None,
            todos: None,
            tool_policy: None,
            message_count: 0,
            last_active_at: "t".into(),
            tokens: None,
            corrupted: false,
            llm_call_counter: None,
            perf: None,
            model_ratio: None,
            last_compaction_offset: None,
        chat_session_id: None,
        panel_root: None,
            model_usage: None,
            title_source: None,
        };

        // (owner, visibility) -> (alice reads, bob reads, alice writes, bob writes)
        let cases = [
            // Unset visibility defaults to public.
            (Some("u-alice"), None, true, true, true, false),
            // Explicit public behaves identically.
            (
                Some("u-alice"),
                Some(SessionVisibility::Public),
                true,
                true,
                true,
                false,
            ),
            // Private is owner-only, for read AND write.
            (Some("u-alice"), Some(SessionVisibility::Private), true, false, true, false),
            // Legacy / local-mode sessions have no owner: readable by all
            // and still writable by all, so nobody is locked out of their
            // own pre-account history.
            (None, None, true, true, true, true),
            (None, Some(SessionVisibility::Public), true, true, true, true),
            // ...but an ownerless session marked private is *unclaimed*:
            // nobody but an administrator gets it, in either direction.
            // This is the agent's cold-start session — see
            // `is_readable_by`. Collapsing it into the row above is how
            // two accounts end up sharing one conversation.
            (None, Some(SessionVisibility::Private), false, false, false, false),
        ];

        for (owner, visibility, r_alice, r_bob, w_alice, w_bob) in cases {
            let m = meta(owner, visibility);
            let label = format!("owner={owner:?} visibility={visibility:?}");
            assert_eq!(m.is_readable_by(&alice), r_alice, "alice read: {label}");
            assert_eq!(m.is_readable_by(&bob), r_bob, "bob read: {label}");
            assert_eq!(m.is_writable_by(&alice), w_alice, "alice write: {label}");
            assert_eq!(m.is_writable_by(&bob), w_bob, "bob write: {label}");
            // Local mode has no accounts at all, so nothing is blocked.
            assert!(m.is_readable_by(&local), "local read: {label}");
            assert!(m.is_writable_by(&local), "local write: {label}");
        }
    }

    /// Minimal `SessionMeta` for the scope tests: everything optional is
    /// absent, so each test sets only the fields it is about.
    fn bare_session_meta() -> SessionMeta {
        SessionMeta {
            interveners: Vec::new(),
            aware_users: Vec::new(),
            version: 1,
            session_id: "s".into(),
            agent_id: "a".into(),
            created_at: "t".into(),
            initiator: None,
            visibility: None,
            chat_session_id: None,
            panel_root: None,
            title: None,
            workspace_id: None,
            model: None,
            provider: None,
            account_id: None,
            reasoning_effort: None,
            temperature: None,
            context_window: None,
            shell_approval_threshold: None,
            todos: None,
            tool_policy: None,
            message_count: 0,
            last_active_at: "t".into(),
            tokens: None,
            llm_call_counter: None,
            perf: None,
            model_ratio: None,
            last_compaction_offset: None,
            corrupted: false,
            model_usage: None,
            title_source: None,
        }
    }

    /// ADR-076 §决策 4: an administrator reads everything (support
    /// inspection, `as_user`) but is **not** exempt from the single-initiator
    /// rule on writes. Letting admins write someone else's execution session
    /// would put a second person inside a conversation that is defined as
    /// having exactly one.
    #[test]
    fn admin_reads_everything_but_writes_only_its_own() {
        let admin = SessionScope::admin("u-admin");
        let alice = SessionScope::user("u-alice");

        let owned_by_alice = SessionMeta {
            aware_users: Vec::new(),
            initiator: Some("u-alice".into()),
            panel_root: None,
            visibility: Some(SessionVisibility::Private),
            ..bare_session_meta()
        };
        assert!(owned_by_alice.is_readable_by(&admin), "admin reads others");
        assert!(
            !owned_by_alice.is_writable_by(&admin),
            "admin must not write another initiator's session"
        );

        let owned_by_admin = SessionMeta {
            aware_users: Vec::new(),
            initiator: Some("u-admin".into()),
            panel_root: None,
            ..owned_by_alice.clone()
        };
        assert!(owned_by_admin.is_writable_by(&admin), "own session writable");
        assert!(
            !owned_by_admin.is_writable_by(&alice),
            "and the reverse holds too"
        );

        // The reverse holds for a plain account: the admin's private session
        // is neither readable nor writable for alice — `as_user` is an
        // ordinary user scope, it buys no write.
        let as_alice = SessionScope::user("u-alice");
        assert!(!owned_by_admin.is_readable_by(&as_alice));
        assert!(!owned_by_admin.is_writable_by(&as_alice));
    }

    /// The header pair is what tells the two admin-ish scopes apart.
    #[test]
    fn admin_header_scope_is_distinct_from_unfiltered() {
        let admin = SessionScope::from_headers(Some("*"), Some("u-admin"), Some("cs-1"));
        assert_eq!(
            admin,
            SessionScope::Admin {
                uid: "u-admin".into(),
                chats: vec!["cs-1".into()],
            }
        );
        assert_eq!(admin.caller_uid(), Some("u-admin"));
        // No admin header → local mode, unchanged.
        assert_eq!(
            SessionScope::from_headers(Some("*"), None, None),
            SessionScope::Unfiltered
        );
        // `as_user` arrives as a plain user, admin header absent.
        assert_eq!(
            SessionScope::from_headers(Some("u-bob"), None, None),
            SessionScope::user("u-bob")
        );
    }

    /// Design 27 §8.2: `Members` visibility resolves against the caller's
    /// Chat membership — the bound session's participants read the group
    /// execution history, everyone else gets a hidden 404, and the binding
    /// never grants write (participants' own messages enter through the
    /// agent's delivery path, not a direct session write).
    #[test]
    fn members_visibility_gates_read_on_chat_membership() {
        fn session_meta_fixture() -> SessionMeta {
            SessionMeta {
                interveners: Vec::new(),
                aware_users: Vec::new(),
                version: 1,
                session_id: "s".into(),
                agent_id: "a".into(),
                created_at: "t".into(),
                initiator: None,
                visibility: None,
                chat_session_id: None,
                panel_root: None,
                title: None,
                workspace_id: None,
                model: None,
                provider: None,
                account_id: None,
                reasoning_effort: None,
                temperature: None,
                context_window: None,
                shell_approval_threshold: None,
                todos: None,
                tool_policy: None,
                message_count: 0,
                last_active_at: "t".into(),
                tokens: None,
                llm_call_counter: None,
                perf: None,
                model_ratio: None,
                last_compaction_offset: None,
                corrupted: false,
                model_usage: None,
                title_source: None,
            }
        }
        let owner = SessionScope::user("u-alice");
        let member = SessionScope::User {
            uid: "u-bob".into(),
            chats: vec!["cs-group-1".into()],
        };
        let outsider = SessionScope::User {
            uid: "u-carol".into(),
            chats: vec!["cs-other".into()],
        };
        // §8.3: a removed participant — the binding is no longer in their
        // scope set. This is the exact shape the Gateway injects after
        // `remove_participant`, and it must read as revoked.
        let revoked = SessionScope::user("u-bob");

        let bound = || SessionMeta {
            aware_users: Vec::new(),
            chat_session_id: Some("cs-group-1".into()),
            panel_root: None,
            visibility: Some(SessionVisibility::Members),
            initiator: Some("u-alice".into()),
            ..session_meta_fixture()
        };
        let m = bound();
        assert!(m.is_readable_by(&owner), "owner reads own session");
        assert!(m.is_readable_by(&member), "chat participant reads");
        assert!(!m.is_readable_by(&outsider), "non-participant hidden");
        assert!(!m.is_readable_by(&revoked), "removed participant revoked");
        assert!(m.is_readable_by(&SessionScope::Unfiltered), "admin reads");

        // Write stays owner-only: membership is a read grant (§8.2), not
        // an ownership transfer.
        assert!(m.is_writable_by(&owner));
        assert!(!m.is_writable_by(&member));
        assert!(!m.is_writable_by(&outsider));

        // Ownerless + Members (a binding without an attributable creator)
        // is readable through the chat path only.
        let unowned = SessionMeta {
            aware_users: Vec::new(),
            initiator: None,
            panel_root: None,
            ..bound()
        };
        assert!(unowned.is_readable_by(&member));
        assert!(!unowned.is_readable_by(&owner));
        // §8.2 boundary unchanged: membership is a read grant, so a plain
        // account never writes an ownerless chat-bound session either.
        assert!(!unowned.is_writable_by(&member), "membership never writes");
        assert!(
            !unowned.is_writable_by(&outsider),
            "reading comes first: a non-participant cannot write"
        );
        // Regression (admin's own chat-bound session read-only after a
        // rebuild): with no initiator there is no single-initiator rule to
        // defeat, and an unclaimed chat-bound session is otherwise
        // unreachable from every surface — locked as "shared by another
        // account" for everyone, admin included. The administrator may adopt
        // it; that is what makes such a row recoverable at all.
        let admin = SessionScope::Admin {
            uid: "u-root".into(),
            chats: vec!["cs-group-1".into()],
        };
        assert!(unowned.is_writable_by(&admin), "admin may adopt an ownerless session");
        assert!(unowned.is_writable_by(&SessionScope::admin("u-root")));
        assert!(
            !SessionMeta {
                aware_users: Vec::new(),
                visibility: Some(SessionVisibility::Private),
                panel_root: None,
                ..unowned.clone()
            }
            .is_writable_by(&admin),
            "ownerless `Private` stays closed even to an admin"
        );

        // `Members` without a binding is inert: nothing to match against,
        // so only owner / admin reach it.
        let unbound = SessionMeta {
            aware_users: Vec::new(),
            chat_session_id: None,
            panel_root: None,
            ..bound()
        };
        assert!(unbound.is_readable_by(&owner));
        assert!(!unbound.is_readable_by(&member));
    }

    /// The listing filter must run **before** pagination. Filtering the
    /// returned page instead would hand back short pages and a page count
    /// pointing at rows the caller cannot see.
    #[tokio::test]
    async fn scan_filters_by_scope_before_paginating() {
        let dir = std::env::temp_dir().join(format!(
            "acowork-scan-scope-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let conv = dir.join("conversations");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&conv).unwrap();

        let meta = |sid: &str, owner: Option<&str>, v: Option<SessionVisibility>, at: &str| {
            SessionMeta {
                interveners: Vec::new(),
                aware_users: Vec::new(),
                version: 1,
                session_id: sid.into(),
                agent_id: "a".into(),
                created_at: at.into(),
                initiator: owner.map(str::to_string),
                visibility: v,
                title: Some(sid.into()),
                workspace_id: None,
                model: None,
                provider: None,
                account_id: None,
                reasoning_effort: None,
                temperature: None,
                context_window: None,
                shell_approval_threshold: None,
                todos: None,
                tool_policy: None,
                message_count: 0,
                last_active_at: at.into(),
                tokens: None,
                corrupted: false,
                llm_call_counter: None,
            perf: None,
                model_ratio: None,
                last_compaction_offset: None,
            chat_session_id: None,
            panel_root: None,
                model_usage: None,
                title_source: None,
            }
        };

        // Newest first (last_active_at desc).
        write_session_meta(
            &conv,
            &meta("s-legacy", None, None, "2026-01-03T00:00:00Z"),
        )
        .unwrap();
        write_session_meta(
            &conv,
            &meta(
                "s-bob-private",
                Some("u-bob"),
                Some(SessionVisibility::Private),
                "2026-01-02T00:00:00Z",
            ),
        )
        .unwrap();
        write_session_meta(
            &conv,
            &meta("s-alice", Some("u-alice"), None, "2026-01-01T00:00:00Z"),
        )
        .unwrap();

        let scan = |scope: SessionScope| {
            let conv = conv.clone();
            async move {
                let (sessions, total, _) =
                    scan_sessions_async(conv, Some(1), Some(2), scope).await.unwrap();
                (
                    sessions.into_iter().map(|s| s.session_id).collect::<Vec<_>>(),
                    total,
                )
            }
        };

        // Alice: legacy + her own. Bob's private session is gone, and
        // `total` already reflects that (2, not 3) even though the page
        // size is 2 — the filter runs before pagination.
        let (ids, total) = scan(SessionScope::user("u-alice")).await;
        assert_eq!(ids, vec!["s-legacy", "s-alice"]);
        assert_eq!(total, 2, "total must count the filtered set, not all rows");

        // Bob: everything except Alice's *private* sessions — her session
        // here is public (the default), so he can read it. Privacy is
        // per-session, not a blanket "only show me my own".
        let (ids, total) = scan(SessionScope::user("u-bob")).await;
        assert_eq!(ids, vec!["s-legacy", "s-bob-private"]);
        assert_eq!(total, 3);

        // Unfiltered (admin / local mode): everything, first page only.
        let (ids, total) = scan(SessionScope::Unfiltered).await;
        assert_eq!(ids, vec!["s-legacy", "s-bob-private"]);
        assert_eq!(total, 3, "unfiltered total counts every session");

        // Visibility travels with the row so the client can render the
        // share toggle without a second request.
        let (sessions, _, _) =
            scan_sessions_async(conv.clone(), None, None, SessionScope::Unfiltered)
                .await
                .unwrap();
        assert_eq!(sessions[1].visibility, Some(SessionVisibility::Private));
        assert_eq!(sessions[0].visibility, None);

        // `can_write` travels with the row: it is the frontend's only signal
        // for disabling the session write controls, and it is NOT derivable
        // from visibility — a public session is readable by every account
        // but writable only by its owner.
        let (sessions, _, _) = scan_sessions_async(
            conv.clone(),
            None,
            None,
            SessionScope::user("u-bob"),
        )
        .await
        .unwrap();
        let by_id = |id: &str| {
            sessions
                .iter()
                .find(|s| s.session_id == id)
                .unwrap_or_else(|| panic!("{id} missing from bob's scan"))
        };
        assert!(
            !by_id("s-alice").can_write,
            "alice's public session is readable by bob but not writable by him"
        );
        assert!(by_id("s-bob-private").can_write, "bob owns his session");
        assert!(
            by_id("s-legacy").can_write,
            "ownerless (pre-ADR-076) sessions stay writable by any signed-in account"
        );

        // Admin (Unfiltered) may write everything, including sessions it
        // does not own — this is why the frontend cannot use
        // "owner == me" as its disable condition.
        let (sessions, _, _) =
            scan_sessions_async(conv.clone(), None, None, SessionScope::Unfiltered)
                .await
                .unwrap();
        assert!(
            sessions.iter().all(|s| s.can_write),
            "admin/local may write every session: {:?}",
            sessions
                .iter()
                .map(|s| (&s.session_id, s.can_write))
                .collect::<Vec<_>>()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ADR-038 `active=true`: the "which sessions are resident right now"
    /// query the desktop tab strip restores from. It must filter *before*
    /// pagination (same reason as the scope filter) and must intersect with
    /// the read filter rather than replace it.
    #[tokio::test]
    async fn active_filter_runs_before_pagination_and_stays_scope_scoped() {
        let dir = std::env::temp_dir().join(format!(
            "acowork-scan-active-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let conv = dir.join("conversations");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&conv).unwrap();

        let meta = |sid: &str, owner: &str, at: &str, visibility: Option<SessionVisibility>| {
            SessionMeta {
                interveners: Vec::new(),
                aware_users: Vec::new(),
                version: 1,
                session_id: sid.into(),
                agent_id: "a".into(),
                created_at: at.into(),
                initiator: Some(owner.into()),
                visibility,
                title: Some(sid.into()),
                workspace_id: None,
                model: None,
                provider: None,
                account_id: None,
                reasoning_effort: None,
                temperature: None,
                context_window: None,
                shell_approval_threshold: None,
                todos: None,
                tool_policy: None,
                message_count: 0,
                last_active_at: at.into(),
                tokens: None,
                corrupted: false,
                llm_call_counter: None,
                perf: None,
                model_ratio: None,
                last_compaction_offset: None,
                chat_session_id: None,
                panel_root: None,
                model_usage: None,
                title_source: None,
            }
        };

        // Five sessions, newest first by last_active_at. All readable by
        // alice except s-2, which bob keeps private.
        for i in 0..5u32 {
            let sid = format!("s-{i}");
            let (owner, visibility) = if sid == "s-2" {
                ("u-bob", Some(SessionVisibility::Private))
            } else {
                ("u-alice", None)
            };
            write_session_meta(&conv, &meta(&sid, owner, &format!("2026-01-0{}T00:00:00Z", i + 1), visibility))
                .unwrap();
        }

        // Three are resident (s-4, s-2, s-0) — one of them not readable.
        let active: std::collections::HashSet<String> =
            ["s-4", "s-2", "s-0"].iter().map(|s| s.to_string()).collect();

        let scan = |page: u32, size: u32| {
            let conv = conv.clone();
            let active = active.clone();
            async move {
                let (sessions, total, _) = scan_sessions_async_filtered(
                    conv,
                    Some(page),
                    Some(size),
                    SessionScope::user("u-alice"),
                    Some(active),
                    None,
                )
                .await
                .unwrap();
                (
                    sessions.into_iter().map(|s| s.session_id).collect::<Vec<_>>(),
                    total,
                )
            }
        };

        // Resident ∩ readable = {s-4, s-0}. `total` counts that intersection
        // — not the 5 rows on disk, not the 3 resident ones — so a client
        // never pages into rows it cannot see.
        let (ids, total) = scan(1, 10).await;
        assert_eq!(ids, vec!["s-4", "s-0"]);
        assert_eq!(total, 2);

        // Page size honoured over the filtered set; the second page is still
        // correct (total + size is what the client pages on).
        let (ids, total) = scan(1, 1).await;
        assert_eq!(ids, vec!["s-4"]);
        assert_eq!(total, 2);
        let (ids, total) = scan(2, 1).await;
        assert_eq!(ids, vec!["s-0"]);
        assert_eq!(total, 2);

        // An empty resident set is a real answer ("nothing is open"), not a
        // request to fall back to the full list.
        let (sessions, total, _) = scan_sessions_async_filtered(
            conv.clone(),
            None,
            None,
            SessionScope::Unfiltered,
            Some(std::collections::HashSet::new()),
            None,
        )
        .await
        .unwrap();
        assert!(sessions.is_empty());
        assert_eq!(total, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ADR-106 D7: a caller-supplied row rule (the Chat-scoped read rule the
    /// session listing passes for `?chat_session_id=`) must also run *before*
    /// pagination. A page and a page count computed over unfiltered rows would
    /// tell the caller how many sessions this chat is not allowed to see.
    #[tokio::test]
    async fn meta_filter_runs_before_pagination() {
        let dir = std::env::temp_dir().join(format!(
            "acowork-scan-chat-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let conv = dir.join("conversations");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&conv).unwrap();

        let meta = |sid: &str, chat: Option<&str>, at: &str| SessionMeta {
            interveners: Vec::new(),
            aware_users: Vec::new(),
            version: 1,
            session_id: sid.into(),
            agent_id: "a".into(),
            created_at: at.into(),
            initiator: Some("u-alice".into()),
            visibility: None,
            title: Some(sid.into()),
            workspace_id: None,
            model: None,
            provider: None,
            account_id: None,
            reasoning_effort: None,
            temperature: None,
            context_window: None,
            shell_approval_threshold: None,
            todos: None,
            tool_policy: None,
            message_count: 0,
            last_active_at: at.into(),
            tokens: None,
            corrupted: false,
            llm_call_counter: None,
            perf: None,
            model_ratio: None,
            last_compaction_offset: None,
            chat_session_id: chat.map(str::to_string),
            panel_root: None,
            model_usage: None,
            title_source: None,
        };

        // Four rows, activity stamps ascending with the index: s-0 and s-3 are
        // bound to chat-1, s-1 to another chat, s-2 to nothing.
        for (i, (sid, chat)) in
            [("s-0", Some("chat-1")), ("s-1", Some("chat-2")), ("s-2", None), ("s-3", Some("chat-1"))]
                .iter()
                .enumerate()
        {
            write_session_meta(&conv, &meta(sid, *chat, &format!("2026-01-0{}T00:00:00Z", i + 1)))
                .unwrap();
        }

        let bound_to_chat1: MetaFilter =
            Box::new(|m: &SessionMeta| m.chat_session_id.as_deref() == Some("chat-1"));

        let (sessions, total, _) = scan_sessions_async_filtered(
            conv.clone(),
            Some(1),
            Some(10),
            SessionScope::Unfiltered,
            None,
            Some(bound_to_chat1),
        )
        .await
        .unwrap();
        assert_eq!(
            sessions.into_iter().map(|s| s.session_id).collect::<Vec<_>>(),
            // Newest first, as every listing is — the filter did not reorder.
            vec!["s-3", "s-0"]
        );
        assert_eq!(total, 2, "the count is the filtered set, not the 4 rows on disk");

        // The unfiltered call is unchanged: no parameter, no narrowing.
        let (sessions, total, _) = scan_sessions_async_filtered(
            conv.clone(),
            Some(1),
            Some(10),
            SessionScope::Unfiltered,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(total, 4);
        assert_eq!(sessions.len(), 4);

        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── ADR-106 D2/D4: the round index through the real write funnel ───────

    /// Only the writer thread knows a line's data index at the moment it lands,
    /// so the round coordinates have to be recorded there. This drives the real
    /// funnel — stamp, append, close — and reads the side table back.
    #[tokio::test]
    async fn round_index_records_coordinates_and_outcome() {
        let session = make_test_session();
        session.begin_round("r:round-1");
        session.append_message_with_id("user", "hello", None, Some("u-1".to_string()));
        session.append_message("assistant", "the answer", None);
        session.end_round(
            "completed",
            Some(serde_json::json!({ "kind": "pause", "request_id": "q1" })),
        );
        // After the round is closed the stamp is released, so this row belongs to
        // no round — D2 forbids a round absorbing rows it did not produce.
        session.append_message("system", "out of turn", None);
        session.flush_pending().await.unwrap();

        // D2: membership is explicit metadata on the entry, not inferred order.
        let page = read_messages_paginated(session.session_path(), 0, 10, false).unwrap();
        let round_of = |i: usize| {
            page.messages[i]
                .metadata
                .as_ref()
                .and_then(|m| m.get(crate::middleware::domain::conversation::rounds::META_KEY_ROUND_ID))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        };
        assert_eq!(round_of(0).as_deref(), Some("r:round-1"), "user row");
        assert_eq!(round_of(1).as_deref(), Some("r:round-1"), "assistant row");
        assert_eq!(round_of(2), None, "row written outside the turn is unstamped");

        let rec = crate::middleware::domain::conversation::rounds::read_record(session.rounds_index_path(), "r:round-1")
            .unwrap()
            .expect("the round the turn produced");
        assert_eq!((rec.user, rec.answer), (Some(0), Some(1)));
        assert!(rec.terminal);
        assert_eq!(rec.status.as_deref(), Some("completed"));
        assert_eq!(rec.card.as_ref().unwrap()["request_id"], "q1");

        // D4: the projection resolves those two coordinates out of the transcript.
        let p = crate::middleware::domain::conversation::rounds::project(session.session_path(), &rec)
            .unwrap()
            .expect("round is projectable");
        assert_eq!(p.user.as_ref().unwrap().body, "hello");
        assert_eq!(p.answer.as_ref().unwrap().body, "the answer");
        assert_eq!(fold_round_count(session.rounds_index_path()), 1);
    }

    /// A round must be answerable by the projection read the moment its Chat
    /// reference row is visible — that row is what triggers the block's read, so
    /// index-then-reference is the only order in which the first read cannot see a
    /// round the index has never heard of (which the chat then caches as the block's
    /// permanent "this run is no longer available"). This drives the real funnel:
    /// announce, project, then close a round that never wrote a row.
    #[tokio::test]
    async fn an_announced_round_is_answerable_before_its_first_row() {
        let session = make_test_session();
        session.announce_round("r:m-9");

        let rec = crate::middleware::domain::conversation::rounds::read_record(session.rounds_index_path(), "r:m-9")
            .unwrap()
            .expect("the round is in the index before any row exists");
        assert_eq!(rec.user, None, "no coordinate: the opener is not written yet");
        assert!(!rec.terminal);
        assert_eq!(
            session.active_round_id().as_deref(),
            Some("r:m-9"),
            "the writer tracks the announced round, so its outcome can still land"
        );

        let p = crate::middleware::domain::conversation::rounds::project(session.session_path(), &rec)
            .unwrap()
            .expect("an announced round is not a hole");
        assert!(p.user.is_none() && p.answer.is_none());
        assert!(!p.terminal, "open ⇒ the surface reads it as pending and re-reads");
        assert_eq!(p.status, crate::middleware::domain::conversation::rounds::STATUS_IN_PROGRESS);

        // A turn that dies before writing its opener still owes the Chat the outcome.
        // The snapshot used to be refused as "for a round the writer does not hold",
        // which left the round open forever.
        session.begin_round("r:m-9");
        session.end_round("failed", None);
        session.flush_pending().await.unwrap();

        let rec = crate::middleware::domain::conversation::rounds::read_record(session.rounds_index_path(), "r:m-9")
            .unwrap()
            .unwrap();
        assert!(rec.terminal, "the round settles even with no rows");
        assert_eq!(rec.status.as_deref(), Some("failed"));
        let p = crate::middleware::domain::conversation::rounds::project(session.session_path(), &rec)
            .unwrap()
            .expect("a recorded round is never a hole");
        assert!(p.user.is_none());
        assert_eq!(p.status, "failed");
    }

    /// A re-delivery announces a round the transcript already wrote: the coordinate
    /// must survive untouched, or the block would lose the message it already shows.
    #[tokio::test]
    async fn announcing_a_known_round_keeps_its_coordinate() {
        let session = make_test_session();
        session.begin_round("r:m-1");
        session.append_message("user", "hello", None);
        session.end_round("completed", None);
        session.flush_pending().await.unwrap();
        let rounds_before = fold_round_count(session.rounds_index_path());

        session.announce_round("r:m-1");

        let rec = crate::middleware::domain::conversation::rounds::read_record(session.rounds_index_path(), "r:m-1")
            .unwrap()
            .unwrap();
        assert_eq!(rec.user, Some(0), "the recorded opener survives the re-delivery");
        assert!(rec.terminal);
        assert_eq!(
            fold_round_count(session.rounds_index_path()),
            rounds_before,
            "no second record for the same round"
        );
    }

    /// An announced round that a later round pre-empts is closed as interrupted
    /// rather than left open: a block that can never settle is its own lie.
    #[tokio::test]
    async fn a_pre_empted_announcement_is_closed_not_left_open() {
        let session = make_test_session();
        session.announce_round("r:a");
        session.announce_round("r:b");

        let a = crate::middleware::domain::conversation::rounds::read_record(session.rounds_index_path(), "r:a")
            .unwrap()
            .unwrap();
        assert!(a.terminal);
        assert_eq!(a.status.as_deref(), Some(crate::middleware::domain::conversation::rounds::STATUS_INTERRUPTED));
        assert_eq!(a.user, None);
        assert_eq!(session.active_round_id().as_deref(), Some("r:b"));
    }

    /// A second round must not rewrite the first one's outcome: the writer forgets
    /// a round once it published a terminal snapshot, so the pre-emption closure
    /// cannot fire for it.
    #[tokio::test]
    async fn a_second_round_leaves_the_closed_one_alone() {
        let session = make_test_session();
        session.begin_round("r:round-1");
        session.append_message("user", "first", None);
        session.end_round("completed", None);
        session.begin_round("r:round-2");
        session.append_message("user", "second", None);
        session.end_round("aborted", None);
        session.flush_pending().await.unwrap();

        let first = crate::middleware::domain::conversation::rounds::read_record(session.rounds_index_path(), "r:round-1")
            .unwrap()
            .unwrap();
        assert_eq!(first.status.as_deref(), Some("completed"));
        assert_ne!(first.status.as_deref(), Some(crate::middleware::domain::conversation::rounds::STATUS_INTERRUPTED));
        let second = crate::middleware::domain::conversation::rounds::read_record(session.rounds_index_path(), "r:round-2")
            .unwrap()
            .unwrap();
        assert_eq!((second.user, second.status), (Some(1), Some("aborted".to_string())));
        assert_eq!(fold_round_count(session.rounds_index_path()), 2);
    }

    /// A round parked on a card is **not** closed, and the turn that answers it
    /// continues the same round (ADR-106 D2) — otherwise one logical execution
    /// would split across two Chat blocks. This drives the funnel exactly the way
    /// `AgentLoop::run` does it: a non-terminal snapshot, a re-arm with the id the
    /// writer still holds, then one explicit close.
    #[tokio::test]
    async fn a_waiting_round_continues_in_the_same_block() {
        let session = make_test_session();
        session.begin_round("r:m-1");
        session.append_message_with_id("user", "改一下分页", None, Some("m-1".to_string()));
        session.append_message("assistant", "需要确认范围", None);
        session.snapshot_round(
            "waiting",
            Some(serde_json::json!({ "kind": "pause", "request_id": "r:m-1" })),
        );
        session.flush_pending().await.unwrap();

        let rec = crate::middleware::domain::conversation::rounds::read_record(session.rounds_index_path(), "r:m-1")
            .unwrap()
            .expect("the parked round is described");
        assert!(!rec.terminal, "a parked round is not closed");
        assert_eq!(rec.status.as_deref(), Some("waiting"));
        assert_eq!(rec.card.as_ref().unwrap()["kind"], "pause");
        assert_eq!(fold_round_count(session.rounds_index_path()), 1);

        // The answering turn re-arms the round the writer holds rather than
        // minting one after its own inbound id — which is why the reference row
        // is written at the turn boundary and not at the transport.
        assert_eq!(session.active_round_id().as_deref(), Some("r:m-1"));
        session.begin_round("r:m-1");
        session.append_message_with_id("user", "就按 A 方案", None, Some("m-2".to_string()));
        session.append_message("assistant", "已完成", None);
        session.end_round("completed", None);
        session.flush_pending().await.unwrap();

        let rec = crate::middleware::domain::conversation::rounds::read_record(session.rounds_index_path(), "r:m-1")
            .unwrap()
            .expect("the round survives its own answer");
        assert!(rec.terminal);
        assert_eq!(rec.status.as_deref(), Some("completed"));
        assert_eq!(rec.user, Some(0), "the block keeps the user row it opened on");
        assert_eq!(rec.answer, Some(3), "a round's answer is its latest assistant row");
        assert_eq!(rec.card, None, "a closed round must not come back asking");
        assert_eq!(fold_round_count(session.rounds_index_path()), 1, "one round, not two");
    }

    /// A turn with neither an inbound id nor a parked round runs **unstamped**.
    /// `mint_round_id("")` falls back to a random UUID, and a round nobody can
    /// re-address (and no Chat row can ever reference) is worse than no round, so
    /// `run` opens nothing. The writer's half of that guard: unstamped rows create
    /// no round record at all.
    #[tokio::test]
    async fn an_unstamped_turn_writes_no_round() {
        let session = make_test_session();
        session.append_message("user", "no id on this transport", None);
        session.append_message("assistant", "still answered", None);
        session.flush_pending().await.unwrap();

        assert!(
            crate::middleware::domain::conversation::rounds::fold(session.rounds_index_path())
                .unwrap()
                .is_empty(),
            "a turn outside a round must not invent one"
        );
        assert_eq!(session.active_round_id(), None);
    }

    /// How many rounds the side table describes.
    fn fold_round_count(path: &Path) -> usize {
        crate::middleware::domain::conversation::rounds::fold(path).unwrap().len()
    }

    // ── t-01412679: explore-stub projection ──────────────────────────

    fn stub_entry(role: &str, content: &str, metadata: Option<serde_json::Value>) -> ConversationEntry {
        ConversationEntry {
            id: uuid::Uuid::new_v4().to_string(),
            ts: "2026-01-01T12:00:00.000Z".to_string(),
            role: role.to_string(),
            content: content.to_string(),
            metadata,
            kind: None,
        }
    }

    fn indexed(entries: Vec<ConversationEntry>) -> Vec<(u64, ConversationEntry)> {
        entries.into_iter().enumerate().map(|(i, e)| (i as u64, e)).collect()
    }

    // ── RecordIdentity: one author for the block structure ──────────────

    #[test]
    fn record_tracker_groups_a_run_under_its_first_row() {
        let user = stub_entry("user", "go", None);
        let user_id = user.id.clone();
        let thought = stub_entry("thought", "reasoning", None);
        let run_id = thought.id.clone();
        let mut tracker = RecordTracker::new();
        let ids: Vec<RecordIdentity> = vec![
            user,
            thought,
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "bash"}))),
            stub_entry("tool_result", "ok", Some(serde_json::json!({"tool_name": "bash"}))),
        ]
        .into_iter()
        .map(|e| tracker.observe(&e))
        .collect();

        // A bubble is a record of its own — named after itself, and settled.
        assert_eq!(ids[0].block_id, user_id);
        assert!(!ids[0].open);
        // Every row of the run reports the run's FIRST row id — that is the
        // value an explore stub carries as its `id`, so "the stub for my row" is
        // an identity test, not a range test.
        assert_eq!(ids[1].block_id, run_id);
        assert_eq!(ids[2].block_id, run_id);
        assert_eq!(ids[3].block_id, run_id);
        assert!(ids[1].open && ids[2].open && ids[3].open);
    }

    #[test]
    fn record_tracker_closes_a_run_at_a_barrier_and_opens_a_new_one() {
        let mut tracker = RecordTracker::new();
        let first = stub_entry("tool_call", "{}", None);
        let first_id = first.id.clone();
        let answer = stub_entry("assistant", "answer", None);
        let second = stub_entry("thought", "again", None);
        let second_id = second.id.clone();

        assert_eq!(tracker.observe(&first).block_id, first_id);
        let barrier = tracker.observe(&answer);
        assert_eq!(barrier.block_id, answer.id);
        assert!(!barrier.open, "a bubble is a complete record");
        assert_eq!(
            tracker.observe(&second).block_id,
            second_id,
            "the row after a barrier opens a NEW block"
        );
    }

    #[test]
    fn record_tracker_never_opens_a_run_on_a_hidden_row() {
        // A hidden row outside a run is not a record at all (the page drops it),
        // so it must not become the id of the run that follows it — that id is
        // the stub's `id`, and the stub would then name a row no reader has.
        let mut tracker = RecordTracker::new();
        let hidden = stub_entry(
            "tool_result",
            "<tool_image>",
            Some(serde_json::json!({"internal": true})),
        );
        let member = stub_entry("tool_call", "{}", None);
        let member_id = member.id.clone();
        assert_eq!(tracker.observe(&hidden).block_id, hidden.id);
        assert_eq!(tracker.observe(&member).block_id, member_id);
    }

    #[test]
    fn annotate_record_identities_reports_open_only_at_the_log_end() {
        let rows = [
            stub_entry("user", "go", None),
            stub_entry("thought", "reasoning", None),
            stub_entry("tool_call", "{}", None),
        ];
        // The window ends with the log: the trailing run is genuinely open.
        let open = annotate_record_identities(rows.iter(), true);
        assert!(open.last().unwrap().open);
        // A window that ends before the log cannot know: the barrier that closes
        // the run may sit one row past the edge, so it must not claim "open"
        // (that claim is what kept finished runs spinning as "exploring").
        let closed = annotate_record_identities(rows.iter(), false);
        assert!(closed.iter().all(|id| !id.open));
        assert_eq!(open[1].block_id, closed[1].block_id);
    }

    #[test]
    fn annotate_record_identities_closes_a_run_a_later_barrier_followed() {
        // Only the window's LAST record can be open. A run the reader has
        // already seen answered is settled, even though the window reaches the
        // log's end — `observe` alone cannot know that, so the identity pass
        // looks ahead for the closing barrier.
        let rows = [
            stub_entry("thought", "reasoning", None),
            stub_entry("tool_call", "{}", None),
            stub_entry("assistant", "answer", None),
            stub_entry("thought", "more", None),
        ];
        let ids = annotate_record_identities(rows.iter(), true);
        assert!(!ids[0].open, "the assistant bubble closes the first run");
        assert!(!ids[1].open);
        assert!(!ids[2].open, "a barrier is its own settled record");
        assert!(ids[3].open, "nothing follows the last run");
        assert_eq!(ids[0].block_id, ids[1].block_id);
        assert_ne!(ids[2].block_id, ids[0].block_id);
    }

    #[test]
    fn annotate_record_identities_matches_the_stub_id_over_a_collapsed_run() {
        // The page's two projections must agree: a stub's `id` IS the block id
        // the same run's raw rows report. That equality is what lets the client
        // drop raw rows a stub already speaks for without any coordinate math.
        let entries = indexed(vec![
            stub_entry("user", "go", None),
            stub_entry("thought", "reasoning", None),
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "bash"}))),
            stub_entry("tool_result", "ok", Some(serde_json::json!({"tool_name": "bash"}))),
            stub_entry("assistant", "answer", None),
        ]);
        let raw_ids = annotate_record_identities(entries.iter().map(|(_, e)| e), false);
        let stubs = collapse_explore_runs(entries, false);
        let stub = stubs
            .iter()
            .find(|e| e.kind.as_deref() == Some(ENTRY_KIND_EXPLORE_STUB))
            .expect("the run collapses");
        assert_eq!(raw_ids[1].block_id, stub.id);
        assert_eq!(raw_ids[2].block_id, stub.id);
        assert_eq!(raw_ids[3].block_id, stub.id);
        assert_ne!(raw_ids[0].block_id, stub.id);
        assert_ne!(raw_ids[4].block_id, stub.id);
    }

    #[test]
    fn collapse_explore_runs_folds_contiguous_run() {
        let first = stub_entry("user", "go", None);
        let thought = stub_entry("thought", "a very long reasoning text", None);
        let run_first_id = thought.id.clone();
        let entries = indexed(vec![
            first,
            thought,
            stub_entry("tool_call", r#"{"path":"a.rs"}"#, Some(serde_json::json!({"tool_name": "file_read", "tool_call_id": "c1"}))),
            stub_entry("tool_result", "ok", Some(serde_json::json!({"tool_name": "file_read", "tool_call_id": "c1"}))),
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "bash", "tool_call_id": "c2"}))),
            stub_entry("tool_result", "done", Some(serde_json::json!({"tool_name": "bash", "tool_call_id": "c2"}))),
            stub_entry("assistant", "answer", None),
        ]);

        // Mid-log page (`false`): the run is followed by a bubble, so the
        // tail rule is irrelevant here.
        let out = collapse_explore_runs(entries, false);
        assert_eq!(out.len(), 3, "user, one stub, assistant");
        assert_eq!(out[0].role, "user");
        assert_eq!(out[2].role, "assistant");

        let stub = &out[1];
        assert_eq!(stub.kind.as_deref(), Some(ENTRY_KIND_EXPLORE_STUB));
        // The stub carries NO content — that is the payload this whole
        // projection exists to remove from the page.
        assert!(stub.content.is_empty());
        let meta = stub.metadata.as_ref().unwrap();
        assert_eq!(meta["start"], serde_json::json!(1));
        assert_eq!(meta["end"], serde_json::json!(6));
        assert_eq!(meta["raw_count"], serde_json::json!(5));
        assert_eq!(
            meta["steps"],
            serde_json::json!(3),
            "rendered entries: 1 thought + 2 tool invocations — the two              tool_result rows belong to their calls and add no step"
        );
        assert_eq!(
            meta["tools"],
            serde_json::json!(["file_read", "bash"]),
            "tool_call names in log order; tool_result rows never add a name"
        );
        assert!(meta.get("tools_truncated").is_none());
        assert_eq!(stub.id, run_first_id, "stub carries the run's first row id");
    }

    #[test]
    fn collapse_explore_runs_counts_a_result_whose_call_the_reader_cannot_see() {
        // The chip's number must equal what expanding the block shows. A
        // `tool_result` renders inside its call ONLY when that call is visible;
        // with the call row hidden (`image_read` writes one) the reader's
        // pairing finds nothing to attach it to and renders it standalone — so
        // it is a step, and a "(0 步)" chip over a block full of rows is the
        // count disagreeing with the block, not a cosmetic detail.
        let entries = indexed(vec![
            stub_entry("thought", "let me look", None),
            stub_entry(
                "tool_call",
                "{}",
                Some(serde_json::json!({
                    "tool_name": "image_read",
                    "tool_call_id": "h1",
                    "internal": true
                })),
            ),
            stub_entry(
                "tool_result",
                "image",
                Some(serde_json::json!({"tool_name": "image_read", "tool_call_id": "h1"})),
            ),
            stub_entry("assistant", "answer", None),
        ]);
        let out = collapse_explore_runs(entries, false);
        let stub = out
            .iter()
            .find(|e| e.kind.as_deref() == Some(ENTRY_KIND_EXPLORE_STUB))
            .expect("the run collapses");
        let meta = stub.metadata.as_ref().unwrap();
        assert_eq!(
            meta["steps"],
            serde_json::json!(2),
            "1 thought + 1 standalone result: the hidden call owns nothing visible"
        );
    }

    #[test]
    fn collapse_explore_runs_forwards_the_run_artifact_facts() {
        // The turn-end deliverables banner is derived by the CLIENT from the
        // producing tool_result rows. Folding them away must not fold the facts
        // away too: a history page would then show no banner at all while the
        // live turn showed one, i.e. the same turn reconstructed differently
        // from the same transcript.
        //
        // Forwarded verbatim (minus the pairing keys), one element per
        // fact-carrying row, in log order — the transport does not interpret
        // them (ADR-119: display policy is the client's).
        let doc = serde_json::json!({
            "doc_id": "doc-abc",
            "path": "研发/纪要.md",
            "name": "纪要",
            "version": 2
        });
        let produced = serde_json::json!([{
            "workspace_id": "ws-1",
            "rel_path": "out/report.md",
            "mime": "text/markdown",
            "bytes": 42,
            "created": true
        }]);
        let entries = indexed(vec![
            stub_entry("user", "go", None),
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "mcp_x__doc_write", "tool_call_id": "c1"}))),
            stub_entry(
                "tool_result",
                "ok",
                Some(serde_json::json!({
                    "tool_name": "mcp_x__doc_write",
                    "tool_call_id": "c1",
                    "doc": doc,
                })),
            ),
            // A call that produced nothing carries no fact: it must not add an
            // element (the row payload stays as light as the fold promised).
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "bash", "tool_call_id": "c2"}))),
            stub_entry("tool_result", "done", Some(serde_json::json!({"tool_name": "bash", "tool_call_id": "c2"}))),
            stub_entry(
                "tool_result",
                "written",
                Some(serde_json::json!({
                    "tool_name": "file_write",
                    "tool_call_id": "c3",
                    "produced": produced,
                })),
            ),
            stub_entry("assistant", "answer", None),
        ]);

        let out = collapse_explore_runs(entries, false);
        let meta = out[1].metadata.as_ref().unwrap();
        let facts = meta["facts"].as_array().expect("stub must carry the run's facts");
        assert_eq!(facts.len(), 2, "one element per fact-carrying row: {facts:?}");
        assert_eq!(facts[0]["doc"], doc);
        assert_eq!(facts[1]["produced"], produced);
        // The pairing keys are the detail read's business, not the banner's;
        // forwarding metadata verbatim would make every element carry them.
        assert!(facts[0].get("tool_name").is_none(), "{facts:?}");
        assert!(facts[0].get("tool_call_id").is_none(), "{facts:?}");
    }

    #[test]
    fn a_run_without_artifact_facts_carries_no_facts_key() {
        // Absence, not an empty array: a page of plain tool calls must cost
        // exactly what it cost before this key existed, and a client can tell
        // "nothing produced" from "an older Runtime did not forward anything"
        // by the key being absent.
        let entries = indexed(vec![
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "bash", "tool_call_id": "c1"}))),
            stub_entry("tool_result", "done", Some(serde_json::json!({"tool_name": "bash", "tool_call_id": "c1"}))),
            stub_entry("assistant", "answer", None),
        ]);
        let out = collapse_explore_runs(entries, false);
        let meta = out[0].metadata.as_ref().unwrap();
        assert!(meta.get("facts").is_none(), "no facts key on a bare run: {meta}");
    }

    #[test]
    fn collapse_explore_runs_steps_counts_rendered_entries_not_raw_rows() {
        // Field report 1 (t-01412679): the chip read ~2x the truth for a
        // tool-heavy run and dropped by half on expand. 4 calls + their 4
        // results = 8 raw rows but 4 rendered entries; the same shape at the
        // reported 44 raw / 26 rendered sizes (8 thoughts + 18 calls +
        // 18 results) must land on 26.
        let mut entries = Vec::new();
        for i in 0..4 {
            entries.push(stub_entry(
                "tool_call",
                "{}",
                Some(serde_json::json!({"tool_name": "bash", "tool_call_id": format!("c{i}")})),
            ));
            entries.push(stub_entry(
                "tool_result",
                "done",
                Some(serde_json::json!({"tool_name": "bash", "tool_call_id": format!("c{i}")})),
            ));
        }
        let out = collapse_explore_runs(indexed(entries), false);
        assert_eq!(out.len(), 1);
        let meta = out[0].metadata.as_ref().unwrap();
        assert_eq!(meta["raw_count"], serde_json::json!(8));
        assert_eq!(meta["steps"], serde_json::json!(4));

        let mut big = Vec::new();
        let mut id = 0;
        for round in 0..8 {
            big.push(stub_entry("thought", "t", None));
            // 8 thoughts + 18 calls + 18 results = 44 raw rows, 26 rendered.
            for _ in 0..if round < 6 { 3 } else { 0 } {
                big.push(stub_entry(
                    "tool_call",
                    "{}",
                    Some(serde_json::json!({"tool_name": "bash", "tool_call_id": format!("c{id}")})),
                ));
                big.push(stub_entry(
                    "tool_result",
                    "done",
                    Some(serde_json::json!({"tool_name": "bash", "tool_call_id": format!("c{id}")})),
                ));
                id += 1;
            }
        }
        let out = collapse_explore_runs(indexed(big), false);
        let meta = out[0].metadata.as_ref().unwrap();
        assert_eq!(meta["raw_count"], serde_json::json!(44));
        assert_eq!(meta["steps"], serde_json::json!(26));
    }

    #[test]
    fn collapse_explore_runs_stub_keeps_first_row_identity() {
        // The frontend derives an explore block's cache key from the run's
        // FIRST row id (`block-${items[0].id}`). The stub must carry that id
        // so stub / raw / live paths share one key.
        let first = stub_entry("thought", "reasoning", None);
        let first_id = first.id.clone();
        let first_ts = first.ts.clone();
        let entries = indexed(vec![
            first,
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "bash"}))),
        ]);
        let out = collapse_explore_runs(entries, false);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].id, first_id);
        assert_eq!(out[0].ts, first_ts);
        assert_eq!(out[0].role, "assistant", "legacy role-switching readers must not meet an unknown role");
    }

    #[test]
    fn collapse_explore_runs_breaks_on_gaps_and_non_explore_rows() {
        // A coordinate gap (corrupt line skipped by the reader) must end a
        // run: a stub may never advertise rows the page reader did not see.
        let a = stub_entry("thought", "t1", None);
        let b = stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "x"})));
        let c = stub_entry("thought", "t2", None);
        let d = stub_entry("tool_result", "r", Some(serde_json::json!({"tool_name": "x"})));
        let entries = vec![(0u64, a), (1, b), (3, c), (4, d)];
        let out = collapse_explore_runs(entries, false);
        assert_eq!(out.len(), 2, "two stubs, the gap split them");
        assert_eq!(out[0].metadata.as_ref().unwrap()["end"], serde_json::json!(2));
        assert_eq!(out[1].metadata.as_ref().unwrap()["start"], serde_json::json!(3));
        assert_eq!(out[1].metadata.as_ref().unwrap()["end"], serde_json::json!(5));
    }

    #[test]
    fn collapse_explore_runs_hidden_row_does_not_split_a_run() {
        // The reported bug: `image_read` appends a `metadata.internal = true`
        // user row mid-run (its `<tool_image>` feedback), and a run split at
        // that row reached the client as two adjacent chips — the first of
        // which reads "exploring…" forever, because a chip only says "explored"
        // when a non-explore block follows it.
        //
        // A hidden row is not a record: it is swallowed by the run it sits in
        // (the span must cover it — `start` / `end` are raw coordinates), it
        // contributes no step, and it never reaches the page.
        let mut internal = stub_entry("user", "<tool_image path=\"x\"/>", None);
        internal.metadata = Some(serde_json::json!({ META_KEY_INTERNAL: true }));
        let entries = indexed(vec![
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "image_read", "tool_call_id": "i1"}))),
            stub_entry("tool_result", "r", Some(serde_json::json!({"tool_name": "image_read", "tool_call_id": "i1"}))),
            internal,
            stub_entry("thought", "looks good", None),
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "bash"}))),
        ]);
        let out = collapse_explore_runs(entries, false);
        assert_eq!(out.len(), 1, "one run, one stub — never two halves");
        let meta = out[0].metadata.as_ref().unwrap();
        assert_eq!(meta["start"], serde_json::json!(0));
        assert_eq!(meta["end"], serde_json::json!(5), "the span still covers the hidden row");
        assert_eq!(meta["raw_count"], serde_json::json!(5));
        assert_eq!(meta["steps"], serde_json::json!(3), "1 call + 1 thought + 1 call");
        assert_eq!(meta["tools"], serde_json::json!(["image_read", "bash"]));
    }

    #[test]
    fn collapse_explore_runs_drops_a_hidden_row_outside_a_run() {
        // A page is the reader's transcript: a hidden row between two bubbles is
        // nobody's record, so it does not survive as one.
        let mut internal = stub_entry("user", "<tool_image/>", None);
        internal.metadata = Some(serde_json::json!({ META_KEY_INTERNAL: true }));
        let entries = indexed(vec![
            stub_entry("assistant", "before", None),
            internal,
            stub_entry("assistant", "after", None),
        ]);
        let out = collapse_explore_runs(entries, false);
        let contents: Vec<&str> = out.iter().map(|e| e.content.as_str()).collect();
        assert_eq!(contents, vec!["before", "after"]);
    }

    #[test]
    fn a_hidden_row_is_never_a_record_boundary() {
        // The record map decides where a page may start; a row the reader cannot
        // see must be passable, or the page is cut exactly where the reader sees
        // no cut (the two-chips shape again, this time from paging).
        let row = |role: &str, meta: Option<serde_json::Value>| {
            serde_json::to_vec(&stub_entry(role, "x", meta)).unwrap()
        };
        assert!(!continues_record_log_row(&row("user", None)));
        assert!(continues_record_log_row(&row("thought", None)));
        assert!(continues_record_log_row(&row(
            "user",
            Some(serde_json::json!({ META_KEY_INTERNAL: true }))
        )));
        assert!(continues_record_log_row(&row(
            "system",
            Some(serde_json::json!({ META_KEY_ROTATION_HANDOFF: true }))
        )));
    }

    #[test]
    fn collapse_explore_runs_caps_tools_list() {
        let mut entries: Vec<ConversationEntry> = Vec::new();
        for i in 0..60 {
            entries.push(stub_entry(
                "tool_call",
                "{}",
                Some(serde_json::json!({"tool_name": format!("t{}", i)})),
            ));
        }
        // Mid-log page: a page that ENDS on the run leaves it raw (see the
        // tail test below), so this fixture is explicitly not the tail.
        let out = collapse_explore_runs(indexed(entries), false);
        assert_eq!(out.len(), 1);
        let meta = out[0].metadata.as_ref().unwrap();
        assert_eq!(meta["tools"].as_array().unwrap().len(), 50);
        assert_eq!(meta["tools_truncated"], serde_json::json!(true));
        assert_eq!(meta["raw_count"], serde_json::json!(60));
    }

    #[test]
    fn snap_to_record_boundaries_never_cuts_a_run() {
        // 0 user | 1..3 run | 4 assistant | 5..6 run | 7 assistant
        let explore = [false, true, true, false, true, true, false, false];
        // A cut in the middle of the first run walks back to its first row…
        assert_eq!(snap_to_record_boundaries(&explore, 2, 3), (1, 3));
        // …and a cut at its last row walks forward to the run's end.
        assert_eq!(snap_to_record_boundaries(&explore, 0, 2), (0, 3));
        // Both edges inside one run → the page is exactly that run.
        assert_eq!(snap_to_record_boundaries(&explore, 2, 3), (1, 3));
        // A window that already starts and ends on boundaries is untouched.
        assert_eq!(snap_to_record_boundaries(&explore, 4, 7), (4, 7));
        // Whole-log window stays whole-log.
        assert_eq!(snap_to_record_boundaries(&explore, 0, 8), (0, 8));
        // Empty window is not widened.
        assert_eq!(snap_to_record_boundaries(&explore, 4, 4), (4, 4));
    }

    #[test]
    fn snap_to_record_boundaries_treats_a_hidden_row_as_passable() {
        // 0 user | 1..2 run | 3 HIDDEN | 4..5 run | 6 assistant. The bitmap marks
        // rows that CONTINUE a record, so the hidden row is `true`; a window edge
        // landing on it must walk outward exactly as it does inside a run, or the
        // page cuts a run the reader sees as one.
        let continues = [false, true, true, true, true, true, false];
        assert_eq!(snap_to_record_boundaries(&continues, 3, 4), (1, 6));
        assert_eq!(snap_to_record_boundaries(&continues, 1, 2), (1, 6));
        // A window that already sits on record edges is untouched.
        assert_eq!(snap_to_record_boundaries(&continues, 0, 1), (0, 1));
        assert_eq!(snap_to_record_boundaries(&continues, 6, 7), (6, 7));
    }

    #[test]
    fn paging_through_the_log_never_splits_a_run() {
        // The property the whole record-page design exists for: walk the log one
        // page at a time and every run must arrive as exactly ONE stub whose span
        // is one of the real runs. A partial run — the shape that painted one run
        // as two chips — cannot appear, and the offsets chain without a gap or an
        // overlap.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sess.jsonl");
        let row = |id: &str, i: usize, role: &str| {
            format!(
                r#"{{"id":"{id}","ts":"2026-01-01T12:00:{i:02}.000Z","role":"{role}","content":"x"}}"#
            )
        };
        let hidden = |id: &str, i: usize| {
            format!(
                r#"{{"id":"{id}","ts":"2026-01-01T12:00:{i:02}.000Z","role":"user","content":"<tool_image/>","metadata":{{"internal":true}}}}"#
            )
        };
        let lines = vec![
            row("r0", 0, "user"),
            row("r1", 1, "thought"),     // run A = [1,4)
            row("r2", 2, "tool_call"),
            row("r3", 3, "tool_result"),
            row("r4", 4, "assistant"),
            row("r5", 5, "thought"),     // run B = [5,9): its 7th row is a
            row("r6", 6, "tool_call"),   // HIDDEN row (the `image_read`
            row("r7", 7, "tool_result"), // `<tool_image>` feedback), which the
            hidden("r8", 8),             // reader must not see as a cut
            row("r9", 9, "assistant"),
        ];
        std::fs::write(&path, lines.join("
") + "
").unwrap();

        let mut offset = 0u64;
        let mut seen: Vec<(u64, u64)> = Vec::new();
        let mut stubs: Vec<(u64, u64)> = Vec::new();
        let mut hidden_rows_shipped = 0;
        while offset < 10 {
            let page = read_messages_paginated_indexed(&path, offset, 2, false, PageUnit::Records)
                .unwrap();
            assert!(page.limit > 0, "paging must make progress at offset {offset}");
            assert_eq!(page.offset, offset, "pages chain without a gap");
            let span = page.limit as u64;
            seen.push((page.offset, page.offset + span));
            // The projection the reader gets (see `get_messages`'s Stub branch).
            let reaches_tail = page.reaches_log_tail();
            let records = collapse_explore_runs(page.messages, reaches_tail);
            for e in &records {
                if e.is_hidden() {
                    hidden_rows_shipped += 1;
                }
                if e.kind.as_deref() != Some(ENTRY_KIND_EXPLORE_STUB) {
                    continue;
                }
                let meta = e.metadata.as_ref().unwrap();
                stubs.push((
                    meta["start"].as_u64().unwrap(),
                    meta["end"].as_u64().unwrap(),
                ));
            }
            offset = page.offset + span;
        }
        assert_eq!(offset, 10, "the walk covers the whole log");
        assert_eq!(seen, vec![(0, 4), (4, 9), (9, 10)], "no gap, no overlap");
        assert_eq!(
            stubs,
            vec![(1, 4), (5, 9)],
            "each run arrives once, as a whole — the hidden row does not split run B"
        );
        assert_eq!(
            hidden_rows_shipped, 0,
            "an invisible row is not a record: it never reaches the page"
        );
    }

    #[test]
    fn a_raw_window_opening_inside_a_run_keeps_the_runs_first_row_identity() {
        // Raw windows are not snapped to record boundaries, so one may open in
        // the middle of a run. The block id must still be the run's FIRST row:
        // identity is a property of the log, not of the window. Measured on a
        // live session log before the seed existed — a `tool_call` and its own
        // `tool_result` came back with different block ids because a page edge
        // sat between them, and one run reached the reader as two blocks.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sess.jsonl");
        let row = |id: &str, i: usize, role: &str| {
            format!(
                r#"{{"id":"{id}","ts":"2026-01-01T12:00:{i:02}.000Z","role":"{role}","content":"x"}}"#
            )
        };
        let lines = [
            row("r0", 0, "user"),
            row("r1", 1, "thought"), // run = [1,4)
            row("r2", 2, "tool_call"),
            row("r3", 3, "tool_result"),
            row("r4", 4, "assistant"),
        ];
        std::fs::write(&path, lines.join("
") + "
").unwrap();

        // The whole log in one window: the run's first row opens it.
        let whole = read_messages_paginated_indexed(&path, 0, 10, false, PageUnit::Rows).unwrap();
        let whole_ids = annotate_record_identities_from(
            record_seed_at(&path, whole.offset),
            whole.messages.iter().map(|(_, e)| e),
            true,
        );
        assert_eq!(whole_ids[1].block_id, "r1");

        // A window whose first row is the run's THIRD row names the same block.
        let edge = read_messages_paginated_indexed(&path, 2, 2, false, PageUnit::Rows).unwrap();
        let edge_ids = annotate_record_identities_from(
            record_seed_at(&path, edge.offset),
            edge.messages.iter().map(|(_, e)| e),
            false,
        );
        assert_eq!(
            edge_ids.iter().map(|i| i.block_id.as_str()).collect::<Vec<_>>(),
            vec!["r1", "r1"],
            "a window edge is not a record boundary"
        );

        // And a window that really does open a record still opens one.
        let next = read_messages_paginated_indexed(&path, 4, 1, false, PageUnit::Rows).unwrap();
        let next_ids = annotate_record_identities_from(
            record_seed_at(&path, next.offset),
            next.messages.iter().map(|(_, e)| e),
            true,
        );
        assert_eq!(next_ids[0].block_id, "r4");
    }

    #[test]
    fn read_messages_paginated_indexed_returns_whole_runs() {
        // t-01412679: the page unit is the RECORD. Asking for a raw window that
        // straddles a run must return the whole run, with offset/limit echoing
        // the span actually covered — otherwise the client receives half a run
        // as a stub and half as raw rows and renders the run twice.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sess.jsonl");
        let lines = [
            r#"{"id":"r0","ts":"2026-01-01T12:00:00.000Z","role":"user","content":"go"}"#,
            r#"{"id":"r1","ts":"2026-01-01T12:00:01.000Z","role":"thought","content":"hmm"}"#,
            r#"{"id":"r2","ts":"2026-01-01T12:00:02.000Z","role":"tool_call","content":"{}","metadata":{"tool_name":"bash","tool_call_id":"c1"}}"#,
            r#"{"id":"r3","ts":"2026-01-01T12:00:03.000Z","role":"tool_result","content":"ok","metadata":{"tool_call_id":"c1"}}"#,
            r#"{"id":"r4","ts":"2026-01-01T12:00:04.000Z","role":"assistant","content":"done"}"#,
        ];
        std::fs::write(&path, lines.join("
") + "
").unwrap();

        // Ask for rows [1,3): the run is [1,4), so the page must be [1,4).
        let page = read_messages_paginated_indexed(&path, 1, 2, false, PageUnit::Records).unwrap();
        assert_eq!(page.offset, 1, "offset echoes the snapped start");
        assert_eq!(page.limit, 3, "limit echoes the span actually covered");
        assert_eq!(page.total, 5);
        let coords: Vec<u64> = page.messages.iter().map(|(i, _)| *i).collect();
        assert_eq!(coords, vec![1, 2, 3], "the whole run, no cut");

        // A window that ends inside the run also expands forward.
        let page = read_messages_paginated_indexed(&path, 0, 3, false, PageUnit::Records).unwrap();
        assert_eq!((page.offset, page.limit), (0, 4));
        assert_eq!(page.messages.len(), 4);
    }

    #[test]
    fn collapse_explore_runs_passes_bubbles_through() {
        let entries = indexed(vec![
            stub_entry("user", "hello", None),
            stub_entry("assistant", "hi", None),
            stub_entry("system", "notice", None),
        ]);
        let out = collapse_explore_runs(entries, false);
        assert_eq!(out.len(), 3);
        assert!(out.iter().all(|e| e.kind.is_none()), "no stubs without an explore run");
    }

    #[test]
    fn collapse_explore_runs_leaves_the_trailing_run_raw_at_log_tail() {
        // t-01412679 review C2. A page that holds the newest rows must NOT
        // collapse its trailing run: a pending authorization's `tool_call` is
        // the log's last row (the Desktop can only render Allow/Deny inside the
        // block that owns that row), and an open run keeps growing — a stub
        // frozen over it would duplicate the live rows it advertises.
        let entries = indexed(vec![
            stub_entry("user", "go", None),
            stub_entry("thought", "reasoning", None),
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "bash", "tool_call_id": "c1"}))),
        ]);
        let at_tail = collapse_explore_runs(entries.clone(), true);
        assert_eq!(at_tail.len(), 3, "user + the raw run, nothing collapsed");
        assert!(at_tail.iter().all(|e| e.kind.is_none()));
        assert_eq!(at_tail[2].role, "tool_call", "the pending row stays addressable by tool_call_id");

        // Same rows, mid-log page: the run is behind us and collapses. This is
        // what makes the rule bounded — once the run finishes (a bubble
        // follows), it folds like any other.
        let mid_log = collapse_explore_runs(entries, false);
        assert_eq!(mid_log.len(), 2, "user + one stub");
        assert_eq!(mid_log[1].kind.as_deref(), Some(ENTRY_KIND_EXPLORE_STUB));
        assert_eq!(mid_log[1].metadata.as_ref().unwrap()["start"], serde_json::json!(1));
        assert_eq!(mid_log[1].metadata.as_ref().unwrap()["end"], serde_json::json!(3));
    }

    #[test]
    fn collapse_explore_runs_collapses_earlier_runs_at_log_tail() {
        // Only the TRAILING run is exempt: a finished run earlier in the newest
        // page still folds, so compression is not lost wholesale.
        let entries = indexed(vec![
            stub_entry("user", "go", None),
            stub_entry("thought", "old reasoning", None),
            stub_entry("tool_result", "ok", None),
            stub_entry("assistant", "first answer", None),
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "bash"}))),
        ]);
        let out = collapse_explore_runs(entries, true);
        assert_eq!(out.len(), 4, "user, stub, answer, raw trailing tool_call");
        assert_eq!(out[1].kind.as_deref(), Some(ENTRY_KIND_EXPLORE_STUB));
        assert_eq!(out[1].metadata.as_ref().unwrap()["start"], serde_json::json!(1));
        assert_eq!(out[1].metadata.as_ref().unwrap()["end"], serde_json::json!(3));
        assert_eq!(out[3].role, "tool_call");
        assert!(out[3].kind.is_none());
    }

    #[test]
    fn read_paginated_indexed_matches_plain_reader() {
        // The stub page and the raw page must agree on WHERE the window is —
        // one shared `window_for`, exercised through both readers.
        let temp_dir = TempDir::new().unwrap();
        let conv_dir = temp_dir.path().join("conversations");
        std::fs::create_dir_all(&conv_dir).unwrap();
        let path = conv_dir.join("coord.jsonl");
        let mut lines = String::new();
        for i in 0..10 {
            let role = if i % 2 == 0 { "user" } else { "assistant" };
            lines.push_str(&format!(
                "{{\"id\":\"m{}\",\"ts\":\"2026-01-01T12:00:00.000Z\",\"role\":\"{}\",\"content\":\"c{}\"}}\n",
                i, role, i
            ));
        }
        std::fs::write(&path, &lines).unwrap();

        for (offset, limit, tail) in [(0u64, 3u32, false), (4, 3, false), (0, 3, true), (0, 100, true)] {
            let plain = read_messages_paginated(&path, offset, limit, tail).unwrap();
            let page = read_messages_paginated_indexed(&path, offset, limit, tail, PageUnit::Rows).unwrap();
            assert_eq!(plain.offset, page.offset, "offset echo diverged at ({offset},{limit},{tail})");
            assert_eq!(plain.total, page.total);
            assert_eq!(plain.limit, page.limit, "one window arithmetic, one echoed span");
            assert_eq!(plain.messages.len(), page.messages.len());
            for (slot, (di, e)) in page.messages.iter().enumerate() {
                assert_eq!(di, &((page.offset as usize + slot) as u64), "coordinate slid at slot {slot}");
                assert_eq!(e.id, plain.messages[slot].id);
            }
        }
    }

    #[test]
    fn read_paginated_indexed_survives_corrupt_line() {
        // The coordinate hazard `read_entries_indexed` documents, on the
        // page path: the row AFTER a corrupt line keeps its true coordinate,
        // so a stub built from it advertises the right range.
        let temp_dir = TempDir::new().unwrap();
        let conv_dir = temp_dir.path().join("conversations");
        std::fs::create_dir_all(&conv_dir).unwrap();
        let path = conv_dir.join("hole.jsonl");
        std::fs::write(
            &path,
            "{\"id\":\"m0\",\"ts\":\"2026-01-01T12:00:00.000Z\",\"role\":\"user\",\"content\":\"go\"}\n\
             not-json\n\
             {\"id\":\"m2\",\"ts\":\"2026-01-01T12:00:00.000Z\",\"role\":\"thought\",\"content\":\"t\"}\n\
             {\"id\":\"m3\",\"ts\":\"2026-01-01T12:00:00.000Z\",\"role\":\"tool_call\",\"content\":\"{}\",\"metadata\":{\"tool_name\":\"bash\"}}\n",
        )
        .unwrap();

        let page = read_messages_paginated_indexed(&path, 0, 10, false, PageUnit::Rows).unwrap();
        assert_eq!(page.total, 4, "the corrupt line still counts as a raw entry");
        assert_eq!(page.messages.len(), 3);
        assert_eq!(page.offset, 0);
        // The echoed span is the WINDOW, not the parsed rows: a hole must not
        // shorten the cursor (`next_offset = offset + limit`) — review C1.
        assert_eq!(page.limit, 4);
        assert!(page.reaches_log_tail(), "window covers the whole log");

        let out = collapse_explore_runs(page.messages, false);
        // user row, then a stub for [2,4) — coordinate 1 (the hole) is not
        // inside any advertised range.
        assert_eq!(out.len(), 2);
        let meta = out[1].metadata.as_ref().unwrap();
        assert_eq!(meta["start"], serde_json::json!(2));
        assert_eq!(meta["end"], serde_json::json!(4));
    }

}
