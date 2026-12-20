//! RuntimeSessionMetadataService — implements SessionMetadataService.
//!
//! ADR-024 / ADR-028 / ADR-040: wraps session scanning, message reading,
//! and agent-level token merging into a single-use case implementation.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;

use crate::middleware::domain::agent::session_state::{SharedLatestSession, SharedSessionSnapshots};
use crate::middleware::domain::conversation::{self, ConversationEntry, SessionScope};
use crate::model::error::{Result, RuntimeError};
use crate::service::agent_token::AgentTokenService;
use crate::service::session_metadata::{
    ChatListingScope, ConversationEntryView, MessageDetailResponse, MessageGroups,
    MessagesResponse, MESSAGES_PAGE_SPAN_MAX, SessionDetail, SessionMetadataService,
    SessionSummary, SessionsListResponse, TokenStatsResponse, TurnPreview, TurnResponse,
    TurnsRequest, TurnsResponse, TURN_PREVIEW_USER_CHARS, TURNS_PAGE_DEFAULT, TURNS_PAGE_MAX,
    TURNS_PAGE_MIN,
};

/// How far into a turn the metadata-only projection reads to find its key.
///
/// A turn OPENS on a human row, so the key is almost always the first row; the
/// window only has to be wide enough to step over rows a scope filter hides.
/// Deliberately not the whole turn: `include_rows = false` exists to avoid
/// reading the turn's content, and reading all of it to name it would defeat it.
const TURNS_KEY_PROBE_ROWS: u64 = 64;

/// The `Active` set and each resident session's stored status, from ONE read.
///
/// `Active` is "present in the in-memory map" (ADR-038 lifecycle;
/// `close_session` removes the key); the status is that same snapshot's
/// `status` field, still in its stored JSON form. Both come from the same
/// acquisition on purpose: a row that says `is_active: true` but carries a
/// status from a different instant would let the client believe a session is
/// still working after it parked, which is exactly the fact this listing
/// exists to report.
///
/// A poisoned per-session guard yields an empty status string — "no readable
/// status", not "not active": the key is the lifecycle fact and the parse step
/// turns the empty string into `None`.
fn resident_snapshots(
    snapshots: &SharedSessionSnapshots,
) -> (
    std::collections::HashSet<String>,
    std::collections::HashMap<String, String>,
) {
    let mut active = std::collections::HashSet::new();
    let mut statuses = std::collections::HashMap::new();
    if let Ok(map) = snapshots.read() {
        for (sid, snap) in map.iter() {
            active.insert(sid.clone());
            let json = snap
                .read()
                .map(|guard| guard.status.clone())
                .unwrap_or_default();
            statuses.insert(sid.clone(), json);
        }
    }
    (active, statuses)
}

/// Parse one snapshot's stored status JSON into the wire DTO.
///
/// The stored string is the serde JSON of the runtime `SessionStatus`
/// (`{"status":"waiting_approval","detail":{...}}`), which the retained
/// `sessions/{sid}/state` topic ships verbatim and both frontends already
/// decode. It is parsed into the DTO rather than passed through so this API
/// stays typed, and a variant the DTO does not model (`errored`) degrades to
/// `None`: an error needs no click, and inventing a status the client cannot
/// name would flip a badge from a guess.
fn parse_live_status(json: &str) -> Option<acowork_core::SessionStatusDto> {
    if json.is_empty() {
        return None;
    }
    let mut value = serde_json::from_str::<serde_json::Value>(json).ok()?;
    // One compatibility shim, and it is the reader's job because the reader
    // outlives the writer: a snapshot or a retained `sessions/{sid}/state`
    // message written before `tool_executing` grew its `tools` list carries
    // the bare tag `{"status":"tool_executing"}`, and adjacent tagging needs
    // the `detail` key to exist for a struct variant. Repairing it is what
    // keeps a session mid-tool-call across a binary swap reading as an
    // unnamed dispatch instead of as no status at all.
    if value.get("status").and_then(|s| s.as_str()) == Some("tool_executing")
        && value.get("detail").is_none()
    {
        value.as_object_mut()?.insert(
            "detail".to_string(),
            serde_json::Value::Object(serde_json::Map::new()),
        );
    }
    serde_json::from_value(value).ok()
}

pub struct RuntimeSessionMetadataService {
    work_dir: PathBuf,
    agent_token: Arc<dyn AgentTokenService>,
    /// Chat Router token ledger — its totals join the disk scan in the
    /// ADR-066 merge so router spend survives a process restart in the
    /// agent counters exactly like session spend.
    chat_usage: Arc<dyn crate::service::ChatUsageService>,
    session_snapshots: SharedSessionSnapshots,
    latest_session: SharedLatestSession,
}

impl RuntimeSessionMetadataService {
    pub fn new(
        work_dir: PathBuf,
        agent_token: Arc<dyn AgentTokenService>,
        chat_usage: Arc<dyn crate::service::ChatUsageService>,
        session_snapshots: SharedSessionSnapshots,
        latest_session: SharedLatestSession,
    ) -> Self {
        Self {
            work_dir,
            agent_token,
            chat_usage,
            session_snapshots,
            latest_session,
        }
    }
}

#[async_trait]
impl SessionMetadataService for RuntimeSessionMetadataService {
    async fn list_sessions(
        &self,
        page: u32,
        size: u32,
        scope: &SessionScope,
        active_only: bool,
        chat: Option<&ChatListingScope>,
    ) -> Result<SessionsListResponse> {
        // Read the snapshot keys once, before the scan: Active = present in
        // the in-memory map (ADR-038 lifecycle; close_session removes the
        // key). Two uses, one read — the `active=true` pre-pagination filter
        // and the per-row `is_active` flag must see the same snapshot.
        //
        // The same read also carries each resident session's live status, so
        // the rows below can report `waiting_approval` / `paused` without a
        // second lock acquisition per row (the status is a field of the very
        // snapshot whose presence defines `is_active`).
        let (active_ids, live_status) = resident_snapshots(&self.session_snapshots);

        let conversations = self.work_dir.join("conversations");
        // ADR-106 D7: the Chat-scoped read rule, handed to the scan as a row
        // predicate so the page slice and `total_*` describe only what this chat
        // may address. Its terminal exclusions come off the intent-binding
        // index — the same small second metadata read the router's candidate
        // pass makes, read here rather than passed in so no caller has to know
        // that finished PM chains are part of the rule. The rule itself lives in
        // `chat_candidates`, which is the only place it may be written.
        let meta_filter = chat.map(|chat| {
            use crate::middleware::domain::agent::session::chat_candidates::{ChatScopeRule, scan_bindings};
            let terminal_session_ids = scan_bindings(&self.work_dir.to_string_lossy())
                .into_iter()
                .filter(|binding| binding.closed)
                .map(|binding| binding.session_id)
                .collect();
            let rule = ChatScopeRule {
                chat_session_id: chat.chat_session_id.clone(),
                owner_user_id: chat.owner_user_id.clone(),
                surface: chat.surface,
                terminal_session_ids,
            };
            let keep: conversation::MetaFilter =
                Box::new(move |meta: &conversation::SessionMeta| rule.allows(meta));
            keep
        });
        let join = conversation::scan_sessions_async_filtered(
            conversations.clone(),
            Some(page),
            Some(size),
            scope.clone(),
            // An empty set is meaningful ("nothing is resident"), so it is
            // passed through as `Some(empty)` and yields an empty page —
            // only `active_only == false` turns the filter off.
            if active_only {
                Some(active_ids.clone())
            } else {
                None
            },
            meta_filter,
        );
        // ADR-066: scan_sessions_async returns a 4-tuple
        // (input, output, cache_read, cache_write) — feed all four into
        // the AgentTokenService merge so the in-process counters
        // recover the cache totals on first scan (e.g. after a
        // process restart, matching the in/out recovery path).
        let (sessions, total_count, (disk_in, disk_out, disk_cache_read, disk_cache_write)) = join
            .await
            .map_err(|e| RuntimeError::Io(std::io::Error::other(e)))?;

        // ADR-028 / ADR-066: merge disk totals into live counters so the
        // in-memory AtomicU64 counters pick up historical totals
        // (cold-start recovery, before the first live push). The values
        // are intentionally NOT echoed into the HTTP response —
        // agent totals belong on the live `context_usage` push path
        // only (regression t-83afab47).
        //
        // The Chat ledger rides the same scan: router spend is persisted
        // in `chat_token_usage`, not in the session metas the join reads,
        // so without this term a restart would drop every chat token the
        // pre-restart counters held (the live counter starts at zero;
        // `merge_token_totals` can only recover what the scan sees).
        let (chat_in, chat_out, chat_cr, chat_cw) = self.chat_usage.ledger_totals();
        self.agent_token.merge_token_totals((
            Some(disk_in.saturating_add(chat_in)),
            Some(disk_out.saturating_add(chat_out)),
            Some(disk_cache_read.saturating_add(chat_cr)),
            Some(disk_cache_write.saturating_add(chat_cw)),
        ));

        let page_sessions: Vec<SessionSummary> = sessions
            .into_iter()
            .map(|s| SessionSummary {
                is_active: active_ids.contains(&s.session_id),
                status: live_status
                    .get(&s.session_id)
                    .and_then(|json| parse_live_status(json)),
                session_id: s.session_id.clone(),
                title: s.title,
                created_at: s.created_at,
                last_active_at: s.last_active_at,
                message_count: s.message_count,
                workspace_id: s.workspace_id,
                model: s.model,
                provider: s.provider,
                visibility: s.visibility,
                initiator: s.initiator,
                can_write: s.can_write,
                authority: s.authority,
                config_fields: s.config_fields,
                // Design 27 §8.2 / ADR-100 D12: the Chat binding is not part
                // of the scan projection, so it is a point read per row on
                // this page only (the scan itself already touched every
                // session). A row whose meta cannot be read simply reports no
                // binding — the client then keeps the direct composer path.
                chat_session_id: conversation::read_session_meta(&conversations, &s.session_id)
                    .ok()
                    .and_then(|m| m.chat_session_id),
            })
            .collect();

        let total_pages = if total_count == 0 {
            0
        } else {
            (total_count as u32).div_ceil(size)
        };

        Ok(SessionsListResponse {
            sessions: page_sessions,
            total_count,
            total_pages,
            page,
            size,
        })
    }

    async fn get_latest_session(&self) -> Result<Option<(String, Option<String>)>> {
        self.latest_session
            .read()
            .map(|g| g.clone())
            .map_err(|_| RuntimeError::Io(std::io::Error::other("latest_session lock poisoned")))
    }

    async fn get_session(&self, session_id: &str) -> Result<SessionDetail> {
        let meta =
            conversation::read_session_meta(&self.work_dir.join("conversations"), session_id)?;

        // Live state snapshot from SessionManager's shared snapshots.
        // Construct the full JSON object the desktop panel expects
        // (status, model, provider, ratio, todos, context_usage).
        let live_state = {
            let snaps = self
                .session_snapshots
                .read()
                .map_err(|_| RuntimeError::Io(std::io::Error::other("lock poisoned")))?;
            match snaps.get(session_id) {
                Some(snap) => match snap.read() {
                    Ok(guard) => {
                        let status: serde_json::Value =
                            serde_json::from_str(&guard.status).unwrap_or(serde_json::Value::Null);
                        let todos: Option<serde_json::Value> = guard
                            .todos_json
                            .as_deref()
                            .and_then(|s| serde_json::from_str(s).ok());
                        let context_usage: Option<serde_json::Value> = guard
                            .context_usage
                            .as_deref()
                            .and_then(|s| serde_json::from_str(s).ok());
                        Some(serde_json::json!({
                            "status": status,
                            "model": guard.model,
                            "provider": guard.provider,
                            "ratio": guard.ratio,
                            "todos": todos,
                            "context_usage": context_usage,
                        }))
                    }
                    Err(_) => None,
                },
                None => None,
            }
        };

        // ADR-047: SessionDetail no longer carries config fields
        // (model, provider, workspace_id, title). Config is served
        // separately by `GET /sessions/{sid}/config` via
        // `SessionConfigService`, which reads from the in-memory
        // `Arc<ConversationSession>` for authoritative values.
        Ok(SessionDetail {
            session_id: meta.session_id,
            created_at: meta.created_at,
            last_active_at: meta.last_active_at,
            message_count: meta.message_count as u32,
            live_state,
        })
    }

    async fn get_messages(
        &self,
        session_id: &str,
        offset: Option<u64>,
        limit: Option<u32>,
        from_tail: bool,
        groups: MessageGroups,
    ) -> Result<MessagesResponse> {
        let file_path = self
            .work_dir
            .join("conversations")
            .join(format!("{}.jsonl", session_id));
        self.get_messages_for_log(
            session_id,
            &file_path,
            crate::service::session_metadata::LogMessagesRequest {
                offset,
                limit,
                from_tail,
                groups,
                recover_envelope_display: false,
            },
        )
        .await
    }

    async fn get_messages_for_log(
        &self,
        session_id: &str,
        log_path: &std::path::Path,
        request: crate::service::session_metadata::LogMessagesRequest,
    ) -> Result<MessagesResponse> {
        let crate::service::session_metadata::LogMessagesRequest {
            offset,
            limit,
            from_tail,
            groups,
            recover_envelope_display,
        } = request;
        let file_path = log_path;

        let off = offset.unwrap_or(0);
        let lim = limit
            .unwrap_or(50)
            .clamp(1, crate::service::session_metadata::MESSAGES_PAGE_SPAN_MAX);

        // The two projections share ONE window arithmetic and ONE span read
        // (`read_messages_paginated_indexed`); they differ only in how the rows
        // are projected. `limit` echoes the window's RAW span in both modes —
        // the cursor contract is `next_offset = offset + limit`, and the stub
        // projection returns fewer RECORDS than entries (docs/protocols/zh/
        // http.md §5.2.1). Echoing the collapsed record count here made every
        // client believe it was not at the tail (t-01412679 review C1).
        let (messages, offset_echo, limit_echo, total, grouped) = match groups {
            MessageGroups::Raw => {
                // The coordinate-paired reader, not the coordinate-free one: a
                // page row must say WHERE it sits in the log, because that
                // coordinate is how a client matches a row against an explore
                // stub's `[start, end)` span — the server's own fact — instead of
                // guessing from block ids that two producers can disagree about.
                let page = conversation::read_messages_paginated_indexed(
                    file_path,
                    off,
                    lim,
                    from_tail,
                    conversation::PageUnit::Rows,
                )?;
                // Every mode filters through `visible` for one reason: a page IS
                // the reader's transcript, so an invisible row never reaches the
                // wire. (Placement differs by mode and does not matter here —
                // raw mode does not segment anything.) In stub mode the filter
                // runs *after* the collapse, because the collapse still needs
                // those rows to keep a run's span and coordinate contiguity
                // honest; see `TranscriptRow`.
                let rows: Vec<(u64, &ConversationEntry)> = page
                    .messages
                    .iter()
                    .filter(|(_, e)| visible(e))
                    .map(|(di, e)| (*di, e))
                    .collect();
                // One block identity per row, from the same taxonomy the live
                // stream uses (`annotate_record_identities_from`). The page is
                // the authority for block structure; a surface must never
                // rebuild it from array positions or clocks.
                //
                // Raw windows are NOT snapped to record boundaries (their
                // contract is "`limit` rows, no more"), so this window may open
                // in the middle of a run: the seed is that run's first row, read
                // from the log, so a run keeps ONE block id whichever page its
                // rows land in.
                let ids = conversation::annotate_record_identities_from(
                    conversation::record_seed_at(file_path, page.offset),
                    rows.iter().map(|(_, e)| *e),
                    page.offset + u64::from(page.limit) >= page.total,
                );
                // ADR-035 D9.2: truncate tool_result content to first 5 lines
                // for display in ALL page reads. Full content stays in JSONL
                // for LLM context; the lazy detail read is the one intentional
                // exception (expanding a block = wanting the full row).
                let messages: Vec<serde_json::Value> = rows
                    .iter()
                    .zip(ids.iter())
                    .map(|((di, e), id)| {
                        page_entry_view(e, id, Some(*di), recover_envelope_display)
                    })
                    .collect();
                (messages, page.offset, page.limit, page.total, false)
            }
            MessageGroups::Stub => {
                // `Records`: this projection's unit is the record, so the page
                // never cuts an explore run (docs/protocols/zh/http.md §5.2.1).
                let page = conversation::read_messages_paginated_indexed(
                    file_path,
                    off,
                    lim,
                    from_tail,
                    conversation::PageUnit::Records,
                )?;
                // The page's trailing run stays raw when the window holds the
                // newest rows — a pending authorization lives there, and an
                // open run keeps growing (see `collapse_explore_runs`).
                let reaches_tail = page.reaches_log_tail();
                let stubs = conversation::collapse_explore_runs(page.messages, reaches_tail);
                // The collapse cannot be the filter: it must still SEE the
                // hidden rows it swallows (they are inside the run's `[start,
                // end)` and they decide whether two members are contiguous), and
                // it hands the newest page's trailing run back raw. So the
                // splice drops them here, after segmentation, and the two
                // remainders — a collapsed run's span and the wire — agree.
                let rows: Vec<&ConversationEntry> = stubs.iter().filter(|e| visible(e)).collect();
                // A stub is its run's record, so its identity is its own id and
                // its `open` is `false`: a collapsed run is complete by
                // construction (the projection only folds closed runs).
                let ids =
                    conversation::annotate_record_identities(rows.iter().copied(), reaches_tail);
                // No coordinate: a stub is a synthetic row standing for a span,
                // and the span itself is what a client matches rows against.
                let messages: Vec<serde_json::Value> = rows
                    .iter()
                    .zip(ids.iter())
                    .map(|(e, id)| page_entry_view(e, id, None, recover_envelope_display))
                    .collect();
                (messages, page.offset, page.limit, page.total, true)
            }
        };
        let count = messages.len();

        Ok(MessagesResponse {
            session_id: session_id.to_string(),
            messages,
            offset: offset_echo,
            limit: limit_echo,
            total,
            count,
            grouped,
        })
    }

    async fn get_turns(&self, session_id: &str, request: TurnsRequest) -> Result<TurnsResponse> {
        let TurnsRequest {
            offset,
            limit,
            from_tail,
            rows: include_rows,
            groups,
            previews,
        } = request;
        let file_path = self
            .work_dir
            .join("conversations")
            .join(format!("{}.jsonl", session_id));

        // The turn sequence comes from the shared log index — the same scan that
        // assigns pagination coordinates, so a turn can never describe rows a
        // `/messages` page numbers differently.
        let spans = conversation::turn_spans(&file_path)?;
        let turn_total = spans.len() as u64;
        let message_total = spans.last().map(|s| s.end).unwrap_or(0);
        // `limit = 0` is a metadata probe (envelope only), not an error and not a
        // request for "the default": the caller said it wants no rows and it gets
        // `turn_total` / `message_total` — see `TURNS_PAGE_MIN`.
        let lim = limit
            .unwrap_or(TURNS_PAGE_DEFAULT)
            .clamp(TURNS_PAGE_MIN, TURNS_PAGE_MAX);
        // From the tail (ADR-050's rule, in turns): the anchor is the END of the
        // sequence, so the caller that wants "the newest turns + the count" gets
        // both from one request. `offset` is meaningless in this mode and is
        // reported as what was actually used.
        let off = if from_tail {
            turn_total.saturating_sub(lim as u64)
        } else {
            offset.unwrap_or(0).min(turn_total)
        };
        let first = off as usize;
        let last = (first + lim as usize).min(spans.len());

        let mut turns: Vec<TurnResponse> = Vec::with_capacity(last.saturating_sub(first));
        for span in &spans[first..last] {
            // Metadata-only: the caller holds these rows already (it is
            // displaying that window) and asked for the spans, not the content.
            // The KEY is still resolved, because a span without its key cannot be
            // navigated to — but only from the turn's head, which is where the
            // opening human row is: one short read per turn instead of the whole
            // width. A turn whose head holds no visible row keeps an empty key;
            // the client then loads it by index, which is the honest fallback.
            if !include_rows {
                let head_end = span.end.min(span.start + TURNS_KEY_PROBE_ROWS);
                let head = conversation::read_entries_indexed(&file_path, span.start, head_end)?;
                turns.push(TurnResponse {
                    turn_index: span.index,
                    turn_key: head
                        .iter()
                        .find(|(_, entry)| visible(entry))
                        .map(|(_, entry)| entry.id.clone())
                        .unwrap_or_default(),
                    start: span.start,
                    end: span.end,
                    message_count: span.message_count(),
                    complete: true,
                    rows: Vec::new(),
                    preview: if previews {
                        // The head read is already in hand (the key came from
                        // it), and the message that OPENS the turn is all a
                        // preview carries — no second read, no tail heuristic.
                        Some(turn_preview(&head))
                    } else {
                        None
                    },
                });
                continue;
            }
            // Read this turn's OWN coordinate range. A turn is bounded by two
            // human rows, and a "record" (bubble or explore run) never straddles
            // one, so the read lands on record boundaries without any snapping —
            // which is what makes `groups=stub` honest here with no extra work.
            let entries = conversation::read_entries_indexed(&file_path, span.start, span.end)?;
            let reaches_tail = span.end >= message_total;
            // Raw mode is the one that can explode (a turn with a hundred thousand
            // tool rows); stub mode collapses those into one row each. The ceiling
            // is a transport guard and says so on the wire (`complete: false`) —
            // it is never a page size the client has to reproduce.
            let capped = entries.len() > MESSAGES_PAGE_SPAN_MAX as usize
                && groups == MessageGroups::Raw;
            let entries: Vec<(u64, ConversationEntry)> = if capped {
                entries
                    .into_iter()
                    .take(MESSAGES_PAGE_SPAN_MAX as usize)
                    .collect()
            } else {
                entries
            };
            // Before the projection consumes `entries`: the preview wants the
            // rows, not the shape `groups` asked for.
            let preview = if previews {
                Some(turn_preview(&entries))
            } else {
                None
            };
            let rows: Vec<serde_json::Value> = match groups {
                MessageGroups::Raw => {
                    let visible_rows: Vec<(u64, ConversationEntry)> = entries
                        .into_iter()
                        .filter(|(_, e)| visible(e))
                        .collect();
                    let ids = conversation::annotate_record_identities_from(
                        conversation::record_seed_at(&file_path, span.start),
                        visible_rows.iter().map(|(_, e)| e),
                        reaches_tail,
                    );
                    visible_rows
                        .iter()
                        .zip(ids.iter())
                        .map(|((di, e), id)| page_entry_view(e, id, Some(*di), false))
                        .collect()
                }
                MessageGroups::Stub => {
                    let stubs = conversation::collapse_explore_runs(entries, reaches_tail);
                    let visible_rows: Vec<&ConversationEntry> =
                        stubs.iter().filter(|e| visible(e)).collect();
                    let ids = conversation::annotate_record_identities(
                        visible_rows.iter().copied(),
                        reaches_tail,
                    );
                    visible_rows
                        .iter()
                        .zip(ids.iter())
                        .map(|(e, id)| page_entry_view(e, id, None, false))
                        .collect()
                }
            };
            // The key must be something a client can navigate to, so it comes
            // from the first VISIBLE row: a leading hidden row would otherwise
            // name a block no surface renders.
            let turn_key = rows
                .first()
                .and_then(|row| row.get("id"))
                .and_then(|id| id.as_str())
                .unwrap_or_default()
                .to_string();
            turns.push(TurnResponse {
                turn_index: span.index,
                turn_key,
                start: span.start,
                end: span.end,
                message_count: span.message_count(),
                complete: !capped,
                rows,
                preview,
            });
        }

        Ok(TurnsResponse {
            session_id: session_id.to_string(),
            count: turns.len(),
            turns,
            offset: off,
            limit: lim,
            turn_total,
            message_total,
            grouped: groups == MessageGroups::Stub,
        })
    }

    async fn get_message_detail(
        &self,
        session_id: &str,
        start: u64,
        end: u64,
    ) -> Result<MessageDetailResponse> {
        let file_path = self
            .work_dir
            .join("conversations")
            .join(format!("{}.jsonl", session_id));
        self.get_message_detail_for_log(session_id, &file_path, start, end)
            .await
    }

    async fn get_message_detail_for_log(
        &self,
        session_id: &str,
        log_path: &std::path::Path,
        start: u64,
        end: u64,
    ) -> Result<MessageDetailResponse> {
        // Coordinate-paired read: the caller addresses rows by the exact
        // coordinates a stub advertised, so a skipped corrupt line must not
        // slide the window (see `read_entries_indexed`).
        //
        // No `truncate_tool_result` here — expanding an explore block is the
        // moment the reader asked for the full row (t-01412679 §8 decision 4).
        let entries = conversation::read_entries_indexed(log_path, start, end)?;
        let messages: Vec<serde_json::Value> = entries
            .iter()
            .filter(|(_, entry)| visible(entry))
            .map(|(di, entry)| {
                let mut view = entry_view(entry);
                if let Some(obj) = view.as_object_mut() {
                    obj.insert("data_index".to_string(), serde_json::json!(di));
                }
                view
            })
            .collect();
        let count = messages.len();

        Ok(MessageDetailResponse {
            session_id: session_id.to_string(),
            messages,
            start,
            end,
            count,
        })
    }

    async fn token_stats(&self) -> Result<TokenStatsResponse> {
        let store = conversation::session_meta_store(&self.work_dir.join("conversations"))
            .map_err(RuntimeError::Io)?;
        let mut items = store.token_stats().map_err(RuntimeError::Core)?;
        // Drift is surfaced as a flag, never as a failed read — the panel
        // shows the numbers with a caveat and a rebuild stays the repair
        // path (disposable derived index, ADR-082 pattern).
        let mut consistent = store.token_stats_consistent().unwrap_or(false);
        // ADR-135: bot-wide totals include in-process subagent workspaces.
        //
        // The walk is a directory scan plus one SQLite open per child, and
        // every child `ContextUsage` invalidates the Desktop's cached totals —
        // so it runs on the blocking pool, never on the async worker.
        let (child_rows, child_ok) = {
            let work_dir = self.work_dir.clone();
            match tokio::task::spawn_blocking(move || {
                crate::middleware::domain::package::subagent_host::collect_subagent_token_stats_rows(
                    &work_dir,
                )
            })
            .await
            {
                Ok(v) => v,
                Err(e) => {
                    // A panicked/idle-cancelled walk is an unknown, not a
                    // consistent read — surface it as drift instead of a
                    // silently parent-only total.
                    tracing::warn!(error = %e, "ADR-135: subagent token_stats walk failed");
                    (Vec::new(), false)
                }
            }
        };
        if !child_rows.is_empty() {
            crate::middleware::domain::package::subagent_host::merge_token_stats_rows(
                &mut items,
                child_rows,
            );
        }
        if !child_ok {
            consistent = false;
        }
        Ok(TokenStatsResponse { items, consistent })
    }
}

/// Wire shape of one stored row: the persisted row plus its server-resolved
/// human projection (`display` / `speaker` / `turn_origin`), untruncated.
fn entry_view(entry: &ConversationEntry) -> serde_json::Value {
    serde_json::to_value(ConversationEntryView::new(entry)).unwrap_or(serde_json::Value::Null)
}

/// [`entry_view`] for a transcript that lives OUTSIDE the primary `work_dir` —
/// the ADR-135 D12 U3 readonly subagent capsule.
///
/// A child row written by an agent-origin intent carries the machine envelope
/// in `content` and its human projection in `metadata.intent`; a child capsule
/// is read from a log the capsule's own writer may not have stamped, so the
/// projection is rebuilt from the envelope here. Gated on the request, never
/// on the row alone: the primary transcript keeps `entry_view`'s byte-identical
/// output, so no older agent↔agent or PM row in main chat changes rendering.
fn entry_view_recovering(entry: &ConversationEntry) -> serde_json::Value {
    serde_json::to_value(ConversationEntryView::recovering_envelope_display(entry))
        .unwrap_or(serde_json::Value::Null)
}

/// Wire shape of one **page** row: [`entry_view`] plus the ADR-035 D9.2 display
/// truncation for `tool_result`.
///
/// ONE home for that rule, so a future page-shaped read cannot silently ship a
/// full tool_result. The content is patched on the serialized value instead of
/// cloning the row — a page carries megabyte-class rows and must not be deep
/// copied on the read path. The lazy `get_message_detail` deliberately does NOT
/// come through here: expanding a block is the request for the full row.
/// Is this row part of the reader's transcript?
///
/// The projection's own boundary: "the log" becomes "the conversation" here.
/// Invisible rows (internal runtime artifacts, retired handoff notices) are
/// dropped BEFORE anything segments runs, so the server's idea of a run and the
/// client's idea of a block are computed over the same rows — the order that was
/// missing when a hidden `<tool_image>` row mid-run shipped two chips for one
/// run. The client keeps its own drop as a version-skew backstop
/// (`convertConversationEntry`), never as the thing that makes a transcript
/// correct.
fn visible(entry: &ConversationEntry) -> bool {
    !entry.is_hidden()
}

/// The text of one row, as a navigation bubble would show it.
///
/// `display` wins over `content` for the same reason the wire projection does:
/// for an agent-origin intent `content` is the machine envelope, and previewing
/// that would put JSON in the bubble. Whitespace is collapsed because the bubble
/// is a fixed two/three lines wide, and a Markdown body's newlines would eat
/// them.
fn preview_text(entry: &ConversationEntry, max_chars: usize) -> String {
    let projected = entry
        .metadata
        .as_ref()
        .and_then(crate::middleware::domain::agent::intent_turn::IntentDisplay::from_metadata)
        .and_then(|display| {
            if !display.body.trim().is_empty() {
                Some(display.body)
            } else if !display.summary.trim().is_empty() {
                Some(display.summary)
            } else {
                None
            }
        });
    let raw = projected.unwrap_or_else(|| entry.content.clone());
    clip_chars(&raw.split_whitespace().collect::<Vec<_>>().join(" "), max_chars)
}

/// Truncate to `max` CHARACTERS (not bytes — a CJK preview cut mid-codepoint
/// would be a corrupt string on the wire) and mark the cut.
fn clip_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

/// The [`TurnPreview`] of one turn, from whatever rows the caller already has.
///
/// Just the message that OPENS the turn: a turn is addressed by the human message
/// that starts it, so that line is what a mark must be identified by. It takes
/// rows rather than a path deliberately — both callers already hold exactly the
/// rows they read, and re-reading them here to find one string is how a hover
/// hint quietly turns into a second disk pass per turn.
///
/// An empty value is a FACT ("the rows in hand hold none"), reported rather than
/// omitted: `preview` present ⇔ the caller asked, so a client does not re-request
/// a turn whose text is genuinely empty on every rail slide.
fn turn_preview(entries: &[(u64, ConversationEntry)]) -> TurnPreview {
    // The row that OPENS the turn (`starts_turn`) when the window holds it —
    // which is the normal case, since the turn begins with it. A leading turn of
    // an imported log has no such row, and its first visible row is then the
    // honest stand-in.
    let opener = entries
        .iter()
        .filter(|(_, entry)| visible(entry))
        .find(|(_, entry)| conversation::starts_turn(entry))
        .or_else(|| entries.iter().find(|(_, entry)| visible(entry)));
    let user = opener
        .map(|(_, entry)| preview_text(entry, TURN_PREVIEW_USER_CHARS))
        .unwrap_or_default();
    TurnPreview { user }
}

/// `identity` is the row's [`conversation::RecordIdentity`] — the block it
/// belongs to and whether that block is still open. It rides on the wire beside
/// the stored row (never inside its `metadata`, which is the log's own data) so
/// a surface groups rows by block id instead of inferring blocks from
/// coordinates: the reported "two consecutive explore blocks" was exactly an
/// inference that disagreed with the server.
fn page_entry_view(
    entry: &ConversationEntry,
    identity: &conversation::RecordIdentity,
    data_index: Option<u64>,
    recover_envelope_display: bool,
) -> serde_json::Value {
    let mut view = if recover_envelope_display {
        entry_view_recovering(entry)
    } else {
        entry_view(entry)
    };
    if let Some(obj) = view.as_object_mut() {
        // The row's LOG COORDINATE. It is what a client matches against an
        // explore stub's `[start, end)` span (`get_message_detail` publishes the
        // same field), so "this row is already described by that stub" becomes
        // an interval test on server facts. The identity test alone cannot
        // answer it: a live row and the persisted stub can name the same run
        // differently — one run then reaches the reader twice, which is the
        // reported "two consecutive explore blocks".
        if let Some(di) = data_index {
            obj.insert("data_index".to_string(), serde_json::json!(di));
        }
        // An explore STUB needs neither field on the wire, and the stub page is
        // the payload the lazy-loading refactor (t-01412679) exists to keep
        // small — a stub is one record per run, so a byte saved there is saved
        // on the hot path.
        //
        //   - `block_id == stub.id` by construction (a run's first row names
        //     the record, and the stub is emitted with exactly that id), so the
        //     client's `entry.block_id ?? entry.id` already lands on it.
        //   - `block_open == false` by construction: the projection only folds
        //     a run that a barrier has closed.
        //
        // This is the one place the "always present" rule below does not apply,
        // and it is safe because a stub is not a plain row: its identity and its
        // liveness are properties of its own shape, not facts about a log tail.
        if entry.kind.as_deref() != Some(conversation::ENTRY_KIND_EXPLORE_STUB) {
            obj.insert(
                "block_id".to_string(),
                serde_json::Value::String(identity.block_id.clone()),
            );
            // Always present, even when `false`: ABSENCE must mean exactly one
            // thing — "a Runtime that predates the field" — because that is the
            // only case a surface has to fall back on its own guess for. An
            // omitted `false` would make a closed block indistinguishable from an
            // old Runtime's silence. One boolean per row is not a payload.
            obj.insert(
                "block_open".to_string(),
                serde_json::Value::Bool(identity.open),
            );
        }
        let display_content = (entry.role == "tool_result")
            .then(|| truncate_tool_result(&entry.content));
        if let Some(content) = display_content {
            obj.insert("content".to_string(), serde_json::Value::String(content));
        }
    }
    view
}

/// Truncate tool_result content to the first 5 lines for HTTP display.
///
/// ADR-035 D9.2: full content stays in JSONL for LLM context; HTTP
/// responses only carry the truncated preview.
///
/// Single canonical home for this rule (ADR-040): the HTTP layer calls
/// this through [`crate::service::SessionMetadataService::get_messages`],
/// and `cli.rs::truncate_tool_result_for_display` is a `pub(crate)`
/// re-export so any CLI preview path stays consistent without
/// duplicating the lines-count constant.
pub(crate) fn truncate_tool_result(content: &str) -> String {
    let lines: Vec<&str> = content.lines().collect();
    if lines.len() <= 5 {
        return content.to_string();
    }
    let mut truncated = lines.into_iter().take(5).collect::<Vec<_>>().join("\n");
    truncated.push_str("\n...(truncated)");
    truncated
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::middleware::domain::agent::session_state::SessionRuntimeSnapshot;
    use acowork_core::protocol::{PauseReasonDto, SessionStatusDto};

    /// A resident session snapshot carrying `status_json` verbatim, exactly as
    /// `emit_session_state` stores it.
    #[test]
    fn a_page_row_carries_the_block_it_belongs_to() {
        // The wire's block contract: every page row names its record, and only
        // an open run says so. This is what a surface groups by — no client
        // infers blocks from coordinates or timestamps.
        let entry = ConversationEntry {
            id: "r1".to_string(),
            ts: "2026-11-09T08:00:00.000Z".to_string(),
            role: "tool_call".to_string(),
            content: "{}".to_string(),
            metadata: Some(serde_json::json!({"tool_name": "bash"})),
            kind: None,
        };
        let open = conversation::RecordIdentity {
            block_id: "r1".to_string(),
            open: true,
        };
        let view = page_entry_view(&entry, &open, None, false);
        assert_eq!(view["block_id"], serde_json::json!("r1"));
        assert_eq!(view["block_open"], serde_json::json!(true));
        // A closed record says so explicitly. ABSENCE has to mean one thing
        // only — "a Runtime that predates the field" — otherwise a surface
        // cannot tell a finished run from an un-stamped one.
        let closed = conversation::RecordIdentity {
            block_id: "r1".to_string(),
            open: false,
        };
        assert_eq!(
            page_entry_view(&entry, &closed, None, false)["block_open"],
            serde_json::json!(false)
        );
    }

    #[test]
    fn a_page_row_recovers_the_envelope_display_only_when_asked() {
        // ADR-135 D12 U3, review QUESTION: rebuilding `display` from the stored
        // machine envelope is a rendering change for every consumer of this
        // view, so it is opt-in — the readonly child capsule asks for it, the
        // primary transcript never does.
        let identity = conversation::RecordIdentity {
            block_id: "u1".to_string(),
            open: false,
        };
        let row = |content: &str| ConversationEntry {
            id: "u1".to_string(),
            ts: "2026-12-17T08:00:00.000Z".to_string(),
            role: "user".to_string(),
            content: content.to_string(),
            metadata: None,
            kind: None,
        };
        let envelope = concat!(
            "[intent:618c0740-1a23-4303-888f-d5ab3d0950f3:review] ",
            "{\"task\":\"Review local uncommitted changes\"}",
        );

        let primary = page_entry_view(&row(envelope), &identity, None, false);
        assert!(
            primary.get("display").is_none(),
            "the primary transcript must stay byte-identical: {primary}"
        );
        let capsule = page_entry_view(&row(envelope), &identity, None, true);
        assert!(
            capsule.get("display").is_some(),
            "the child capsule rebuilds the human projection: {capsule}"
        );

        // `from` must be an instance UUID — a user typing the syntax into a
        // chat box is not an agent-origin intent turn.
        let look_alike = "[intent:someone:review] {\"task\":\"typed by a human\"}";
        assert!(
            page_entry_view(&row(look_alike), &identity, None, true)
                .get("display")
                .is_none()
        );
    }

    #[test]
    fn a_stub_row_spends_nothing_on_the_identity_it_already_is() {
        // The stub page is the payload the lazy-loading refactor exists to keep
        // small, so a stub carries neither field: its `id` IS its block id and a
        // folded run is closed by construction. The client reads both from the
        // row's shape (`entry.block_id ?? entry.id`, `blockOpen: false` for a
        // stub), so nothing is lost and the hot path stays byte-for-byte what it
        // was before block identity existed.
        let stub = ConversationEntry {
            id: "t1".to_string(),
            ts: "2026-11-09T08:00:00.000Z".to_string(),
            role: "assistant".to_string(),
            content: String::new(),
            metadata: Some(serde_json::json!({"start": 1, "end": 4, "raw_count": 3, "steps": 2})),
            kind: Some(conversation::ENTRY_KIND_EXPLORE_STUB.to_string()),
        };
        let identity = conversation::RecordIdentity {
            block_id: "t1".to_string(),
            open: false,
        };
        let view = page_entry_view(&stub, &identity, None, false);
        assert!(view.get("block_id").is_none());
        assert!(view.get("block_open").is_none());
    }

    #[test]
    fn a_page_row_keeps_the_tool_result_truncation_beside_its_block() {
        let entry = ConversationEntry {
            id: "tr1".to_string(),
            ts: "2026-11-09T08:00:00.000Z".to_string(),
            role: "tool_result".to_string(),
            content: (1..=9).map(|i| format!("line{i}")).collect::<Vec<_>>().join("
"),
            metadata: None,
            kind: None,
        };
        let id = conversation::RecordIdentity {
            block_id: "r1".to_string(),
            open: false,
        };
        let view = page_entry_view(&entry, &id, None, false);
        assert_eq!(view["block_id"], serde_json::json!("r1"));
        let content = view["content"].as_str().unwrap();
        assert!(content.ends_with("...(truncated)"), "D9.2 truncation survived");
        assert_eq!(content.lines().count(), 6, "5 lines + the marker");
    }

    /// The ADR-135 D12 U3 readonly capsule reads a CHILD log, which lives
    /// outside the primary `work_dir` and whose older rows carry only the
    /// machine envelope in `content`.
    ///
    /// The child page rebuilds their `display` from that envelope; the primary
    /// transcript reading the very same rows keeps today's wire shape (`display`
    /// absent), which is what [`a_row_without_a_usable_display_keeps_todays_wire_shape`]
    /// pins on the view itself. Both halves are asserted here, from one log.
    #[tokio::test]
    async fn the_child_page_rebuilds_a_legacy_envelope_display() {
        let dir = std::env::temp_dir().join("acowork-test-runtime-child-page");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("child.jsonl");
        let row = ConversationEntry {
            id: "c1".to_string(),
            ts: "2026-11-09T08:00:00.000Z".to_string(),
            role: "user".to_string(),
            content: concat!(
                "[intent:618c0740-1a23-4303-888f-d5ab3d0950f3:review] ",
                r#"{"task":"Review local uncommitted changes","scope":"ADR-135"}"#,
            )
            .to_string(),
            metadata: None,
            kind: None,
        };
        std::fs::write(&log, format!("{}\n", serde_json::to_string(&row).unwrap())).unwrap();

        let svc = RuntimeSessionMetadataService::new(
            dir.clone(),
            Arc::new(crate::middleware::domain::token::agent_token_impl::NoopAgentTokenService),
            Arc::new(crate::middleware::domain::chat::chat_usage_impl::NoopChatUsageService),
            Arc::new(std::sync::RwLock::new(std::collections::HashMap::new())),
            Arc::new(std::sync::RwLock::new(None)),
        );
        let request = crate::service::session_metadata::LogMessagesRequest {
            offset: Some(0),
            limit: Some(50),
            from_tail: false,
            groups: MessageGroups::Stub,
            recover_envelope_display: true,
        };
        let child = svc
            .get_messages_for_log("child", &log, request)
            .await
            .expect("child page");
        let body = child.messages[0]["display"]["body"]
            .as_str()
            .unwrap_or_else(|| panic!("capsule row must carry a display: {:?}", child.messages[0]));
        assert!(
            body.contains("Review local uncommitted changes"),
            "the recovered body is the human Markdown, not the envelope: {body}"
        );
        assert!(!body.contains("[intent:"), "no machine envelope in the body");

        // The same rows read as the primary transcript: `display` stays absent
        // so an older client sees exactly the payload it saw before.
        let primary = svc
            .get_messages_for_log(
                "child",
                &log,
                crate::service::session_metadata::LogMessagesRequest {
                    recover_envelope_display: false,
                    ..request
                },
            )
            .await
            .expect("primary page");
        assert!(
            primary.messages[0].get("display").is_none(),
            "primary transcript keeps its wire shape: {:?}",
            primary.messages[0]
        );
    }

    fn resident(
        session_id: &str,
        status_json: &str,
    ) -> Arc<std::sync::RwLock<SessionRuntimeSnapshot>> {
        Arc::new(std::sync::RwLock::new(SessionRuntimeSnapshot {
            session_id: session_id.to_string(),
            status: status_json.to_string(),
            model: None,
            provider: None,
            account_id: None,
            ratio: None,
            todos_json: None,
            context_usage: None,
        }))
    }

    fn snapshots(
        entries: Vec<Arc<std::sync::RwLock<SessionRuntimeSnapshot>>>,
    ) -> SharedSessionSnapshots {
        let mut map = std::collections::HashMap::new();
        for snap in entries {
            let sid = snap.read().unwrap().session_id.clone();
            map.insert(sid, snap);
        }
        Arc::new(std::sync::RwLock::new(map))
    }

    const WAITING: &str = r#"{"status":"waiting_approval","detail":{"request_id":"req-1"}}"#;
    const ITERATION_LIMIT: &str =
        r#"{"status":"paused","detail":{"iteration":12,"max_iterations":12,"reason":"iteration_limit"}}"#;

    #[test]
    fn one_read_yields_both_the_active_set_and_the_stored_status() {
        // The listing's two per-row facts (`is_active`, `status`) come from the
        // same acquisition, so a row can never pair a live key with a status
        // from another instant.
        let snaps = snapshots(vec![resident("s-1", WAITING)]);
        let (active, live_status) = resident_snapshots(&snaps);
        assert!(active.contains("s-1"));
        assert_eq!(live_status.get("s-1").map(String::as_str), Some(WAITING));
    }

    #[test]
    fn a_parked_session_reports_the_request_id_its_card_answers() {
        // This is the fact the sidebar badge and the Desktop's ADR-014 pull
        // repair read: a resident session blocked on a human.
        assert_eq!(
            parse_live_status(WAITING),
            Some(SessionStatusDto::WaitingApproval {
                request_id: "req-1".to_string()
            })
        );
    }

    /// A snapshot written before `tool_executing` grew its `tools` list is the
    /// bare tag with no `detail` object. The reader must still report a
    /// dispatch — unnamed, which every surface falls back on — rather than
    /// "no status", because a session parked mid-tool-call across a binary
    /// swap is exactly the state a listing is read to show.
    #[test]
    fn a_pre_tools_tool_executing_snapshot_still_reads_as_a_dispatch() {
        match parse_live_status(r#"{"status":"tool_executing"}"#) {
            Some(SessionStatusDto::ToolExecuting { tools }) => assert!(tools.is_empty()),
            other => panic!("expected an unnamed dispatch, got {other:?}"),
        }
    }

    /// The shape the Runtime writes now: names present, and read back as
    /// names, not dropped on the way through the stored string.
    #[test]
    fn a_tool_executing_snapshot_keeps_the_names_it_wrote() {
        let json = r#"{"status":"tool_executing","detail":{"tools":["memory_recall"]}}"#;
        assert_eq!(
            parse_live_status(json),
            Some(SessionStatusDto::ToolExecuting {
                tools: vec!["memory_recall".to_string()]
            })
        );
    }

    #[test]
    fn an_iteration_limit_pause_keeps_its_reason_through_the_parse() {
        // "paused" alone is ambiguous: with `iteration_limit` (or
        // `loop_detected` / `debug`) a human must decide, with `retry_info`
        // (429) the Runtime resumes on its own. The reason is what tells the
        // surfaces which of the two they are looking at.
        match parse_live_status(ITERATION_LIMIT) {
            Some(SessionStatusDto::Paused { reason, .. }) => {
                assert_eq!(reason, Some(PauseReasonDto::IterationLimit));
            }
            other => panic!("expected an iteration-limit pause, got {other:?}"),
        }
    }

    #[test]
    fn a_status_the_wire_cannot_model_degrades_to_none() {
        // `errored` has no DTO arm. Reporting no status is honest (the pushed
        // retained value stays in place); inventing one would flip a badge from
        // a guess.
        assert_eq!(
            parse_live_status(r#"{"status":"errored","detail":{"reason":"x","message":"y","recoverable":false}}"#),
            None
        );
    }

    #[test]
    fn a_session_without_a_readable_status_reports_none() {
        // Empty = never resident / poisoned guard. Not an error, not a status.
        assert_eq!(parse_live_status(""), None);
    }
}
