# ADR-138: Group-Chat Multi-Bot Collaboration — Host / Participant (Star) Mode

- **Number**: ADR-138
- **Status**: Proposed
- **Date**: 2026-12-31
- **Decision makers**: 大鱼
- **Prerequisites**: ADR-076 decision 4 (an execution session has one initiator), ADR-096 (bounded reads), ADR-098 (unified standard group model), ADR-101 (memory belongs to the service), ADR-105 (group default responder), ADR-106 (chat-execution reference projection, D12 / D15), ADR-135 (chat / execute normalization), ADR-137 (group message routing judgement; retired — historical dependency only)

> **Implementation note**: this ADR landed in the same change as the code. The plan points that the
> code disproved are collected in the last section ("Corrections made during implementation") —
> where that section and the rest of this document disagree, that section governs.

## Summary

When a group message @-names two or more Bots, ACowork today produces N unrelated deliveries: each
bot answers the human once, none of them knows what the others said, and there is no notion of "one
topic".

This ADR introduces **host / participant (star) mode**: **the first @-named Bot is the host, the rest
are participants**. Only the host is delivered to; the host opens the topic and names who to ask;
participants answer the host only; once a round's answers are all in they are merged into ONE host
wake; only **the topic's initiator (the human who opened it)** can ask for a conclusion, which the
host gives and whose `panel_close` is stamped by the Gateway.

All state is derived from the session transcript: `meta.panel_root` = the root row's `message_id`.
No table, no session-level "current topic" field, no in-memory state machine. A restart heals it.

The group-level switch `panel_enabled` is **off by default**; off, behaviour is byte-for-byte what it
is today.

## Background (facts)

- A multi-`@` send is an N-way parallel fan-out: `deliver_mentions`
  ([chat.rs](../../../core/acowork-gateway/src/adapter/http/intent/chat.rs)) writes ONE `user_message`
  (its `meta.mentions` = the names the human typed) and delivers one Intent per target.
- An `agent_message` stops at the transcript: `chat_append` only does the mailbox `mark_answered`;
  nothing downstream turns that row into a delivery.
- The only bot-to-bot channel is `intent_send`, and ADR-106 D12 decided agent↔agent exchanges write
  no chat row — the human never sees them.
- `IntentMeta` is a storage-boundary whitelist: an undeclared meta key is silently dropped, so
  `panel_root` / `panel_close` must be declared.

## Decisions

### D1 — Star topology: `mentions[0]` is the host

A human `user_message` with `mentions.len() >= 2` and the group switch on: `host = mentions[0]`,
`participants = mentions[1..]`, and **only the host is delivered to**. A participant's out-edges are
cut — a participant's `@` never enters the graph: it writes one audit log line, nothing is
delivered, no `system_notice` is written.

The star removes a mesh's three structural faults at once: cycles (the graph is a depth-2 star),
fan-out explosion (one round's deliveries = |participants|, independent of depth), and missing
ownership (convergence is one host's responsibility, an object a prompt can constrain).

`mentions.len() == 1`, empty `mentions`, and the switch being off are **unchanged**.

### D2 — All state is derived from the transcript

The topic's identity `panel_root` = the root row's `message_id`; it is written into every row of the
chain as `meta.panel_root` and carried by every delivery. `host` / `participants` are derived from the
root row's `meta.mentions`. Every judgement reads only rows of this `panel_root`:

1. host `agent_message` with non-empty `mentions` (all ∈ participants) → one delivery per named
   participant.
2. participant `agent_message` (carrying `panel_root`) → counted only; once every participant named
   this round has answered, ONE host wake carries the answers' bodies and authors.
3. host `agent_message` with empty `mentions` → natural silence (not closure).
4. Human B's message is unrelated to A's topic: a `user_message` with no `panel_root` takes its own
   ordinary path. **But answering a row of a topic is how a human joins it**: a reply inside the
   topic (usually to the host's `execution_round` block, which points back at the row that started
   its round) is stamped with that `panel_root`, and when it addresses the host it carries the
   host's own facts (roster / round / whether a conclusion is owed) — so the answer it gets is
   stamped back into the same topic and the host's `@` still reaches the participants.

Idempotency keys: participant delivery `panel:{root}:p:{host_row}:{participant}`, host wake
`panel:{root}:wake:{host_row}:{last_answer_row}`; a duplicate trigger is deduplicated by the
session's `already_seen`.

### D3 — The initiator may demand close; the Gateway stamps `panel_close`

Human-side entry: an optional `panel_close: bool` + `panel_root: String` on
`POST /api/intents/mentions` (the capsule ✕). `panel_root` comes from the request rather than being
guessed by the client: `@host` cannot tell two topics of one group apart.

- `topic.initiator != req.from_user` → 403, refused **before any row exists**: a stranger's message
  must never leave a mark on somebody else's topic.
- The close request is a `user_message` carrying `panel_close`; when the host concludes, **the
  Gateway** stamps `meta.panel_close = true` on that row — never the model's own claim.
- One close request buys exactly one conclusion: stamping the host row also clears `close_requested`.
- While a request is unanswered, clicking again is a no-op (`routed: "duplicate"` — no row, no
  second host wake); the surface greys the control out on the same transcript fact.
- **Revision (host-tool loop):** the host may also end via `topic(conclude)` — the Gateway stamps
  the same `panel_close` on the conclusion host row; the capsule clears without waiting on ✕ (see D8).

### D4 — Group-level collaboration settings

`ChatSession` gains `panel_enabled: bool`, `panel_rounds_hint: u32` (default 4; 0 = use the default)
and `panel_prompt: Option<String>` (≤ `PANEL_PROMPT_MAX_CHARS` = 2000 chars), shaped like and stored
in `session.json` — no new table. Read/write through
`GET` / `PUT /api/chat-sessions/{id}/panel`: reading is participation, writing is
owner-or-admin (reusing `can_govern_group`), and the response's `editable` is the server's answer —
the frontend mirrors it and never recomputes it.

**`panel_rounds_hint` is a soft hint, not a cap**: it only ever appears in the host's prompt.

### D5 — The Gateway says who was addressed

Who a row addressed is `meta.mentions`, written by the Gateway (on a host row: the `@` names in its
body that are inside the topic's participant roster; on a participant row: empty). Neither the
model's output nor a frontend parse of the body participates in that judgement.

### D6 — The group switch is off by default

A multi-`@` send's semantics change from "N parallel answers" to "only the first answers", which is a
visible behaviour change nobody should step on unknowingly. Flipping the switch off is a complete
rollback to the old N-way fan-out.

### D7 — No round cap, no wall clock; no fallback

No max rounds, no "a topic lives at most N minutes", no new timer. Runaway risk is removed
structurally: **participant out-edges are not in the graph**, so nobody is woken unless the host
names them and the chain cannot extend itself.

A round in which one participant never answers simply stays there: `next_wake` wakes the host only
when a round is complete, and nothing else fires. The one way out is the initiator's `panel_close` —
a request delivered straight to the host, not through `next_wake` — and the host writes the
conclusion from it. Either the initiator asks, or the topic rests quietly; both are natural silence,
not a defect.

The first draft had a fallback ("the next row that lands"): while a round had some answers and the
host had not yet spoken for it, the next row landing in the topic would trigger `derive` and wake the
host. Implementation showed it is unreachable: `next_wake` is called only for agent rows, and the
only agent rows that can be stamped are the host's own row or a participant's answer — both already
return in the first two rules; a human's follow-up message inside the topic carries no `panel_root`
and never enters the topic state. Deleted, see correction 11.

## Module and integration points

### §5.1 New module `core/acowork-gateway/src/middleware/domain/group_panel/`

- `kernel.rs` — pure functions: `parse_mentions` / `derive` / `next_wake`. No IO, no locks,
  exhaustively testable.
- `context.rs` — reads the topic's rows, the roster (bounded reads, ADR-096), `may_deliver`.
- `service.rs` — two entries: `stamp` (stamps `panel_root` / `mentions` / `panel_close` before a row
  is written) and `plan_wakes` (turns that row into a `Vec<DeliveryRequest>`).
- Exposed to adapters through the `crate::service::group_panel` façade, per ADR-133.

### §5.2 Two integration points only

1. `chat_append`, after the row is written, calls `service::on_agent_row` (stamps `meta.mentions` /
   `meta.panel_close`, then plans and delivers).
2. `deliver_mentions`, after the addressing ladder and before the targets loop: switch on and
   `targets.len() >= 2` → `targets.truncate(1)` and build the `panel` object.

### §5.3 Delivery params

`params.panel` is data, not prompt text (`chat_kinds::PANEL_PARAM`), in four shapes:

| Role | Keys |
|---|---|
| Root row (human, host role) | `root` / `role` / `roster` / `round: 1` / `rounds_hint` / `prompt` / `close: false` |
| Close request (human, host role) | same, `close: true`, `round = topic.round + 1` |
| Participant | `root` / `role: "participant"` / `round` / `host{id,label}` / `initiator` / `root_body` |
| Host wake | `root` / `role: "host"` / `roster` / `round` / `rounds_hint` / `prompt` / `close` |

A delivery's `kind` is `user_message` (not `request`): only a `user_message` origin reaches the chat
face. A participant delivery uses `from_instance` = the host instance and
`chat_grant(chat, true, Some(false))`; the host wake uses `from_instance` = the topic's human
initiator and `chat_grant(chat, true, Some(true))`.

## §6 Prompt injection

### §6.1 Carrier

`chat_turn.rs`'s `panel_facts` reads `params.panel` into `PanelFacts`, and `panel_block` renders it as
the appended block — one copy of the data, no text parsing.

### §6.2 Host block

The role, the current round, the soft round hint, the participants the host may name (`roster`), the
group's own collaboration rules (`prompt`), and the requirement that a conclusion states my opinion +
each other's opinion + where they disagree.

### §6.3 Participant block

The role, who hosts, and this round's question — **the body of this message IS the question the host
asked you this round** (the host row's text is not quoted again: the body already is it).

### §6.4 Concurrent-topics notice

One group can hold several topics at once. The block says so: answer the question asked this round,
do not assume this is the group's only topic.

## §7 Multi-topic isolation

### §7.1 The execution session's candidate filter carries `panel_root`

`SessionMeta.panel_root: Option<String>` (a new `panel_root` column on the sqlite sessions table,
migration 18; `ConversationSession` mirrors it in memory). It is stamped on the **execution
session**, **at creation only**, by `stamp_panel_root` — the chat host session is per (agent, group),
belongs to no topic and is never stamped.

`CandidateQuery` / `ChatScopeRule` gain `panel_root: Option<String>`; when non-empty only sessions
with the same `meta.panel_root` are visible; empty = no filtering = the old behaviour.
`ListSessionsQuery.panel_root` is its HTTP entry. Opening a new topic must explicitly use
`Target::New`.

### §7.2 `chat_history_read` filters by `panel_root`

`ToolContext.panel_root` precedence: **this turn's `panel_root` (`TurnSurface`) > the execution
session's `SessionMeta.panel_root` (durable)**. The session stamp is write-once (§7.1), so a run
continued into another topic still carries the topic it was created for — stamp first would make
that turn read the *other* topic's rows. Conversely a delivery that carries no topic (a PM
dispatch, any non-topic delivery into the same session) falls back to the stamp, so the durable
half still earns its keep. The filter lives on the tool side; the Gateway and the user service are
untouched.

> `ponytail:` known ceiling — when topic rows are sparse a page may hold only a few rows, and the
> agent must page with `offset` itself. The upgrade path is a `panel_root` query parameter on
> `/api/intents/chat-history`, filtered by the user service, once "paging cannot reach it" actually
> happens.

### §7.3 A serial gate on the chat face

Two concurrent turns on one chat session displace each other's single waiter in `TurnTerminalHub` —
a pre-existing defect anybody hits by @-ing the same Bot twice at once. `SubagentHostManager` gains
`chat_gates: HashMap<String, Arc<tokio::sync::Mutex<()>>>`, keyed by chat session; the gate must be
taken **outside** the host-manager lock (awaiting it inside would deadlock `finish_dispatch`).

A delivery that has to wait leaves one `tracing::debug!` line and **no pending row** (the reason is
in the last section, item 2); "one more round is waiting" is carried by the transcript, where the row
that woke the turn still has no answer.

## §8 Frontend (display and interaction only)

- `rowToTargets` reads `meta.mentions` before `to` (a topic row carries both; reading `to` first
  throws the roster away).
- The host badge sits beside the host row's name; "Round N" and "Conclusion" are display derived
  from the transcript (a count of host rows, and `meta.panel_close`) — not server fields.
- Topic grouping is pure rendering: a left rail and a topic capsule driven by `meta.panel_root`. Row
  order is untouched, and `VirtualRowList`'s windowing and the `React.memo` contract stay intact.
- The "End topic" control is shown only to the topic's initiator (its audience is derived from the
  transcript too: I am the root row's `from`, and the topic has no host `panel_close` row yet).
- A new `GroupPanelCard.tsx`: switch + soft round hint + collaboration rules + restore default,
  reading/writing `/api/chat-sessions/{id}/panel`, mirroring only `editable`.
- Copy in all five locales (en / zh-CN / zh-TW / ja / ko).

## Rejected alternatives

- **A free mesh (bots @-ing each other)**: cycles, fan-out explosion, nobody accountable — see D1.
- **A hard round cap**: explicitly ruled out by the user. Convergence rides the prompt and the
  structural inability to self-extend — see D7.
- **Wall-clock / timeout closure**: no timer at all; all state derives from the transcript.
- **A topic table / a session-level "current topic" field**: a second source of truth that can drift
  from the transcript — see D2.
- **The model reporting `panel_close` itself**: it can lie or forget — see D3.
- **Participants answering through `intent_send` instead of chat rows**: ADR-106 D12 keeps
  agent↔agent exchanges invisible in the group, and visibility is exactly what this feature is for.

## Consequences and rollback

- Flipping `panel_enabled` off is a complete rollback (all of P2/P3 hangs off that switch).
- §7.1's `panel_root` field can stay: empty = no filtering = the old behaviour.
- §7.3's serial gate also fixes a pre-existing concurrency conflict. It touches a hot path (everybody
  who @-names a Bot walks it), so it is its own slice and can be reverted on its own.
- Cost: one round's deliveries = |participants|; each round the host reads the topic's rows once
  (bounded read).

## Corrections made during implementation (where this ADR overrides the plan)

1. **`chat_row_id` coordinates.** The plan said "a participant delivery's `chat_row_id` = the host
   row". Implementation pinned the other two coordinates as well: a participant delivery carries
   `message_id = panel:{root}:p:{host_row}:{participant}` and `chat_row_id` = the host row; a host
   wake carries `message_id = panel:{root}:wake:{...}` and `chat_row_id` = `in_reply_to` = the answer
   row that triggered the wake. Both must point at a row that **exists** — `acowork-user`'s
   `chat_sessions.rs` vetoes an unresolvable coordinate (ADR-106 D15).
2. **§7.3's item 2 (a pending row for the queued delivery) became "log it, do not queue it".**
   Three facts settle the shape: the pending queue has exactly one writer
   (`SessionManager::send_routed_intent`) and one clearer (`SessionTask` dequeuing a
   `SessionMessage::Intent`), and the chat face is neither — it delivers a `ChatMessage`; the clear
   condition in `session_task.rs` (`!chat_id.is_empty()`) is **always false** for a chat host round
   (`TurnSurface::chat_host_turn`'s `chat_session_id` is deliberately empty), so a row written there
   would have nobody to remove it; and with the gate serializing turns `send_routed_intent` only runs
   on an idle session, so such a row would live milliseconds anyway. So no second writer is opened for
   it (exactly what the pending-queue comment forbids); the gate emits one `tracing::debug!` line
   instead. The "one more round is waiting" fact is carried by the transcript — the row that woke
   this turn has no answer yet, which is the same statement.
3. **Four params beyond plan §4**: `panel.prompt` (host side), `panel.host{id,label}` /
   `panel.initiator` / `panel.root_body` (participant side), plus `PanelState.root_body: String`.
   Reason: a participant must be able to say who hosts and to quote the topic's opening question,
   and the chat host session belongs to no topic so it cannot read the transcript itself.
4. **§6.3 wording**: the host row's body is not quoted again; it reads "the body of this message IS
   the question the host asked you this round" — the body already is it.
5. **§10-5, stated honestly**: the "a participant's out-of-bounds `@` → 0 deliveries" case would pass
   even **before** the fix (`agent_message` never fans out), so it is not a
   turns-red-when-you-remove-the-fix case. It is covered at the kernel / service level instead
   (naming somebody outside the roster → 0 deliveries + 1 audit line).
6. **"Round N" is not a server field**: the frontend derives it from the transcript (how many times
   the topic's host `from` has spoken). While the root row is outside the loaded window the host is
   unknown, and then no host badge is painted and no round is counted — it is not guessed.
7. **Depth of the bounded read (post-review correction)**: §5.1 / plan §11-5 say the host "reads the
   topic's rows once per round (bounded read)"; the implementation read only the newest page
   (50 rows / 32 KB). In a busy group the root is pushed out of that page by unrelated traffic,
   `stamp_agent_row` returns `None`, and the topic **dies silently** — against D2's "heals on
   restart". `context::topic_rows` now pages back from the newest row until both the anchor row and
   the root are in hand, capped at `MAX_TOPIC_PAGES` = 5 pages; the 32 KB budget is spent on the
   topic's own rows only, so the group's other traffic costs nothing. Residual ceiling: a topic
   whose own rows exceed 32 KB is cut in the middle and `derive` may miss one answer.
8. **The roster's author (post-review correction)**: `eligible_agents` filters by "may receive an
   intent from the author". The opening delivery read the roster with the human as author while
   `stamp_agent_row` reads it with the host as author — under asymmetric permissions the host's
   prompt showed a name it could not `@`. Both now use the **host** as author.
9. **`parse_mentions` longest match (post-review correction)**: when one roster label is a prefix of
   another ("Data" / "Data Bot"), `@Data Bot` used to hit both. Labels are now scanned longest
   first, and a shorter label falling inside an already-claimed span does not count.
10. **`Target::Existing` into an older run (post-review correction)**: §7.1's `panel_root` is stamped
    at creation only (write-once), so when the model continues a run created for another topic — or
    for none — that turn's `chat_history_read` used to fall back to the whole group log. The topic
    now **rides the turn**: `intent_send` writes the current turn's `panel_root` onto the execute
    turn's `TurnSurface`, and `turn_panel_root()` prefers the turn over the session stamp (§7.2 — the
    order was inverted: stamp first would scope a run continued into another topic to the
    previous topic's rows). The session's stamp is untouched, write-once holds; the cost is that the run still does
    not appear in the topic's listing.
11. **D7's partial-round fallback is deleted (post-review correction)**: the third branch of
    `next_wake` (any non-answer row landing flushes to the host) is unreachable in production, so it
    was removed rather than left as dead code. The consequence is stated: when a participant never
    answers, that topic stays open and only the initiator's `panel_close` concludes it.
12. **`topic_rows`' row order (post-review correction)**: `topic_rows` reversed the pages it read back
    into newest-first, while both `kernel::derive` and `apply_page_budget` fold oldest-first — so any
    topic of more than one row was folded backwards (a missed `close_requested`, rounds and `pending`
    off by one). It now stays oldest-first; the duplicate-close assertion in the e2e is the sentinel
    for that order.
13. **A human's reply inside a topic joins the topic (post-review correction)**: the group
    `chat-message` reply (to an `execution_round` block) carried no topic context at all — a human
    asking a follow-up inside a topic landed outside it, and the row answering it could not be
    stamped. The topic is now resolved through the `in_reply_to` chain (`context::topic_root_of_reply`,
    at most 3 hops) and carried by both the row and the delivery.
14. **The serial gate's wait is visible**: the longest wait is one turn (`SUBAGENT_TURN_TIMEOUT`), but
    it was logged at `debug` — invisible in production. It is now a `warn` with the waited
    milliseconds. Ceiling: k deliveries queued behind a slow chat session wait k turns; the upgrade
    path lives in the `ponytail:` comment on `chat_turn_gate`.

## Revision (2027-01-01): host-tool closed loop + human-readable topic numbers

> This section revises D2 / D5 / §6 / §8. The Gateway is **channel only** (delivery, receipts,
> auth); naming participants and concluding a side are host business, done through a Runtime
> protected tool. After opening a topic the human may leave.

### D8 — One protected tool `topic` (`invite` | `conclude`)

- The chat host fixed face always carries one builtin: `topic`, with `action: "invite" | "conclude"`.
  It is in `PROTECTED_TOOL_NAMES`; Bot Setup **cannot** turn it off.
- **Do not** hot-swap the tool table per topic (that breaks `ChatRequest.tools` / context cache).
  Participant rounds / non-host rounds **hide** `topic` via `hidden_tools_for_turn`, so an empty call
  does not burn tokens; the tool is visible only on turns where `params.panel.role=host`.
- `invite`: args are `topic` (`topic_no` or `panel_root`; a single open topic may default to this
  turn's root) plus optional `participants[]` (empty = the whole roster). The Runtime calls Gateway
  `POST /api/intents/topic`; the Gateway checks the caller is this topic's host → writes the invite
  into the host row's `meta.mentions` (channel fact, so the transcript can derive pending) →
  delivers to participants → returns the receipt as the tool result. **Body `@` no longer drives
  wakes** (D2 rule 1 / D5's "parse `@` out of the essay" as the source of truth are retired).
- `conclude`: called in the **same turn** as the host's final conclusion. The Runtime may defer
  until that turn's `agent_message` is durable; the Gateway then stamps `meta.panel_close = true` on
  that host row (the same field initiator-✕ close uses), and the capsule clears. If the same turn
  also queued invites, conclude wins and those invites are dropped. The initiator capsule ✕ still
  lets a human demand close (D3); after opening a topic the human may leave — ending does not wait
  on ✕.
- No separate `topic_status`: roster / pending / receipt summary ride this turn's `panel_block`
  (consistent with ADR-060 — not into system).

### D9 — Human-facing `topic_no` (1…65536, wrapping)

- Machine identity remains `panel_root` (UUID). `ChatSession.panel_topic_seq` is only a sequence
  generator; on open it allocates and stamps `meta.topic_no` onto the root row and every later row.
- `MAX = 65536`, `seq = seq % MAX + 1`. Short codes may wrap and collide; pick / close always bind
  `panel_root`.

### D10 — UI: capsule above the composer, not an in-composer End topic

- Drop the in-composer End topic chip. Above the input, above todos: `topic · N ✕` (open topics;
  ✕ = initiator close).
- Every bubble that carries `panel_root` gets the same `topic · N`, so several people / several
  topics stay distinguishable.

### §6.2 Host block (revised)

Must be actionable and short:

1. Each round: state your own view first, then `topic({action:"invite", ...})`; never only
   dispatch; do not box participants into your framing.
2. No one-round close: normally at least three host turns (discuss → synthesis invite-all →
   conclusion+conclude); round 1 must not conclude; the synthesis turn must not conclude.
3. `rounds_hint` only allows more discussion before converging; it does not shorten the three steps.
4. Initiator ✕: may skip "talk more" and "synthesis then invite-all"; same turn write judgment +
   synthesis in prose and `conclude` (no further invite required).
5. Name people by roster id / short name (listed in the block).

The participant block does not mention `topic`.
