//! Background JSONL writer thread and its command channel.

use std::io::{Seek, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
use tokio::sync::oneshot;

use super::entry::{continues_record, ConversationEntry, ENTRY_KIND_COMPACTION};
use super::log_index::{reconcile_log, LogIndex, LogLineKind, LogSpan};
use super::read::starts_turn;

/// Commands sent to the background writer thread.
pub enum WriterCommand {
    /// Append a conversation entry to the JSONL file.
    AppendEntry(ConversationEntry),
    /// Append a compaction marker entry synchronously.
    ///
    /// Behaviourally identical to [`WriterCommand::AppendEntry`] for a
    /// `kind == "compaction"` entry, but the writer sends a reply on
    /// `done` only **after** it has seeked, written the entry, and updated
    /// the shared `last_compaction_offset` Arc.
    ///
    /// This synchronous handshake is required so that the caller (typically
    /// `ConversationSession::append_compaction_event`) can guarantee that
    /// the very next `write_meta()` reads a non-stale `last_compaction_offset`
    /// from the shared Arc. Without it, the writer thread is fire-and-forget
    /// and any `write_meta()` racing the writer would observe `None`
    /// and persist a stale meta file, defeating ADR-024's O(1) restore offset.
    ///
    /// Uses `std::sync::mpsc::SyncSender` rather than `tokio::sync::oneshot`
    /// because the writer is a `std::thread` (uses `blocking_recv` on the
    /// tokio mpsc above) and the caller is invoked from inside the async
    /// session-task loop — `tokio::oneshot::blocking_recv` panics if called
    /// from within a tokio runtime context, while a std sync_channel is
    /// safe to block on from any context (async task or not).
    ///
    /// Compaction is rare (only at 80%+ context pressure), so the
    /// synchronous blocking cost is negligible.
    AppendCompactionEntry {
        entry: ConversationEntry,
        done: std::sync::mpsc::SyncSender<()>,
        /// When false, the JSONL row is still written for the UI, but
        /// `last_compaction_offset` is left alone so restore keeps the
        /// prior LLM summary (or full history) as its anchor. Used by the
        /// tool-fold fallback (`CompactionMode::ToolFold`).
        update_restore_anchor: bool,
    },
    /// ADR-060 v2 §5.4: synchronous flush — call `file.flush()` and reply on
    /// `done` once all previously-enqueued `AppendEntry` commands have been
    /// physically written to disk. Used by the compact-and-inject path to
    /// guarantee the synthetic `tool_call` / `tool_result` rows appended
    /// after the compaction event are durable before `compact_history_if_needed`
    /// returns, so a process restart immediately after compaction does not
    /// race the writer and lose the round.
    ///
    /// Without this handshake, the writer is fire-and-forget and the test
    /// harness (and any caller that depends on post-compaction durability)
    /// could observe a JSONL file that does not yet contain the injected
    /// round — `restore_history_from_jsonl` would then return just the
    /// compaction marker, and the canonical todo state would be lost.
    ///
    /// As with `AppendCompactionEntry`, `tokio::oneshot` is safe here because
    /// the writer awaits via `blocking_recv` and the caller's `.await` on the
    /// returned receiver hops back to the async runtime context.
    Flush { done: oneshot::Sender<()> },
    /// ADR-106 D4/D5 + the terminal-card doorbell ordering: a *synchronous*
    /// FIFO barrier. The writer replies on `done` only after it has reached this
    /// command, which — single-consumer FIFO — means every previously-enqueued
    /// `RoundSnapshot` has already run its (synchronous) `append_record` into the
    /// round side table. The round doorbell (`publish_round_state`) rides the
    /// chunk channel, a path the writer cannot order against; ringing it without
    /// this barrier lets the Chat be told to re-read before the record it names
    /// is durable, so a finished block reads its old "running" state until the
    /// next remount or the interval backstop.
    ///
    /// Uses `std::sync::mpsc::SyncSender` (not `tokio::oneshot`) because the
    /// caller is the synchronous `publish_round_state`, reachable from inside a
    /// tokio task where `tokio::oneshot::blocking_recv` would panic; a std
    /// sync_channel is safe to block on from any context.
    SyncBarrier { done: std::sync::mpsc::SyncSender<()> },
    /// ADR-106 D2/D4: write a round snapshot line into the session's round side
    /// table.
    ///
    /// Sent by [`ConversationSession::end_round`] (terminal) and
    /// [`ConversationSession::snapshot_round`] (non-terminal, e.g. the card a round
    /// is blocked on). Routed through the writer channel rather than written
    /// directly so the side table keeps the *same* single writer as the JSONL —
    /// a snapshot enqueued after an entry can never land before it (ADR-092).
    RoundSnapshot {
        round_id: String,
        terminal: bool,
        status: Option<String>,
        card: Option<serde_json::Value>,
    },
    /// ADR-106 D3/D4: make a round addressable in the index **before** the Chat row
    /// that references it can be read.
    ///
    /// Ordered through the same writer channel as the JSONL and the snapshots, for
    /// two reasons: the side table keeps its single writer (ADR-092), and FIFO with
    /// the entry appends means the marker is on disk before the round's first row
    /// snapshot — which is what lets the later snapshot carry the coordinate over it.
    ///
    /// Synchronous (`done` replies only after the line is flushed): the caller writes
    /// a Chat reference row immediately afterwards, and a reader that can see that row
    /// must be able to resolve the round it names.
    AnnounceRound {
        round_id: String,
        done: std::sync::mpsc::SyncSender<()>,
    },
    /// Flush and shut down the writer.
    Shutdown(oneshot::Sender<()>),
}

/// Background writer that exclusively owns the JSONL file handle.
///
/// ADR-024: the writer no longer manages a metadata header line.
/// Metadata is stored in a separate per-session file (`meta/{session_id}.json`).
pub struct ConversationWriter {
    file: std::fs::File,
    receiver: mpsc::UnboundedReceiver<WriterCommand>,
    /// ADR-024: absolute byte offset of the most recent compaction marker,
    /// shared with `ConversationSession` (the writer updates it on every
    /// compaction write; the session reads it in `build_meta`).
    /// `None` if no compaction has been written during this writer's lifetime.
    last_compaction_offset: Arc<std::sync::Mutex<Option<u64>>>,
    /// ADR-022: Committed line count — incremented after each successful
    /// disk write so `read_messages_since` never sees a count ahead of
    /// the actual file.
    committed_lines: Arc<AtomicUsize>,
    /// Path of the JSONL file (for post-write log-index reconciliation).
    log_path: PathBuf,
    /// Shared line index for this log. The writer advances it after every
    /// successful write and BEFORE incrementing `committed_lines`, so a
    /// reader that observes `committed_lines = N` is guaranteed to find an
    /// index covering at least N lines (ADR-022 ordering invariant).
    log: Arc<Mutex<LogIndex>>,
    /// ADR-106 D4: path of this session's round side table.
    rounds_path: PathBuf,
    /// ADR-106 D2: the round currently being appended, shared with
    /// [`ConversationSession`] so the turn code can read back what the writer saw.
    active_round: Arc<Mutex<crate::middleware::domain::conversation::rounds::ActiveRound>>,
}

impl ConversationWriter {
    /// Create a new writer.
    #[allow(clippy::too_many_arguments)] // thread-handoff ctor; a struct here only hides the call site
    pub(super) fn new(
        file: std::fs::File,
        receiver: mpsc::UnboundedReceiver<WriterCommand>,
        last_compaction_offset: Arc<std::sync::Mutex<Option<u64>>>,
        committed_lines: Arc<AtomicUsize>,
        log_path: PathBuf,
        log: Arc<Mutex<LogIndex>>,
        rounds_path: PathBuf,
        active_round: Arc<Mutex<crate::middleware::domain::conversation::rounds::ActiveRound>>,
    ) -> Self {
        Self {
            file,
            receiver,
            last_compaction_offset,
            committed_lines,
            log_path,
            log,
            rounds_path,
            active_round,
        }
    }

    /// §6/§7 fast path: fold the line just written into the log index without
    /// re-reading the file. The writer is the sole appender while a session is
    /// active, so the appended `(offset, len)` always continues the index; the
    /// rare desync (an external writer truncated or rotated the log) falls back
    /// to a full reconcile so the shared index never drifts from disk. Called
    /// before `committed_lines` advances (ADR-022): a reader that sees the new
    /// count can always resolve it against the index.
    ///
    /// Returns the line's ADR-050 **data index** (its position among `Data`
    /// lines), or `None` when the line is blank / a legacy header — the coordinate
    /// ADR-106 D4 records in the round side table.
    fn commit_appended_line(
        &self,
        offset: u64,
        len: u64,
        record_continues: bool,
        starts_turn: bool,
    ) -> Option<u64> {
        let mut idx = match self.log.lock() {
            Ok(g) => g,
            Err(_) => return None,
        };
        let continues = offset == idx.end && idx.spans.last().is_none_or(|s| s.terminated);
        if continues {
            let data_index = idx.total_data;
            idx.total_data += 1;
            idx.spans.push(LogSpan {
                offset,
                len,
                terminated: true,
                kind: LogLineKind::Data,
                data_index: Some(data_index),
            });
            // The record map is appended in the SAME breath as the span and the
            // coordinate — the three are one row's three views. A fast path that
            // advances `total_data` without it desyncs the map from the
            // coordinates, and `snap_to_record_boundaries` then reads past its
            // end (the record page returns 500 and the chat surface renders
            // empty). `record_continues.len()` is therefore an invariant of
            // the index, not a hint.
            idx.record_continues.push(record_continues);
            idx.turn_starts.push(starts_turn);
            idx.end = offset + len;
            Some(data_index)
        } else {
            if let Err(e) = reconcile_log(&self.log_path, &mut idx) {
                tracing::warn!("conversation writer: log index reconcile failed: {e}");
                return None;
            }
            idx.spans.last().and_then(|s| s.data_index)
        }
    }

    /// ADR-106 D2/D4: fold one committed entry into the round index.
    ///
    /// The round identity comes from the entry's own metadata, never from its
    /// position — D2 forbids inferring a round from ordering. Snapshot writes are
    /// best-effort: a side-table failure must never cost the transcript its entry,
    /// so every error path here is a `warn` (ADR-097 disposability).
    fn note_round(&self, entry: &ConversationEntry, data_index: u64) {
        if entry
            .metadata
            .as_ref()
            .and_then(|m| m.get(crate::middleware::domain::conversation::rounds::META_KEY_ROUND_ID))
            .is_none()
        {
            return;
        }
        let mut guard = match self.active_round.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let records = guard.note_entry(entry, data_index);
        drop(guard);
        for rec in records {
            if let Err(e) = crate::middleware::domain::conversation::rounds::append_record(&self.rounds_path, &rec) {
                tracing::warn!(
                    path = %self.rounds_path.display(),
                    round_id = %rec.round_id,
                    error = %e,
                    "rounds index: snapshot append failed (entry itself is durable)"
                );
            }
        }
    }

    /// ADR-106 D3/D4: record a round in the side table ahead of its first row, and
    /// make it the one this writer tracks.
    ///
    /// Two things have to be true at the moment the Chat's reference row becomes
    /// visible: the index knows the round (or a projection read answers "not found"
    /// for a run that is about to happen — and D5 caches that answer forever), and the
    /// tracker holds it (or the turn's own `end_round` is refused as "for a round the
    /// writer does not hold", leaving the round open with no way to close it).
    ///
    /// A continuation (the round is already the tracked one) keeps its coordinates; a
    /// round the index already knows is resumed *as recorded*, so a turn that writes no
    /// user row cannot erase the coordinate the transcript still has.
    fn announce_round(&mut self, round_id: &str) {
        let ts = crate::middleware::domain::conversation::rounds::now_ts();
        // Index first: the marker only says "this round exists", so it is safe even if
        // the tracker transition below turns out to be a continuation.
        let known = crate::middleware::domain::conversation::rounds::announce_round(&self.rounds_path, round_id, &ts);
        let mut guard = match self.active_round.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        if guard.round_id == round_id {
            return;
        }
        // The round this writer was holding is not coming back: close it before the
        // slot is reused, exactly as a first stamped entry of another round would.
        if let Some(closed) = guard.forced_closure(&ts)
            && let Err(e) = crate::middleware::domain::conversation::rounds::append_record(&self.rounds_path, &closed)
        {
            tracing::warn!(
                path = %self.rounds_path.display(),
                round_id = %closed.round_id,
                error = %e,
                "rounds index: forced closure append failed while announcing"
            );
        }
        // Resume what the index already recorded — but only an **open** round. A
// terminal record is the round's final word (D5): a re-delivered id must not
// inherit its status, and the new turn's own rows/`end_round` describe what
// this attempt did.
        let resumed = known.as_ref().filter(|rec| !rec.terminal);
        *guard = crate::middleware::domain::conversation::rounds::ActiveRound {
            round_id: round_id.to_string(),
            // With nothing to resume the first user row this turn writes supplies the
            // coordinate; until then the round is recorded with none, which the
            // projection answers as "open, nothing yet".
            user: resumed.and_then(|rec| rec.user),
            answer: resumed.and_then(|rec| rec.answer),
            status: resumed.and_then(|rec| rec.status.clone()),
            card: resumed.and_then(|rec| rec.card.clone()),
        };
    }

    /// Run the writer loop. Blocks until Shutdown is received.
    pub(super) fn run(mut self) {
        while let Some(cmd) = self.receiver.blocking_recv() {
            match cmd {
                WriterCommand::AppendEntry(entry) => {
                    let is_compaction = entry.kind.as_deref() == Some(ENTRY_KIND_COMPACTION);
                    // Capture absolute offset before writing (seek(End(0))
                    // positions us at the byte where the entry will land).
                    let abs_offset = if is_compaction {
                        match self.file.seek(std::io::SeekFrom::End(0)) {
                            Ok(pos) => Some(pos),
                            Err(e) => {
                                tracing::error!("Failed to seek for compaction entry: {}", e);
                                None
                            }
                        }
                    } else {
                        None
                    };
                    match self.write_entry(&entry, abs_offset.is_some()) {
                        Err(e) => tracing::error!("Failed to write conversation entry: {}", e),
                        Ok((start, len)) => {
                            // ADR-022: advance the log index, then committed_lines,
                            // AFTER the entry is physically written to disk. This
                            // guarantees read_messages_since never sees a line count
                            // ahead of the actual file contents, and the index always
                            // backs a count a reader resolves against it.
                            let data_index = self
                                .commit_appended_line(
                                    start,
                                    len,
                                    continues_record(&entry),
                                    starts_turn(&entry),
                                );
                            self.committed_lines.fetch_add(1, Ordering::Relaxed);
                            // ADR-106 D4: record the round coordinate of the line we
                            // just committed while its position is exactly known.
                            if let Some(data_index) = data_index {
                                self.note_round(&entry, data_index);
                            }
                            if let Some(abs) = abs_offset {
                                // ADR-024: absolute offset (no header to subtract from).
                                if let Ok(mut guard) = self.last_compaction_offset.lock() {
                                    *guard = Some(abs);
                                }
                                tracing::debug!(abs_offset = abs, "Recorded compaction offset");
                            }
                        }
                    }
                }
                WriterCommand::AppendCompactionEntry {
                    entry,
                    done,
                    update_restore_anchor,
                } => {
                    // Synchronous compaction write: capture the offset,
                    // write the entry, and (for LLM summaries) update the
                    // shared Arc — all before sending the reply on `done`.
                    // Callers block on `done` so the very next `write_meta()`
                    // reads a fresh `last_compaction_offset` when the anchor
                    // moved. Tool-fold markers pass `update_restore_anchor =
                    // false` so resume still anchors on the prior LLM cut.
                    let abs_offset = match self.file.seek(std::io::SeekFrom::End(0)) {
                        Ok(pos) => Some(pos),
                        Err(e) => {
                            tracing::error!("Failed to seek for compaction entry: {}", e);
                            None
                        }
                    };
                    match self.write_entry(&entry, abs_offset.is_some()) {
                        Err(e) => tracing::error!("Failed to write compaction entry: {}", e),
                        Ok((start, len)) => {
                            // A compaction marker is never part of a round (D4: the
                            // projection reads user / assistant rows only), so the
                            // returned coordinate is deliberately not folded.
                            let _ = self.commit_appended_line(
                                start,
                                len,
                                continues_record(&entry),
                                starts_turn(&entry),
                            );
                            self.committed_lines.fetch_add(1, Ordering::Relaxed);
                            if update_restore_anchor {
                                if let Some(abs) = abs_offset {
                                    if let Ok(mut guard) = self.last_compaction_offset.lock() {
                                        *guard = Some(abs);
                                    }
                                    tracing::debug!(
                                        abs_offset = abs,
                                        "Recorded compaction offset (sync)"
                                    );
                                }
                            } else {
                                tracing::debug!(
                                    "Wrote compaction marker without moving restore anchor (tool-fold)"
                                );
                            }
                        }
                    }
                    // Always reply, even on failure, so the caller never
                    // deadlocks waiting for a `done` that never arrives.
                    // The std sync_channel `send` only fails if the
                    // receiver was dropped (caller panicked before
                    // `recv`), which we treat as benign.
                    let _ = done.send(());
                }
                // ADR-106 D3/D4: announce before the Chat references the round.
                // Always reply, so a caller waiting on `done` cannot deadlock.
                WriterCommand::AnnounceRound { round_id, done } => {
                    self.announce_round(&round_id);
                    let _ = done.send(());
                }
                WriterCommand::RoundSnapshot {
                    round_id,
                    terminal,
                    status,
                    card,
                } => {
                    let rec = match self.active_round.lock() {
                        Ok(mut guard) => {
                            // The round must be the one the writer holds — but it need not
                            // have a coordinate yet: a round is announced before its first
                            // row is written (see `rounds::announce_round`), and a turn that
                            // dies before writing its opener still owes the Chat its real
                            // outcome. Refusing that snapshot is what left such a round
                            // recorded-but-forever-open, i.e. a block that never settles.
                            if guard.round_id != round_id {
                                tracing::warn!(
                                    round_id = %round_id,
                                    tracked = %guard.round_id,
                                    "rounds index: snapshot for a round the writer does not hold"
                                );
                                continue;
                            }
                            let mut rec = guard.snapshot(
                                terminal,
                                card.clone(),
                                status.clone(),
                                &crate::middleware::domain::conversation::rounds::now_ts(),
                            );
                            if terminal && card.is_none() {
                                // An explicit close means nothing is pending: the card a
                                // `waiting` snapshot published was resolved by the very turn
                                // that answers it, so a completed round must not come back
                                // still holding a question. Inheriting is right only for
                                // `forced_closure`, where the round really was abandoned
                                // mid-wait — and a terminal record is cached forever (D5),
                                // so this is the difference between an honest block and a
                                // permanently lying one.
                                rec.card = None;
                            }
                            if !rec.terminal {
                                // A published non-terminal state sticks: the next
                                // coordinate snapshot must not erase the status or the
                                // card, because the fold is last-wins over every record
                                // of the round.
                                guard.status = rec.status.clone();
                                guard.card = rec.card.clone();
                            }
                            rec
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "rounds index: active-round lock poisoned, skipping snapshot");
                            continue;
                        }
                    };
                    if let Err(e) = crate::middleware::domain::conversation::rounds::append_record(&self.rounds_path, &rec) {
                        tracing::warn!(
                            path = %self.rounds_path.display(),
                            round_id = %round_id,
                            error = %e,
                            "rounds index: snapshot append failed"
                        );
                        continue;
                    }
                    if rec.terminal {
                        // A terminal snapshot is final by contract (D4), so the writer
                        // forgets the round. Without this, the next round's first
                        // stamped entry would force-close a round that already has an
                        // outcome and overwrite it with `interrupted` (fold is
                        // last-wins).
                        if let Ok(mut guard) = self.active_round.lock()
                            && guard.round_id == rec.round_id
                        {
                            *guard = crate::middleware::domain::conversation::rounds::ActiveRound::default();
                        }
                    }
                }
                WriterCommand::Shutdown(tx) => {
                    if let Err(e) = self.file.flush() {
                        tracing::error!("Failed to flush conversation file: {}", e);
                    }
                    let _ = tx.send(());
                    break;
                }
                WriterCommand::Flush { done } => {
                    // ADR-060 v2 §5.4: drain any pending AppendEntry commands
                    // first by the simple fact that this arm is reached AFTER
                    // them in FIFO channel order — we are the single consumer
                    // thread. Then `flush()` so the OS commits the writes.
                    if let Err(e) = self.file.flush() {
                        tracing::error!(
                            "Failed to flush conversation file on Flush command: {}",
                            e
                        );
                    }
                    // Always reply, even on failure, so the caller never
                    // deadlocks waiting for a `done` that never arrives.
                    let _ = done.send(());
                }
                WriterCommand::SyncBarrier { done } => {
                    // FIFO single-consumer: reaching this arm means every prior
                    // `RoundSnapshot` already ran its synchronous
                    // `append_record`. Flush the JSONL too so a caller that
                    // depends on transcript durability is covered by the same
                    // barrier, then reply.
                    if let Err(e) = self.file.flush() {
                        tracing::error!(
                            "Failed to flush conversation file on SyncBarrier: {}",
                            e
                        );
                    }
                    let _ = done.send(());
                }
            }
        }
    }

    /// Write a single entry as a JSON line.
    ///
    /// Builds the complete line in memory first, then issues a single
    /// `write_all` call so the OS can apply atomicity for small writes.
    /// Follows up with `sync_data` to flush to disk.
    ///
    /// If `already_positioned` is `true`, the file cursor is already at the
    /// end (set by the caller who captured the pre-write absolute offset).
    ///
    /// Returns the absolute `(start_offset, byte_len)` of the line actually
    /// written (including the trailing newline) so the caller can fold it into
    /// the log index in O(1) without a read-back.
    fn write_entry(
        &mut self,
        entry: &ConversationEntry,
        already_positioned: bool,
    ) -> std::io::Result<(u64, u64)> {
        if !already_positioned {
            // Seek to end for append; handles resume where file position may be at 0
            self.file.seek(std::io::SeekFrom::End(0))?;
        }
        let start = self.file.stream_position()?;
        // Build the complete line in memory first to ensure atomic write
        let mut line = serde_json::to_string(entry)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        line.push('\n');
        let len = line.len() as u64;
        // Single write_all call — OS-level atomicity for small writes
        self.file.write_all(line.as_bytes())?;
        self.file.sync_data()?;
        Ok((start, len))
    }
}
