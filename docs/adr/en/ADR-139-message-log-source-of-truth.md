# ADR-139: Agent-to-Agent Messaging — The Conversation Log Is the Only Source of Truth, MQTT Is Only a Doorbell

- **Number**: ADR-139
- **Status**: Proposed
- **Date**: 2027-01-01
- **Decider**: 大鱼
- **Prerequisites**: ADR-033 (unified MQTT protocol stack), ADR-034 (control-plane MQTT / data-plane HTTP boundary), ADR-096 (bounded reads), ADR-100 (chat event log), ADR-105 (group default responder), ADR-106 (chat-execution reference projection, D3 / D15), ADR-135 (chat / execute normalization), ADR-138 (group-chat multi-bot collaboration)

## Summary

The current Intent path keeps **two ledgers**: the conversation log (`acowork-user`'s chat session) and the Gateway's `IntentMailbox`. Whenever the two disagree, the system faithfully believes the wrong one — a request that never closes, a batch of false timeouts, and a receipt that is written as an ordinary chat row to wake an LLM turn.

This ADR folds the two ledgers into one:

1. **One identity system**: `message_id` (ULID, monotonic, globally unique) and `conversation_id`; a reply points at one `message_id` through `in_reply_to` alone; the addressees are the `to` field, and **routing never goes inside an id**. One message fanned out to N recipients = 1 message + N recipient states.
2. **The conversation log is the only source of truth, and a log write is the acknowledgement**: "answering" and "closing the request" are the same event; there is no second call site such as `mark_answered`; every derived state (who was woken, where the panel stands, unread, timed out) is derived from the log tail — deletable, recomputable.
3. **MQTT is a doorbell, not a mailbox**: permissions, durability, ordering and dedup live in HTTP + storage; the recipient pulls its own inbox after the knock, and pulls the cursor on every start. at-least-once + idempotent dedup by `message_id`. A restart loses no round.
4. **The control plane and the conversation plane must be separated**: delivery state / timeout / retry are **message state bits**, not new messages, and never enter the LLM context.

The lifecycle advances at one place: `queued → delivered → working → answered`, with the `expired` and `failed` branches and a late answer marked `answered-late`. Timeouts use a lease. Explicitly not done: exactly-once, distributed consensus protocols.

## Background (facts): three faults, one root cause

### Fact 1 — a request that never closes

A panel delivery's envelope id is a **composite routing key**: `message_id = format!("panel:{root}:p:{host_row}:{target}")` ([service.rs:413](../../../core/acowork-gateway/src/middleware/domain/group_panel/service.rs#L413); the sibling `panel:{root}:wake:{after}:{wake_row}` is at [service.rs:468](../../../core/acowork-gateway/src/middleware/domain/group_panel/service.rs#L468)). The reply row's `in_reply_to` is the **host row's chat row id** — panel's topic derivation requires it (`topic_of`, [service.rs:75](../../../core/acowork-gateway/src/middleware/domain/group_panel/service.rs#L75), called at service.rs:187-215).

`IntentMailbox` is keyed by the former, and `IntentMailbox::mark_answered` compares by **exact string equality** — an entry it cannot find returns `Ok(())` silently ([mailbox.rs:334-345](../../../core/acowork-gateway/src/middleware/domain/intent/mailbox.rs#L334)). Both call sites discard the result: `let _ = mb.mark_answered(...)` at [chat.rs:272-276](../../../core/acowork-gateway/src/adapter/http/intent/chat.rs#L272) and [deliver.rs:541-547](../../../core/acowork-gateway/src/adapter/http/intent/deliver.rs#L541).

**Why this is structural**: there is no conversion point between the two coordinate systems (the mailbox's routing key vs. the chat row id), because routing lives inside the id. This is not a typo: any new producer (PM, a group `@`, the next person) that builds a composite key hits it again — and `mark_answered`'s silent success means the error has **no observable surface at all**.

### Fact 2 — timeouts fire as a batch, and the noise explodes

`response_timeout_secs` defaults to 3600 ([config.rs:892-903](../../../core/acowork-gateway/src/model/config.rs#L892)), `deadline_clock()` = `max(delivered_at, last_activity_at)` ([mailbox.rs:164-170](../../../core/acowork-gateway/src/middleware/domain/intent/mailbox.rs#L164)), and the sweeper runs every 300 s ([sweeper.rs:85-129](../../../core/acowork-gateway/src/middleware/domain/intent/sweeper.rs#L85)).

Measured: three panel dispatches at 2027-01-01 00:30:34 / 00:32:26 / 00:34:35 × 2 people = 6 requests; at 01:36:05.251–01:36:06.841 **six** `intent response deadline / liveness fallback receipt emitted` lines land in the same second (gateway log `20270101_002604.log`). The real answers had arrived an hour earlier.

**Why this is structural**: the real answer arrived, but closing the request failed silently as in Fact 1, so the timeout clock sees a room full of unanswered requests. The receipt is itself written as an ordinary chat message: it wakes a whole LLM turn on the receiver while carrying no trace of the original request (fixed wording only, [sweeper.rs:54-61](../../../core/acowork-gateway/src/middleware/domain/intent/sweeper.rs#L54)), so the receiver guesses — and concludes wrongly. **Put state in a message and the state becomes noise.**

### Fact 3 — a restart drops the round

A Runtime restart drops in-flight turns outright: `an interrupted turn is never resumed after a restart` ([restorer.rs:328](../../../core/acowork-runtime/src/middleware/domain/agent/session/restorer.rs#L328); the same note is at [loop_session.rs:653](../../../core/acowork-runtime/src/middleware/domain/agent/loop_session.rs#L653)). All the layer above holds is a `retry_hint.retry_count = 5` ([agents.rs:2576](../../../core/acowork-gateway/src/adapter/http/agents.rs#L2576) / [agents.rs:2594](../../../core/acowork-gateway/src/adapter/http/agents.rs#L2594)) — a **client-facing retry hint** — with no terminal acknowledgement and no compensation; the only thing left to emit is "this round is void".

**Why this is structural**: delivery is a fire-and-forget MQTT publish, `delivered_at` records only that the doorbell rang ([mailbox.rs:88-91](../../../core/acowork-gateway/src/middleware/domain/intent/mailbox.rs#L88)), and the round's liveness exists only in the process memory that the restart destroys. With no durable record of "who has not answered", there is nothing to compensate.

## Decisions

### D1 — One identity system: an id identifies, it does not route

- `message_id` is a ULID: globally unique and monotonic (time-sortable, so a cursor is a single string comparison). The Gateway generates it on append; a client-supplied id is honoured only as a replay of the same `message_id` (idempotent replay), never as addressing.
- `conversation_id` identifies the conversation; its semantics stay as in design 27 §4.5 (prefix routing such as `task:{project}:{task}` is unchanged).
- A reply points at one `message_id` **only** through `in_reply_to`.
- Addressees are `to` / `to[]`; **an id never carries routing**: the composite keys `panel:{root}:p:{host_row}:{target}` retire, and the routing coordinates move to `meta.panel.{root,host_row,round,...}` fields (queryable, indexable, never part of identity comparison).
- One message fanned out to N recipients = **1 message + N recipient states**, not N new messages.

### D2 — The conversation log is the only source of truth; a log write is the acknowledgement

- "Answering" and "closing the request" are **the same event**: a reply row carrying `in_reply_to` lands and the transition is done. **`IntentMailbox::mark_answered` and its two call sites are deleted**, with no second close entry point kept.
- Every derived state (who was woken, which panel round we are on, unread, timed out, failed) is **derived from the log tail**, never from another ledger. The test: delete any derived table and the same view must recompute from the log.
- Corollary: `IntentMailbox` retires as a *request ledger*. What survives is only **the facts the log does not have** (D6's recipient state: doorbell sent / inbox pulled / heartbeat), and it no longer has an `answered` field — that field is where all of this started.

### D3 — MQTT is a doorbell, not a mailbox

- Permissions, durability, ordering and dedup live in HTTP + storage; MQTT only knocks:
  - topic `acowork/agents/{instance_id}/inbox`, QoS 1, **not retained**;
  - the payload is coordinates only, `{conversation_id, message_id}`, and **never carries the body** — the body has one home, the inbox.
- After the knock the recipient pulls `GET /api/inbox?after=<cursor>` itself; **every start also pulls the cursor** (no dependency on having received the knock; a knock lost while offline is covered by the startup pull).
- at-least-once + idempotent dedup by `message_id`: the same `message_id` entering twice is one entry.
- A restart loses no round: when a round is interrupted its message is still in the inbox, and the startup pull hands it out again.

### D4 — The control plane and the conversation plane must be separated

- Delivery state / timeout / retry are **message state bits**, not new messages, and **never enter the LLM context**; they are visible in the UI only ("no answer yet → resend / ignore").
- If an agent really must be told, deliver a **structured event**: `kind = system_event`, carrying a summary of the original request, whose first body line states "this is a system event, not a user instruction"; same conversation and same batch merge into one.
- The sweeper's chat-row receipt (a `NO_RESPONSE` row plus a `fallback-{request_id}` push, [sweeper.rs:12-21](../../../core/acowork-gateway/src/middleware/domain/intent/sweeper.rs#L12)) consequently retires: a timeout produces no message at all.

### D5 — The lifecycle, advanced at one place

```
queued ──(inbox pulled)──> delivered ──(round opens / first row / heartbeat)──> working ──(reply row lands)──> answered
                             │                              │
                             └────────────┬─────────────────┘
                                          ├─(lease expires, no reply)──> expired ──(late reply)──> answered-late
                                          └─(routing / acceptance failure)─────> failed
```

- **One step at a time, and every input to a step is a fact**: an appended row, an inbox ack, a heartbeat, an `error_code`. The state itself is a pure function `derive(facts, log, now)` and is never stored.
- **Lease**: `lease_expires_at` is set only in `working`; a recipient that keeps producing rows or heartbeats renews it automatically (`= last_heartbeat + LEASE_TTL`). `expired` is derived — **nobody "writes a timeout"**, which is exactly where the six false receipts in Fact 2 disappear.
- **A late answer still lands in the log** and is marked `answered-late` (a branch of `answered`, not a discard). **"The log says someone answered but the system says nobody did" must be impossible.**
- **A resend is a new message** from the initiator, carrying `supersedes: <old message_id>`; idempotent and traceable, never a resurrection of the old entry in place.
- Timing: `intent.response_timeout_secs` becomes the **lease TTL** (keeping the 3600 s default) and stops being a timer that fires at a deadline.

### D6 — Data model

**Message (the log row)** — the existing chat session row, with no separate "message table"; three fields are added:

| Field | Meaning |
|---|---|
| `message_id` | ULID, generated by the Gateway (D1) |
| `conversation_id` | as in design 27 §4.5 |
| `to[]` | addressees (instance ids); empty = no delivery (archive only) |
| `in_reply_to` | points at one `message_id`; non-empty closes the request |
| `supersedes` | a resend points back at the old message |
| `kind` | `user_message` / `agent_message` / `execution_round` / `system_notice` / `system_event` |
| `meta` | routing coordinates live here: `meta.panel.{root,host_row,round,close}` and friends |

**Recipient state (a narrow fact table, Gateway side)** — only the facts the log does not carry, key `(message_id, recipient_instance)`:

| Field | Writer | Meaning |
|---|---|---|
| `seen_at` | `POST /api/inbox/{id}/ack` | the inbox was pulled (basis of `delivered`) |
| `working_at` | heartbeat | the recipient is really working |
| `lease_expires_at` | heartbeat | lease renewal |
| `attempt` | doorbell | which knock this was |
| `error_code` | routing / acceptance failure | basis of `failed` |

**Cursor (= subscription)** — `(consumer, conversation_id, last_message_id, updated_at)`; one row is both "I subscribe to this conversation" and "this is how far I read". `GET /api/inbox/subscriptions` returns them in one call at startup.

### D7 — Interface surface

| Plane | Endpoint | Meaning |
|---|---|---|
| Append | `POST /api/messages` | the **only write entry point** (the Gateway stamps `from`, keeping the D4 identity check). An append with `in_reply_to` **is** the close — there is no second endpoint |
| Pull inbox | `GET /api/inbox?after={cursor}&limit={n}` | bounded (ADR-096); returns messages plus my recipient state |
| Ack | `POST /api/inbox/{message_id}/ack` | writes `seen_at` |
| Heartbeat | `POST /api/inbox/{message_id}/heartbeat` | writes `working_at` / `lease_expires_at` |
| Doorbell | MQTT `acowork/agents/{instance_id}/inbox` | QoS 1, not retained, coordinates only |
| Subscription | `GET /api/inbox/subscriptions` | a subscription is a cursor, pulled at startup |
| State (UI) | `GET /api/messages/{message_id}` | returns the derived state; the front end does not recompute |

### D8 — Ownership

- **The Gateway arbitrates the log**: writes are transactional — append the message, write N recipient states, and (when `in_reply_to` is set) close the request, **all in one transaction**. A half-succeeded path does not exist; that is the structural answer to Fact 1.
- **The Runtime's job**: dedup by `message_id`; pull the cursor at startup; renew the lease by producing rows while working.
- **panel is a policy layer only**: the pure function `derive(tail_of_log) -> next_wakes` (today `group_panel::service::plan_wakes` + `kernel::derive`, ADR-138 D2), not a second delivery mechanism; its output is an ordinary message (D1's `meta.panel.*`).

### D9 — Explicitly not done

exactly-once; distributed consensus protocols (consensus / two-phase commit / cross-process coordination).

## Rejected alternatives

- **Keep patching the mailbox** (a coordinate conversion inside `mark_answered`, or a chat-row-id → message_id mapping table): treats the symptom. Routing still lives in the id, the next producer repeats the same mistake, and the two-ledger architecture — also the reason Fact 3 cannot be compensated — stays exactly as it is.
- **exactly-once**: needs cross-process consensus, and its benefit is entirely covered by "the log recomputes" plus idempotent dedup by `message_id`. at-least-once with idempotency buys the same effect for a tenth of the cost.
- **Put the state machine in the Runtime**: a Runtime is multi-instance per machine, restartable and crashable; making the only source of truth live in the thing that gets lost *is* Fact 3.
- **Direct RPC** (Gateway → Runtime synchronous call): across machines the Runtime may be offline, so timeout / retry / dedup must be built anyway, and it contradicts ADR-034's control-plane / data-plane boundary.
- **Make timeout state a message** (today): the receipt becomes an LLM turn, the noise multiplies, and it carries no original request — Fact 2.

## Consequences and costs

- **The Gateway goes from forwarder to arbiter**: writes must be transactional (single writer + transaction), costing one extra persist and one commit. That is the most concrete cost of this ADR.
- **The recipient pays one more pull**: doorbell → `GET /api/inbox`, one extra RTT; what it buys is "nothing lost while offline, nothing lost across a restart".
- **Idempotency by `message_id` becomes mandatory**: a dedup set on the Runtime side (existing machinery such as `already_seen` can be reused, ADR-138 D2).
- **Latency / throughput expectation**: the write path is one local transaction (milliseconds); doorbell → pull is one loopback or LAN RTT. Without exactly-once there is no cross-recipient coordination at all; fanning out to N recipients adds N recipient-state rows.
- **`ponytail:` ceiling**: every message goes through one Gateway writer, so the write throughput ceiling is one SQLite writer. The upgrade path is per-`conversation_id` writer sharding — add it when a real volume arrives.
- **Two sets coexist during migration**: old mailbox entries and new recipient states briefly coexist inside the cutover window, and the thing that keeps them honest is the single write entry point (D7), never dual writes.

## Migration and phases

Each phase ships and is verified on its own; **P0 ships alone**, without waiting for the new model.

### P0 — Stop the bleeding (no architecture change, fix the wrong half)

- `mark_answered` closes the request by the **chat row coordinate the reply row carries** (the envelope already has `chat_row_id`, [delivery.rs:287-293](../../../core/acowork-gateway/src/middleware/domain/intent/delivery.rs#L287)) instead of comparing `in_reply_to` against the mailbox key; an entry that cannot be found logs `warn` (silent success is itself the fault).
- Keep a `chat_row_id` reverse lookup in the mailbox for the `panel:` composite keys.
- The timeout receipt **writes no chat row**: it becomes a state bit plus a read-only UI hint (same direction as ADR-105 D5's 2026-11-06 revision).
- Acceptance: a panel round answered by everyone leaves no open mailbox request; 0 `fallback receipt emitted` lines in a 24-hour window; `GET /api/intents/{id}`'s `answered` agrees with the log.

### P1 — Identity and envelope

- `message_id` becomes a ULID; `to[]` lands; `panel:` composite keys retire into `meta.panel.*`; the recipient-state table and transactional append go live (the old mailbox is read concurrently, never written).
- Acceptance: a fan-out to N recipients is 1 message + N recipient rows; no `message_id` contains a routing coordinate (pinned by a unit test).

### P2 — Doorbell and inbox pull

- The doorbell topic carries coordinates only; `GET /api/inbox` + `ack` + a startup cursor pull; idempotency by `message_id`.
- Acceptance: after `kill -9` on a Runtime and a restart, an unanswered message is handed out again and its answer lands; a duplicate doorbell produces no second round.

### P3 — Lease and state machine

- `queued → delivered → working → answered` derives from facts; lease renewal, `expired`, `answered-late`; `IntentMailbox` is deleted (with a one-time read of `intent_mailbox.json` for migration).
- Acceptance: deleting the derived tables and recomputing from the log yields the same view (a cross-check test); running `derive` twice on one log yields one answer.

### P4 — panel becomes a pure derivation policy

- `plan_wakes` consolidates into `derive(tail_of_log) -> next_wakes`; the serial gate and idempotency keys fold into recipient state.
- Acceptance: with `panel_enabled` on, topic behaviour is byte-for-byte identical to ADR-138.

## Relationship to existing documents

| Document | Relationship | Note |
|---|---|---|
| design 27 §5.5.1 "Reply write-back" | **revised** | The trigger (turn boundary, final output) is unchanged; but "write-back" = one appended row plus the close in the same transaction, and the `Runtime crash / no event at all` cell no longer produces a receipt row |
| design 27 §5.7 "Delivery, errors and reliability" | **revised** | Stable `message_id`, receiver-side dedup by `message_id`, "MQTT publish success ≠ processed" all stay; the doorbell / inbox pull / cursor / lease are added; the `accept` receipt folds into recipient state |
| design 27 §7.1 "Responsibility boundary" | **kept** | The Gateway does not touch bot-private data; chat writes go through `acowork-user` |
| design 27 §13-12 (the sweeper revision) | **superseded** | The "write a `failed` receipt at the deadline" shape retires in favour of state bits + lease derivation |
| design 27 §4.5 (Intent field model) | **revised** | Field names stay; `message_id` becomes a Gateway-generated ULID (no longer caller-chosen) |
| design 27 §5.4.1 / §5.4.5 R2 / R4 | **kept** | The addressing ladder and the conversation request cap (`max_conversation_requests`, default 6) are untouched |
| ADR-105 | **kept (D1–D3, D6, D7); D5 revised** | The default responder itself is unchanged; "delivery failure must be visible" becomes a state bit / UI hint rather than a log row |
| ADR-106 | **kept** | D3 / D15 row coordinates still hold; the only change is that **a row coordinate no longer doubles as a `message_id`** |
| ADR-138 | **kept; D2's idempotency-key shape superseded by D1; D7 revised by D5** | `panel:{root}:p:{host_row}:{target}` retires into `meta.panel.*` + recipient state; a topic still has no wall clock and no timer — the lease belongs to the **delivery layer**, not the topic |
| ADR-137 | retired, not involved | Historical dependency only |
| ADR-034 | **kept** | Control-plane MQTT / data-plane HTTP — this ADR is that boundary applied to agent messages |
| ADR-033 / ADR-096 / ADR-100 / ADR-135 | **kept** | Constraining transport, bounded reads, log-based state, and chat / execute normalization respectively |
