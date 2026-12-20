//! Session metadata query use case.
//!
//! ADR-040: this trait is the single source of truth for session-listing
//! and message-reading operations. Both the HTTP server and any future
//! transport adapter call through this trait.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::middleware::domain::agent::intent_turn::{
    recover_intent_display_from_content, IntentDisplay,
};
use crate::middleware::domain::conversation::{
    ConfigField, ConversationEntry, SessionAuthority, SessionScope, SessionVisibility,
};
use crate::model::error::{Result, RuntimeError};

/// Deserialize default for [`SessionSummary::authority`]: a client that has a
/// cached payload from before the tier existed reads it as the one thing it
/// already believed — read-only — which disables controls rather than offering
/// a write the server would refuse.
fn default_authority() -> SessionAuthority {
    SessionAuthority::ReadOnly
}

/// Summary of a single session for list responses (ADR-024 / ADR-028).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub session_id: String,
    pub title: Option<String>,
    pub created_at: String,
    pub last_active_at: String,
    pub message_count: u32,
    pub workspace_id: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    /// ADR-076 §决策 4: `None` = public (the default).
    pub visibility: Option<SessionVisibility>,
    /// ADR-076 §决策 4: who initiated this session (an account UUID, or an
    /// agent instance UUID for agent-initiated work). The execution surface
    /// shows **this** identity, not the logged-in account's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initiator: Option<String>,
    /// ADR-076 §决策 4: may the caller modify this session?
    ///
    /// Not an ownership flag: a `local`-mode caller may write sessions it
    /// did not initiate (see `SessionInfo::can_write`). A `false` value means
    /// the execution view is read-only for this caller.
    pub can_write: bool,
    /// Plan D1: the caller's write tier over this session — `read_only`,
    /// `intervener` or `owner`. An intervener is a real tier, not a rounding
    /// error: an agent-to-agent execution session has no human owner, so
    /// without it the only party that can fix an unusable launch parameter is
    /// the agent that dispatched the work — which has already been told the
    /// run failed and never retries.
    #[serde(default = "default_authority")]
    pub authority: SessionAuthority,
    /// Plan D1: which config fields this caller may write, in
    /// [`ConfigField::ALL`] order. The surface enables exactly these, so a
    /// field the server would refuse never gets an input that looks live.
    #[serde(default)]
    pub config_fields: Vec<ConfigField>,
    /// Design 27 §8.2: the Chat session this execution session was started
    /// from. It is where a turn's *output* goes — the interaction card the run
    /// may stop on, and the terminal echo — never where its input came from:
    /// a message typed in the execution view is a session-scoped write and is
    /// not mirrored into that Chat (`None` = a session that never came from a
    /// Chat, which gets neither card nor echo).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_session_id: Option<String>,
    /// Whether this session is currently loaded in the Runtime's in-memory
    /// `sessions` map (ADR-038 `SessionLifecycleState::Active`). The Desktop
    /// tab strip mirrors this: every `is_active` session gets a tab. The
    /// restore path is `list_sessions(active_only = true)` — the Desktop asks
    /// once per (re)launch and projects the result onto the strip, so the set
    /// is never cached client-side (`chatStore.adoptRuntimeTabs`).
    #[serde(default)]
    pub is_active: bool,
    /// The session's live lifecycle status, when it is resident in memory.
    ///
    /// This is the *pull* half of the same fact the retained
    /// `sessions/{sid}/state` MQTT topic pushes (ADR-043), and it exists
    /// because a list reader has to be able to answer "does this session need
    /// a human right now?" (`waiting_approval`, `paused{iteration_limit}`)
    /// without first having opened the session, caught a retained publish, or
    /// received a push while it was awake. The Desktop's ADR-014 pull repair
    /// (`agentStore.fetchSessions`) and the mobile inbox both read this field,
    /// and both degrade to "unknown" when it is absent.
    ///
    /// `None` means "no in-memory snapshot" (the session was never opened in
    /// this Runtime process, or it has been closed) — deliberately the same
    /// answer as a status this DTO cannot represent (see [`Self::status`]'s
    /// parse note in the implementation), because a wrong status would flip a
    /// badge; a missing one only leaves the last pushed value in place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<acowork_core::SessionStatusDto>,
}

/// Response for `list_sessions` — paginated session list.
///
/// ADR-028 §P3 / ADR-066 §4: agent-level cumulative token totals are
/// NO LONGER included in this HTTP response. They live exclusively on
/// the live `context_usage` push path (every MQTT `session_state` and
/// `ChunkEvent::ContextUsage` carries them via `patch_agent_totals`).
/// Following the "HTTP 拉完整数据, MQTT 推变化数据" rule, agent
/// totals are session-listening-time independent of session-list
/// fetches — the desktop must not maintain a stale `agentTokenTotals`
/// fallback that drift-flickers against the live push (regression
/// t-83afab47).
///
/// Cold-start recovery still happens here: `list_sessions_impl` calls
/// `AgentTokenService::merge_token_totals` with the disk-scan result
/// so the in-memory AtomicU64 counters pick up historical totals
/// before the first live push. That side effect is invisible on the
/// wire; only the merge happens, the value is not echoed back.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionsListResponse {
    pub sessions: Vec<SessionSummary>,
    pub total_count: usize,
    pub total_pages: u32,
    pub page: u32,
    pub size: u32,
}

/// ADR-106 D7: which Chat surface a session listing is being read for.
///
/// A *description*, not an authority: the caller states the chat and the
/// surface, and [`crate::middleware::domain::agent::session::chat_candidates::ChatScopeRule`]
/// answers which rows that admits. The identity is never read from the query
/// string — `owner_user_id` is the caller's own uid as the Gateway's scope
/// headers established it, and the chat-membership wall is checked by the HTTP
/// layer before this reaches the scan.
#[derive(Debug, Clone)]
pub struct ChatListingScope {
    pub chat_session_id: String,
    pub surface: crate::middleware::domain::agent::session::chat_candidates::CandidateSurface,
    /// `None` = local mode, where no account exists to be the initiator.
    pub owner_user_id: Option<String>,
}

/// Detail view of a single session (panel-4 endpoint).
///
/// ADR-047: config fields (model, provider, workspace_id,
/// reasoning_effort, temperature, title) have been moved to
/// `GET /sessions/{sid}/config` (served by `SessionConfigService`).
/// This struct now carries only state + metadata fields.
///
/// `live_state` is an optional JSON object carrying the runtime
/// snapshot fields (status, model, provider, ratio, todos,
/// context_usage). The impl constructs this from
/// `SharedSessionSnapshots`; `None` means no live snapshot exists.
///
/// Note: `model` and `provider` in `live_state` are runtime telemetry
/// (which model the LLM is currently using), not config. Config-level
/// model/provider are in `SessionConfigSnapshot`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionDetail {
    pub session_id: String,
    pub created_at: String,
    pub last_active_at: String,
    pub message_count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_state: Option<serde_json::Value>,
}

/// Ceiling on one page / one detail slice, in RAW entries.
///
/// Lives here (not in the HTTP layer) because it is a property of the read
/// contract itself: `get_messages` clamps `limit` to it, and the detail window
/// refuses to serve more than it, so no caller can build a request that reads
/// an unbounded slice of a multi-megabyte transcript. Every layer that needs
/// the number must take it from here — two literals that agree today are two
/// literals that disagree after the next edit.
pub const MESSAGES_PAGE_SPAN_MAX: u32 = 500;

/// Response for `get_messages` — paginated messages from a session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessagesResponse {
    pub session_id: String,
    pub messages: Vec<serde_json::Value>,
    pub offset: u64,
    /// **Raw span width** of the window — the number of JSONL entries the page
    /// covers, NOT the number of records in `messages` (t-01412679: the stub
    /// projection returns fewer records than entries). The cursor contract is
    /// `next_offset = offset + limit`; a client that reads this as "rows
    /// returned" desynchronises its pagination and its at-tail test.
    pub limit: u32,
    pub total: u64,
    /// Records actually present in `messages` (≤ `limit`).
    pub count: usize,
    /// `true` when this page went through the explore-stub projection
    /// (t-01412679, `?groups=stub`). Echoed so a client can tell a light page
    /// from a raw one without sniffing `kind` on every row. `skip_serializing`
    /// keeps the raw-mode wire shape byte-identical for existing consumers.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub grouped: bool,
}

/// Row projection for `GET /sessions/{sid}/messages` (t-01412679).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MessageGroups {
    /// Every stored row verbatim — the historical behavior and the default,
    /// so existing consumers (debug panel, compression history) are untouched.
    #[default]
    Raw,
    /// Contiguous explore runs collapse into one `explore_stub` row each.
    Stub,
}

impl MessageGroups {
    /// Parse the `groups` query flag. Anything but `stub` (case-insensitive)
    /// is `Raw`: a query flag over HTTP must not fail a read on spelling,
    /// same tolerance as the rounds `latest` flag.
    pub fn from_query(value: Option<&str>) -> Self {
        match value.map(str::trim).map(str::to_ascii_lowercase) {
            Some(v) if v == "stub" => Self::Stub,
            _ => Self::Raw,
        }
    }
}

/// One `get_turns` request, as a value.
///
/// The switches are FIELDS, not parameters: `offset`/`limit` choose the slice,
/// and the four flags choose what a turn carries (`rows`, its projection, its
/// preview text, and whether `limit` counts from the end). They are independent
/// on purpose — the rail asks for spans+previews of thirty turns it will hover
/// and for rows of the window it displays, which are different questions on
/// different occasions. Grouping them keeps the service signature stable as that
/// list grows and makes a caller state its whole intent in one place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnsRequest {
    /// First turn to return, counted from the oldest (0-based). `None` = 0.
    pub offset: Option<u64>,
    /// How many CONSECUTIVE turns (0 = envelope only). `None` = the default.
    pub limit: Option<u32>,
    /// Anchor `limit` to the END of the sequence instead of `offset`.
    pub from_tail: bool,
    /// `false` omits each turn's rows (`rows: []`) and keeps its span + key.
    pub rows: bool,
    /// Row projection, used only when `rows` is set.
    pub groups: MessageGroups,
    /// `true` adds each turn's [`TurnPreview`] regardless of `rows`.
    pub previews: bool,
}

impl Default for TurnsRequest {
    fn default() -> Self {
        Self {
            offset: None,
            limit: None,
            from_tail: false,
            rows: true,
            groups: MessageGroups::Raw,
            previews: false,
        }
    }
}

/// One `get_messages_for_log` request, as a value.
///
/// Same shape as [`SessionMetadataService::get_messages`] — offset / limit /
/// tail anchor / row projection — plus the one flag a transcript that lives
/// outside the primary `work_dir` needs: whether a row with no
/// `metadata.intent` may rebuild its human projection from the machine
/// envelope in its body. That is the ADR-135 subagent capsule's case, and only
/// its case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LogMessagesRequest {
    pub offset: Option<u64>,
    pub limit: Option<u32>,
    pub from_tail: bool,
    pub groups: MessageGroups,
    /// Rebuild `display` from a stored `[intent:…] {params}` envelope when the
    /// row carries no `metadata.intent` (ADR-135 D12 U3 readonly capsule).
    ///
    /// `false` for the primary transcript: its rows already carry the
    /// projection, and turning this on would change how an older agent↔agent or
    /// PM row renders in main chat.
    pub recover_envelope_display: bool,
}

/// Ceiling on how many turns one `get_turns` request may span.
///
/// A transport guard, NOT a paging policy: the client decides how many turns it
/// needs (and how much screen they fill); the server's only interest is that no
/// single request makes it materialise an unbounded slice of a transcript.
pub const TURNS_PAGE_MAX: u32 = 50;

/// Default span when the caller does not say (one turn — the "give me exactly
/// this turn" case a rail click makes).
pub const TURNS_PAGE_DEFAULT: u32 = 1;

/// Smallest span a caller may ask for. `0` is legal and means **envelope only**:
/// the response carries `turn_total` / `message_total` and no rows. That is how a
/// surface sizes its own turn window (how many ticks a rail has) without
/// downloading a single row — asking for `limit=1` and throwing the rows away
/// would work too, but it charges the server a disk read for a number it already
/// has from the index.
pub const TURNS_PAGE_MIN: u32 = 0;

/// Wire budget for a turn preview's human line. Roughly the two lines a fixed
/// -size hover bubble shows at its width: long enough to identify an exchange,
/// short enough that thirty marks cost thirty sentences and not thirty pages.
pub const TURN_PREVIEW_USER_CHARS: usize = 120;

/// One turn of a session, as `GET /sessions/{sid}/turns` returns it.
///
/// The rows are the SAME wire shape `GET /messages` uses (stored row, `display`
/// and block identity), so a surface has one row model, not two. What is new
/// here is the envelope: a turn's identity, its raw span, and whether the slice
/// is whole.
#[derive(Debug, Clone, Serialize)]
pub struct TurnResponse {
    /// Position in the session's turn sequence (0 = oldest).
    pub turn_index: u64,
    /// Stable, content-derived identity: the `id` of the turn's first visible
    /// row (the human message that opened it). A client keys navigation and
    /// position restoration on this, never on `turn_index` — indices shift when
    /// older pages are appended, ids do not.
    pub turn_key: String,
    /// First raw row coordinate of the turn (inclusive, forward/oldest
    /// semantics — the same dimension as `/messages` `offset`).
    pub start: u64,
    /// One past the turn's last raw row coordinate (exclusive).
    pub end: u64,
    /// Raw rows in the turn (`end - start`). This is the number a client uses
    /// to judge how much transcript a turn covers WITHOUT holding its rows;
    /// explore runs count as their raw length here, exactly as stored.
    pub message_count: u64,
    /// `false` when the turn's rows were cut by the transport ceiling below and
    /// `rows` is only its opening slice. A client then reads the rest through
    /// `/messages` (offset paging) or asks for the turn in `groups=stub`, where
    /// a run collapses and the turn fits. Never used to drive client-side
    /// chunking of a normal turn.
    pub complete: bool,
    /// The turn's rows, projected like a `/messages` page (`groups` decides
    /// raw vs explore-stub).
    pub rows: Vec<serde_json::Value>,
    /// Text a navigation bubble shows for this turn, present exactly when the
    /// caller asked for it (`previews=true`) — see [`TurnPreview`]. Absence has
    /// one meaning, "you did not ask", so a client can tell a turn whose text is
    /// genuinely empty (present, both fields empty) from one it has yet to fetch
    /// and does not re-request the former on every rail slide.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<TurnPreview>,
}

/// A turn's identity in words: the message that OPENED it.
///
/// The user line and nothing else. A turn is addressed by the human message that
/// starts it, so that message is what identifies the mark above the pointer; the
/// reply was only ever a guess at "the last assistant row", which is not where a
/// turn ends when a notice or a tool row follows it, and a two-line bubble has no
/// room to explain itself when the guess is wrong.
///
/// This is a PROJECTION, not the rows: a rail that offers thirty marks needs
/// thirty sentences, and fetching thirty turns' rows to find them would cost the
/// whole transcript for a hover hint. The server is the only place that knows
/// which stored text is the human's words (`display` wins over `content`, which
/// for an agent-origin intent is a machine envelope), so the extraction lives
/// here — a client that re-derived it would be guessing at that rule.
///
/// Already clipped to the wire budget ([`TURN_PREVIEW_USER_CHARS`]): the bubble
/// has a fixed size, so a preview must not grow with its content.
#[derive(Debug, Clone, Serialize)]
pub struct TurnPreview {
    /// The turn's opening human message. Empty when the turn has no readable
    /// human row in reach (a leading turn of an imported log, say).
    pub user: String,
}

/// Response for `get_turns`.
#[derive(Debug, Clone, Serialize)]
pub struct TurnsResponse {
    pub session_id: String,
    pub turns: Vec<TurnResponse>,
    /// Echo of the requested first turn index.
    pub offset: u64,
    /// Echo of the effective span width, in TURNS.
    pub limit: u32,
    /// Number of turns in the whole session. The client needs it to size its
    /// own window and to know where the history ends; it is NOT a page count.
    pub turn_total: u64,
    /// Total raw rows in the session — the same `total` `/messages` reports.
    pub message_total: u64,
    /// Turns actually present in `turns`.
    pub count: usize,
    /// `true` when the rows were projected through the explore-stub collapse.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub grouped: bool,
}

/// Response for `get_message_detail` — one explore run's raw rows.
#[derive(Debug, Clone, Serialize)]
pub struct MessageDetailResponse {
    pub session_id: String,
    /// Rows in `[start, end)` in chronological order, each paired with its
    /// true data coordinate (a corrupt line is an explicit hole, not a shift).
    pub messages: Vec<serde_json::Value>,
    pub start: u64,
    pub end: u64,
    pub count: usize,
}

/// One entry of [`MessagesResponse`]: the persisted row verbatim, plus the human
/// rendering the row carries.
///
/// The persisted row *is* the stored shape ([`ConversationEntry`]) and stays the
/// only source of it: `#[serde(flatten)]` means a field added to the row later
/// reaches this wire shape without anyone remembering to copy it here. What this
/// view adds is exactly one thing the stored shape cannot declare — `display`, the
/// projection for the human reader, resolved by the producer's own rule.
///
/// That resolution belongs here, at the transport boundary, and not in the
/// clients: a surface that had to read `metadata.intent` itself would own a copy
/// of the key name and of the "is it usable" predicate, per surface, forever.
#[derive(Debug, Serialize)]
pub struct ConversationEntryView<'a> {
    #[serde(flatten)]
    pub entry: &'a ConversationEntry,
    /// `None` on every human turn and on every row written before the projection
    /// existed; a surface then renders `content`, which is the honest fallback.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display: Option<IntentDisplay>,
    /// Plan D3: who spoke this row, when that is not the session's initiator.
    ///
    /// Resolved server-side like `display`, for the same reason: the client must
    /// not have to know the metadata key or the "is it usable" rule. `None` on
    /// an ordinary turn — absence means "nothing to announce", never "unknown
    /// speaker", so a surface that gets it shows no badge and a surface that
    /// predates the field renders exactly as before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speaker: Option<crate::middleware::domain::conversation::TurnSpeaker>,
    /// The turn's origin, when the row carries one — `"pm_task"` for a PM
    /// dispatch.
    ///
    /// The one fact a surface cannot guess: a dispatch's words are the **PM's**
    /// generated Markdown, spoken in the task owner's name, so they are not
    /// "something a person typed" and must not be rendered as literal text.
    /// Resolved server-side like `display` and `speaker`, for the same reason:
    /// the client must not have to know the metadata key or the "is it usable"
    /// rule. `None` on every other turn — absence means "a person typed this".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_origin: Option<String>,
}

impl<'a> ConversationEntryView<'a> {
    /// The wire shape of one stored row — `display` comes from the row's own
    /// `metadata.intent` and nothing else.
    ///
    /// The fallback body is the honest one: a row without a projection renders
    /// its stored `content`. Recovery from the body is **opt-in** (see
    /// [`Self::recovering_envelope_display`]) because it is a rendering change
    /// for every consumer of this view, including main-chat rows written before
    /// the projection existed.
    pub fn new(entry: &'a ConversationEntry) -> Self {
        Self::build(entry, false)
    }

    /// Wire shape for a **readonly subagent capsule transcript** (ADR-135 D12
    /// U3): child rows written before `metadata.intent` existed still carry the
    /// machine envelope (`[intent:…] {params}`) as their body, and the capsule
    /// must paint the same Markdown an agent↔agent row does.
    ///
    /// Only the subagent transcript path asks for this — [`Self::new`] keeps
    /// every primary-chat surface byte-identical.
    pub fn recovering_envelope_display(entry: &'a ConversationEntry) -> Self {
        Self::build(entry, true)
    }

    fn build(entry: &'a ConversationEntry, recover_envelope_display: bool) -> Self {
        let display = entry
            .metadata
            .as_ref()
            .and_then(IntentDisplay::from_metadata)
            .or_else(|| {
                if recover_envelope_display && entry.role == "user" {
                    recover_intent_display_from_content(&entry.content)
                } else {
                    None
                }
            });
        Self {
            display,
            speaker: entry
                .metadata
                .as_ref()
                .and_then(crate::middleware::domain::conversation::TurnSpeaker::from_metadata),
            turn_origin: entry
                .metadata
                .as_ref()
                .and_then(crate::middleware::domain::agent::intent_turn::turn_origin_from_metadata),
            entry,
        }
    }
}

/// Response for `token_stats` — agent-scoped per-(provider, model) token
/// aggregate read straight off the `token_stats` table (O(#models)).
///
/// `consistent` is a cheap Σ(aggregate) vs Σ(per-session breakdown)
/// validation bit: `false` means the derived index has drifted and a
/// `rebuild_token_stats` is warranted — the numbers are still served so
/// the UI can show them with a caveat rather than failing the read.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenStatsResponse {
    pub items: Vec<crate::middleware::domain::conversation::TokenStatsRow>,
    pub consistent: bool,
}

/// Session metadata query methods.
#[async_trait]
pub trait SessionMetadataService: Send + Sync {
    /// List sessions with pagination and agent-level token totals (ADR-028).
    ///
    /// ADR-076 §决策 4: `scope` filters the list *before* pagination, so
    /// `total_count` / `total_pages` count only what the caller may read.
    /// Agent-level token totals are summed over the same filtered set.
    ///
    /// ADR-038: `active_only` narrows the set to sessions that are `Active`
    /// in this Runtime right now (resident in the in-memory session map).
    /// This is the desktop tab strip's restore source after a client
    /// restart — the *set* of open sessions is Runtime truth, so the client
    /// derives it instead of remembering it. Also pre-pagination: `total_*`
    /// describe the resident set.
    ///
    /// ADR-106 D7: `chat` narrows the set to the execution sessions one Chat
    /// surface is allowed to address — the second `@` level's list, the
    /// session-history picker's suggestions, and nothing else. Same placement
    /// argument: a page sliced off the unfiltered set would leak how much work
    /// this chat cannot see. `None` is the ordinary listing.
    async fn list_sessions(
        &self,
        page: u32,
        size: u32,
        scope: &SessionScope,
        active_only: bool,
        chat: Option<&ChatListingScope>,
    ) -> Result<SessionsListResponse>;

    /// Return the most recently active session, if any.
    async fn get_latest_session(&self) -> Result<Option<(String, Option<String>)>>;

    /// Return a single session's detail (meta + live state).
    async fn get_session(&self, session_id: &str) -> Result<SessionDetail>;

    /// Read messages from a session with offset-based pagination
    /// (ADR-050 forward semantics: `offset = 0` = oldest entry).
    ///
    /// When `from_tail` is `true`, the window is anchored to the last
    /// `limit` entries regardless of `offset` (initial-load path).
    ///
    /// `groups` selects the row projection (t-01412679): `Raw` returns every
    /// stored row verbatim; `Stub` replaces contiguous explore runs
    /// (thought / tool_call / tool_result) with one `explore_stub` row each,
    /// advertising the run's `[start, end)` data coordinates for a later
    /// [`Self::get_message_detail`] fetch. Pagination arithmetic is identical
    /// in both modes — offset/limit/total always count raw entries.
    async fn get_messages(
        &self,
        session_id: &str,
        offset: Option<u64>,
        limit: Option<u32>,
        from_tail: bool,
        groups: MessageGroups,
    ) -> Result<MessagesResponse>;

    /// Read one page from a transcript log at an explicit path
    /// (ADR-135 D12 U3 — the readonly subagent capsule).
    ///
    /// [`Self::get_messages`] addresses the primary agent's own log by session
    /// id; an in-process subagent's log lives in the child host's workspace
    /// (`{work_dir}/subagents/<name>/workspace/conversations/<sid>.jsonl`), so
    /// its caller already resolved the path. Both go through the same page
    /// assembly here — one home for the ADR-035 D9.2 `tool_result` display
    /// truncation and for the block-identity fields, so a child page can never
    /// ship a megabyte body or a different row shape than the primary
    /// transcript.
    ///
    /// Backends without a transcript store return `Err` (same pattern as
    /// [`Self::get_message_detail`]).
    async fn get_messages_for_log(
        &self,
        _session_id: &str,
        _log_path: &std::path::Path,
        _request: LogMessagesRequest,
    ) -> Result<MessagesResponse> {
        Err(RuntimeError::Core(acowork_core::AcoworkError::Memory(
            "log transcript reads are not supported by this session-metadata backend".to_string(),
        )))
    }

    /// List TURNS of a session: whole turns, `offset`/`limit` counted in turns.
    ///
    /// The transcript is navigated by turns (one human message plus the agent's
    /// response), and a row-window endpoint cannot answer "how many turns",
    /// "which rows are turn N", or "give me turn N" without the client
    /// reconstructing the sequence — and a client can only reconstruct what it
    /// has loaded, which is why the rail's length used to change as pages
    /// arrived. The turn sequence is a property of the log, so it is served
    /// here.
    ///
    /// Every turn is returned WHOLE (`[start, end)`), so no page boundary ever
    /// cuts a turn; `message_count` tells a client how much that is before it
    /// holds the rows. `groups` chooses the row projection only.
    ///
    /// `from_tail` anchors the same `limit` to the END of the turn sequence
    /// (mirroring [`Self::get_messages`] / ADR-050): the caller that wants "the
    /// newest turns, and how many there are" needs one request, not a probe
    /// followed by a second one for an index it only learns from the first.
    ///
    /// `include_rows = false` returns the envelope and each turn's SPAN without
    /// its rows. That is the rail's case: it must know how many turns exist and
    /// where the last few sit, and it already HOLDS the rows of the window it is
    /// displaying — sending them again would be pure traffic. Metadata and
    /// content are separate decisions, so they are separate switches.
    ///
    /// `previews = true` adds each turn's [`TurnPreview`] — the human line plus
    /// the opening of the reply — regardless of `include_rows`. That is the
    /// OTHER rail case: a hover over a mark needs to name an exchange the client
    /// never loaded, and loading thirty turns' rows to find thirty sentences is
    /// the whole transcript for a tooltip. Independent of `include_rows` for the
    /// same reason the two switches are separate: a caller may want the text and
    /// not the rows.
    async fn get_turns(&self, _session_id: &str, _request: TurnsRequest) -> Result<TurnsResponse> {
        Err(RuntimeError::Core(acowork_core::AcoworkError::Memory(
            "turns not supported by this session-metadata backend".to_string(),
        )))
    }

    /// Read one explore run's raw rows by the `[start, end)` coordinates an
    /// explore stub advertised (t-01412679).
    ///
    /// Unlike `get_messages`, tool_result content is NOT truncated: expanding
    /// a block is exactly the moment the reader wants the full row. Backends
    /// without a transcript store return `Err` (same pattern as
    /// [`Self::token_stats`]).
    async fn get_message_detail(
        &self,
        _session_id: &str,
        _start: u64,
        _end: u64,
    ) -> Result<MessageDetailResponse> {
        Err(RuntimeError::Core(acowork_core::AcoworkError::Memory(
            "message detail not supported by this session-metadata backend".to_string(),
        )))
    }

    /// Same as [`Self::get_message_detail`], but for a transcript log at an
    /// explicit path (ADR-135 D12 U3 — child capsule expand).
    ///
    /// Mirrors [`Self::get_messages_for_log`]: the caller already resolved the
    /// child JSONL; this keeps the detail reader in one place so a child expand
    /// cannot ship a different row shape than the primary transcript.
    async fn get_message_detail_for_log(
        &self,
        _session_id: &str,
        _log_path: &std::path::Path,
        _start: u64,
        _end: u64,
    ) -> Result<MessageDetailResponse> {
        Err(RuntimeError::Core(acowork_core::AcoworkError::Memory(
            "log message detail not supported by this session-metadata backend".to_string(),
        )))
    }

    /// Agent-scoped per-model token statistics (SQLite `token_stats`
    /// aggregate). Backends without the statistics table return `Err`.
    async fn token_stats(&self) -> Result<TokenStatsResponse> {
        Err(RuntimeError::Core(acowork_core::AcoworkError::Memory(
            "token_stats not supported by this session-metadata backend".to_string(),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(metadata: Option<serde_json::Value>) -> ConversationEntry {
        ConversationEntry {
            id: "m1".to_string(),
            ts: "2026-11-09T08:00:00.000Z".to_string(),
            role: "user".to_string(),
            content: "[intent:abc:create_dev_tasks] {\"project_id\":\"p-1\"}".to_string(),
            metadata,
            kind: None,
        }
    }

    #[test]
    fn the_wire_shape_is_the_stored_row_plus_display() {
        // The panel reads `content` for the machine text and `display` for the
        // human one. Every stored field must survive the view (`flatten`), and the
        // projection must arrive parsed — a client that had to read
        // `metadata.intent` itself would own a copy of the key and of the
        // usability rule.
        let display = serde_json::json!({
            "origin": "request",
            "action": "create_dev_tasks",
            "summary": "布署需求",
            "body": "### 布署需求\n\n- **project_id**: p-1",
            "truncated": false
        });
        let entry = row(Some(serde_json::json!({ "round_id": "r-1", "intent": display })));
        let wire = serde_json::to_value(ConversationEntryView::new(&entry)).unwrap();

        assert_eq!(wire["id"], "m1");
        assert_eq!(wire["role"], "user");
        assert_eq!(wire["ts"], "2026-11-09T08:00:00.000Z");
        assert_eq!(wire["content"], entry.content);
        assert_eq!(
            wire["metadata"][crate::middleware::domain::agent::intent_turn::META_KEY_INTENT_DISPLAY],
            display
        );
        assert_eq!(wire["display"]["summary"], "布署需求");
        assert_eq!(wire["display"]["body"], "### 布署需求\n\n- **project_id**: p-1");
        assert_eq!(wire["display"]["truncated"], false);
        assert!(wire.get("kind").is_none());
    }

    #[test]
    fn a_row_without_a_usable_display_keeps_todays_wire_shape() {
        // Human turns and pre-projection rows: the key is absent, not `null`, so an
        // older client sees exactly the payload it saw before.
        for metadata in [None, Some(serde_json::json!({ "round_id": "r-1" }))] {
            let entry = row(metadata);
            let wire = serde_json::to_value(ConversationEntryView::new(&entry)).unwrap();
            assert!(wire.get("display").is_none(), "wire: {wire}");
            assert_eq!(wire["content"], entry.content);
        }
    }

    #[test]
    fn a_dispatch_row_carries_its_origin_on_the_wire() {
        // The one fact a surface cannot guess: a dispatch's words are the PM's
        // generated Markdown, spoken in the owner's name. It is resolved HERE,
        // so no client owns a copy of the metadata key.
        let entry = row(Some(serde_json::json!({ "turn_origin": "pm_task" })));
        let wire = serde_json::to_value(ConversationEntryView::new(&entry)).unwrap();
        assert_eq!(wire["turn_origin"], "pm_task");

        // Absent — not null — on every other turn: absence means "a person
        // typed this", which is what the literal rendering assumes.
        let entry = row(Some(serde_json::json!({ "round_id": "r-1" })));
        let wire = serde_json::to_value(ConversationEntryView::new(&entry)).unwrap();
        assert!(wire.get("turn_origin").is_none(), "wire: {wire}");
    }
}
