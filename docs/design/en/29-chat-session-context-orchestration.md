# Chat Session Context Orchestration Design (Chat Router)

> Version: v1.4 | Updated: 2026-11-11
>
> v1.1: chat kind vocabulary synced with [ADR-106](../../adr/en/ADR-106-chat-execution-reference-projection.md) — `execution_round` reference rows are not projected into the router context, and `interaction_request` / `turn_started` / `router_fallback` keep a projection only for historical rows (no longer written after P4 / P6).
>
> v1.2: the acts are renamed to `exec_session_create` / `exec_session_propose_continue`, the read-only `exec_session_read_round` is added, the retired `current` candidate column is dropped from the text, and the hard context-caching constraint is written down (see §11).
>
> v1.3: `exec_session_create` takes `background` instead of `message` (background only — the Runtime delivers the human's own words unchanged), and that background rides as a reference part (`params.context_refs` → a `context_ref` entry) after the execution session's `user` row; see [ADR-107](../../adr/en/ADR-107-message-ref-part.md).
>
> v1.4: `exec_session_propose_continue` is renamed to `exec_session_route_confirm` and turned into a suspending tool — the call parks the turn on the human's click and the answer returns to the model as a tool result (see §12, with the ADR-106 revision of 2026-11-11).
>
> Related: [ADR-099](../../adr/en/ADR-099-chat-session-llm-router.md) (Chat Router decision), [ADR-060](../../adr/en/ADR-060-prompt-cache-friendly-context-block-reorg.md) (stable prefix + append at the tail), [ADR-063](../../adr/en/ADR-063-package-level-prompt-override.md) (package-level prompt overrides), [ADR-066](../../adr/en/ADR-066-llm-provider-cache-tokens.md) (cache token accounting), Design 27 (Intent Messaging and Group Chat)

## 1. Goals and Constraints

Every Chat Router turn is a **stateless** LLM call (a turn may call the model more than once when it runs information rounds — see ADR-099 D3): no resident session is created, and the context is rebuilt from chat history and runtime state. The orchestration must therefore satisfy three properties at once:

1. **Semantic completeness**: the model sees recent conversation, the current draft config, and the routable execute sessions;
2. **Prefix stability**: between adjacent turns nothing changes except the tail, maximising provider prompt-cache hits;
3. **Bounded cost**: both the history window and each message have hard caps, so group chats and long attachments cannot inflate the prompt.

The only design principle is **stable prefix + append at the tail** (ADR-060). Anything that changes every turn must live in Block C and must never enter Block A or B.

### 1.1 Non-goals

- Do not change the execute session's Block A/B layout (defined by ADR-060);
- Do not let the router read execute-session JSONL bodies (ADR-096);
- Do not summarise chat history — window trimming is a drop, because the router only needs recent context.

## 2. Three-block Layout

```mermaid
graph TD
    A["Block A · static kernel<br/>system message<br/>byte-stable"] --> B["Block B · append-only history projection<br/>chat messages (excluding the current one)<br/>append only at the tail"]
    B --> C["Block C · dynamic block<br/>candidates / draft config / current time<br/>changes every turn, placed last"]
    C --> M["current user message<br/>tail of the same user message"]
    style A fill:#c8e6c9
    style B fill:#c8e6c9
    style C fill:#fff9c4
```

The final `messages` array:

| Index | Role | Content | Change frequency | Cache |
|---|---|---|---|---|
| `[0]` | system | Block A (base + persona + scenario) | process/package upgrade | `ephemeral` breakpoint |
| `[1..N]` | user/assistant | Block B (history projection, excluding the current message) | tail append only (batch rebuild on trim) | `ephemeral` breakpoint at the end |
| `[N+1]` | user | Block C + current user message (same message, Block C first) | every turn | not cached |

Block C and the current message are merged into one user message to avoid two consecutive user messages; see §5.3 for the format.

## 3. Block A: Static Kernel

### 3.1 Composition order

```
[chat.md override]               // present and non-blank: replaces all three layers below
                                 // a session-scoped (group) chat.md wins over the package prompts/chat.md
                                 // only {{agent_name}} is substituted
— otherwise the built-in default —
[CHAT_ROUTER_BASE_PROMPT]        // Runtime constant (acowork_core::chat_prompt)
                                 // role boundary / exec_session_* act contract (incl. exec_session_read_round) / decision rules / safety rules
## Persona                       // manifest fallback
<persona text>
## Scenario                      // 1:1 or group, two stable variants
<scenario text>
— appended in both cases —
## Capabilities                  // the agent's capability face + its only door (see §3.7)
<capability text>
## Identity                      // user language / timezone (identity_context)
<identity text>
```

The order is fixed and the separator is fixed (`\n\n`); no content-based sorting and no conditional omission beyond the documented fallbacks. The kernel, persona and scenario literals live in `acowork_core::chat_prompt`: `acowork-user` seeds a group session's `chat.md` from them and `acowork-runtime` assembles the built-in default from them, so the two can never drift.

### 3.2 Base

The base is maintained by the Runtime and contains:

1. Role boundary: you are the conversation front desk of `<bot display_name>`; you may answer, look a fact up, route, or create an execution session;
2. Tool contract: the routing acts are only `exec_session_create(background)` (no `target`, so it can only open a session; `background` supplies context only and never restates the human's words — the Runtime delivers those unchanged, and the background rides as a reference part after the `user` row, ADR-107; formerly `new_task`) and `exec_session_route_confirm(target, why)` (a continuation confirmation: writing the card parks the turn until the human clicks, and the click comes back to the model as a tool result; `why` is mandatory — a card with no reason hands the routing work back to the human; renamed from `exec_session_propose_continue` on 2026-11-11, see §12)); the read-only information tools are `memory_recall` and `http_request` (GET-only, per enablement) plus the always-exposed `exec_session_read_round(target, rounds)` (added 2026-11-04, see §11); the number of lookup rounds is a prompt-level soft limit ("usually zero, rarely one or two"), never a hard code cap;
3. One decision axis, and only one: can the three reachable sources — this turn’s `[runtime context]` and `[candidates]`, the `[referenced rounds]` the human pointed at, the agent’s own long-term memory (recall tool) — plus one public page (`http_request`) answer this question? If yes, answer; if no, route to an execution session. Continuing an in-flight session is an internal branch of that second case, not a separate rule: continue when you are sure it settles the question, create when you are not. The prompt lists **no** worked examples of “what counts as work” — that list is exactly what made the previous version classify “change my own name” as small talk and refuse it (a rename, ADR-111, is work and belongs in an execution session); an example list lets an untypical case override an axis that one sentence states;
4. Safety rules: use only information in the candidate list; never restate other chats; never promise execution details; never @ another bot on the human's behalf.

When a `chat.md` is present and non-blank it **replaces the whole built-in chat prompt body** (kernel + persona + scenario), with only `{{agent_name}}` substituted; absent, the built-in default is used. Two parts are never the file's to drop. First, the `# Safety` invariants are a non-trimmable tail the Runtime re-appends to the body on every turn (`chat_prompt::with_chat_prompt_tail`), so removing them from a `chat.md` has no effect on what the model sees. Second, the safety boundary is structural, not literal: the router only ever holds `exec_session_create` / `exec_session_route_confirm` and the read-only tools, so rewriting the prompt cannot grant it a new capability (ADR-099 D6). A group's `chat.md` is also **writable only by its owner or an admin** (ADR-098 governance) and read by any participant, so one member cannot inject a prompt that steers another member's bot. The right-hand panel edits the body only — the `# Safety` tail is not shown there (the `chat-md` API returns the body with the tail stripped) and is re-applied by the store and the Runtime on save, so a member is never handed editable text that saving would silently revert.

**Instance identity belongs to the framework prompt, not to the package.** The very first section of the system prompt is `## Self` (`acowork-runtime`’s `agent::self_identity`): `- Your name: <instance name>` (plus `- Your role:` when the manifest has one) and one rule — you are this agent, not the model behind it; name and identity questions are answered from here, and which LLM you run on is a separate factual question that never substitutes for who you are. It sits first because the package’s prose is in the second person and assumes the identity is already known: the name has to appear before the text that belongs to it. At the tail it would be diluted by retrieved memory, environment and the workspace prompt file. It is re-read from `AgentCore` every turn, so a rename (ADR-111; the single writer is `usecases::instance_identity::apply_name`) is visible on the next turn — the system prompt is one message with one `cache_control` breakpoint, so a change anywhere invalidates the whole prefix once. Renames are rare; that is an acceptable price. The section writes `- Your name:` only when the body it is prepended to does not already contain the instance name (`SelfIdentity::is_named_in`), so a name never appears twice in one prompt; and whether `chat.md` mentions `{{agent_name}}` no longer decides whether the name reaches the context.

**A built-in prompt can be put back.** `chat.md` is seeded once and is the operator’s file afterwards, so a Runtime upgrade’s improved kernel would never reach an installed package. `POST /agents/{id}/prompts/reset` writes the framework-owned prompt files back to their built-in bytes (the table is `package::framework_defaults`; today only `chat.md`) and then runs the existing reload path. Package-authored files (`system.md`, `rules.md`, …) are not in the table — their original bytes exist only inside the `.bot` archive — so asking for them returns `unsupported` rather than a silent no-op. The bytes written carry a marker holding their own fingerprint, so “never edited” survives releases and the panel’s “is this still the built-in?” no longer flips with every kernel change.

The base is also the **only text on this path that rides every chat turn of every bot**, so it carries a byte budget (2 432 B, asserted by `chat_prompt::tests::kernel_stays_within_its_byte_budget`; currently 2 320 B. The previous budget was 5 KiB and fully spent — on four act descriptions and nine “does this count as work” criteria that repeated and contradicted each other; collapsing them into one axis brought it to 2 432 B). The budget is a ceiling, not a target: it is spent on policy and constraints, not prose. Three rules keep it honest — a rule lives in exactly one place (the axis does not restate what the scenario section or the `# Safety` tail already says); **tool names and inline block names** (`exec_session_create`, `exec_session_route_confirm`, `exec_session_read_round`, `http_request`; `[candidates]`, `[attachments]`, `[attached refs]`, `[referenced rounds]`) are taught verbatim, because a model can only call a name it has seen (`chat_prompt::tests::compression_kept_every_contract_token`, and `acowork-runtime`’s `the_prompt_teaches_exactly_the_tools_the_wire_offers`); **parameter names and semantics do not enter the prompt** — the wire schema owns them, each parameter’s contract (`target` is a candidate alias, `why` is required, `background` supplies context only and never restates the words, `rounds` 1–3) lives in its field description and is asserted by `acowork-runtime`’s `every_tool_parameter_carries_its_contract`. Restating it in the prompt would be a third copy of one contract. Adding a rule therefore means compressing elsewhere, or raising the budget deliberately.

### 3.3 Persona and the `chat.md` precedence

Any non-blank `chat.md` replaces the whole built-in prompt, **not just the persona section**. Lookup order:

1. session-scoped `chat.md`: `acowork-user`'s `chat-sessions/{id}/chat.md`, `user_group` / `project_group` only, read by any participant and editable only by the group owner or an admin (ADR-098) from the group's right-hand settings panel; seeded with the built-in default (group variant, including the non-trimmable `# Safety` tail) on first read;
2. package `prompts/chat.md` (≤ 16KB, whitespace-only counts as absent; seeded with the built-in default on bot start, the layer a 1:1 chat uses);
3. the built-in default = kernel + manifest persona (`display_name` / `name` + `role` + `description` assembled into one sentence) + scenario.

`chat.md` joins the ADR-063 `OVERRIDABLE_PROMPTS` list:

- excluded from execute system-prompt assembly (the same exclusion rule as `summary.md`);
- refreshed by `POST /agents/{id}/prompts/reload`;
- viewable and editable in the Debug panel.

### 3.4 Scenario section

| Scenario | Detection | Additional rules |
|---|---|---|
| 1:1 (`user_agent`) | `chat_kind == "user_agent"` | draft-config semantics (the user edits config in chat), direct conversational tone |
| Group (`user_group` / `project_group`) | otherwise | multi-user speaker labels, @ target note, privacy rules, task follow-up rules |

The scenario text is **two independent stable strings**, so 1:1 and group each form their own cached prefix.

### 3.5 Stability rules

Block A must not contain:

- current time/date, "today"/"yesterday";
- candidate lists, session status, last-activity times;
- random values, request ids, message ids;
- any structure serialised in HashMap order.

`identity_context` changes only when the user's language/timezone changes (low frequency) and is acceptable. `## Capabilities` (§3.7) derives only from the bot-level capability set and is name-sorted, so it is turn-independent; only a change of that set (MCP server or skill added/removed) costs a prefix miss, which is expected.

### 3.6 Isolation from the execute prompt

The router loads none of:

| Source | Reason |
|---|---|
| `prompts/system.md` | execution identity and engineering conventions; induces task execution |
| `prompts/constraints.md` | execution behaviour constraints; conflicts with the router role |
| other `prompts/*.md` | task/output-format directives unrelated to routing |
| skills summary | execution skills; the router has no matching tools |
| workspace prompt file (AGENTS.md) | project execution conventions; belongs to the execution session |
| retrieved memory | changes every turn (breaks Block A) and belongs to execution context |

`## Capabilities` lists skill names and tool names only — no SKILL.md body, no tool schemas, no skills-summary text — so it does not contradict the "skills summary is not loaded" row above: the router is told *what* exists, not *how* to use it; how to use it is the execution session's job of reading SKILL.md.

### 3.7 `## Capabilities`: the capability face and its only door

On a chat turn the router's wire tools are the two acts plus two read-only tools (§3.2), while the bot's real capabilities — MCP servers, skills, builtin tools — exist only inside an execution session. Without this section the model's entire picture of "what I can do" is that short list; and "can you do X" falls under the kernel's decision rules as small talk about itself, answerable in plain text without routing, while the safety tail forbids promising outcomes — so "I can't" is the only self-consistent answer, even when the execution sessions are fully equipped for X. The inventory alone is not enough either: a model that knows it holds `shell` but not how to reach it either claims it already did the work or invents a `session_config` switch.

The section is produced by `chat_router::prompt::build_capability_section`, rules first and data after:

1. The rules state constraints only, one clause each: not one listed capability is the router's to run (the two read-only lookups above are the sole exception); exactly one door leads from a capability to action, `exec_session_create`, with nothing to enable first (a new session already carries everything under `available now`, and `session_config` is not a switch); "can you do X" gets one sentence, and is routed in the same turn when a real job sits behind it — without that clause the kernel's "never route conversation addressed to you" makes the old answer self-consistent again; `(+N more)` means the list was truncated and must not be read as "not installed".
2. `- available now:` MCP servers (grouped from `mcp_<server>__<tool>`, with a tool count each), skill names, builtin tool names;
3. `- declared but not installed:` the manifest's `[[mcp_servers]]` minus the servers that are actually connected — a binary conclusion the code computes, so a small model never has to do the set difference.

The append point is the same as `## Identity` (inside `build_block_a`, after the `# Safety` tail), so a `chat.md` override can replace the persona but cannot delete the one statement of what the bot can do and how to use it: it states bot facts, not persona prose. With no capability at all the section is omitted entirely, and a bare package gets Block A byte-identical to before. Per-group name caps are 12 / 16 / 32 (servers / skills / builtin tools), 8 declared gaps, 40 bytes per name; overflow renders as `(+N more)`, and the rules teach the model not to read absence behind that marker as "not set up". The section explains nothing the model already knows (the safety tail's "do not promise results" is not restated). A fully equipped bot measures 1004 B.

The data comes only from bot-level sets (manifest, `core.all_tools`, the skill registry) and never from the turn, so it is byte-stable for a given capability set and lives inside the cached prefix; only a change of the set itself (an MCP server or skill added/removed) costs one prefix miss.

## 4. Block B: Append-Only History Projection

### 4.1 Message projection

Each chat message becomes one `ChatMessage`:

| chat kind | role | content format |
|---|---|---|
| `user_message` | user | `[user:<from>] <body>` |
| `agent_message` | assistant | `[bot:<from>] <body>` |
| `interaction_request` | user | `[card] <title>` + options (fixed format). **No longer written after P6**, the projection stays only for old transcripts (ADR-106 D8 / D14) |
| `system_notice` | user | `[system] <fixed text>` (see §4.3) |
| `execution_round` | — | **Not projected**: it is an empty-body pointer, not a sentence worth reading. The round's content is the `user_message` beneath the reference row, and that is what the router reads (ADR-106 D3) |

Attachments are never inlined; only fixed-format metadata is appended:

```
[attachments] report.pdf (application/pdf, 12KB), screenshot.png (image/png, 340KB)
[attached refs] chat_prompt.rs, src/lib.rs (L12-L25)
```

The two lines are the two kinds of thing a turn can carry, arriving on two different params: `[attachments]` is files uploaded into this chat (`chat_attachments`, whose metadata the Gateway reads back from the session's `files/` dir); `[attached refs]` is workspace references the human pointed at (`attached_items`, node-local paths the Gateway cannot read, so the prompt carries only a display name and a line range — the `acowork_core::protocol::AttachmentLabel` projection, the same shape the chat row's `meta.exec_attachments` and the desktop chip carry; a workspace arm also carries `absPath` for the chip's click, which this line never renders — ADR-100 D12 Rev. 9).

Both lines come from `context::attachment_lines`, and Block B (history rows) and Block C (the current turn) go through it: **the message the router decided on must read byte-for-byte the same once it is history**, or every later turn reasons over a transcript that never existed. A line range is spelled `L{start}-L{end}` (`L{start}` when single), matching the chips' `selectionRange`.

### 4.2 Determinism

The projection of a given chat message must be **byte-identical** across turns and process restarts:

- no relative time ("3 minutes ago") or absolute time;
- no message ids, offsets, or sequence numbers;
- truncation on UTF-8 character boundaries with the fixed suffix `…[truncated]`;
- per-message body cap `max_message_bytes` (default 2KB), attachment metadata cap 512B;
- fixed field order, no HashMap iteration.

The guard test is "two projections of the same input are equal".

### 4.3 Fixed text for cards and system notices

| notice_type | Projected text |
|---|---|
| `turn_started` | `[system] A round started in session <sid8>` (`sid8` = first 8 chars of meta.agent_session_id) |
| `interaction_request` | `[card] <title>` + one line per option |
| `delivery_failed` | `[system] Delivery failed` (legacy arm: no writer since 2026-11-06, read only for old transcripts — ADR-105 D5 revision) |
| `budget_exhausted` | `[system] Conversation budget exhausted` |
| `truncated` | `[system] Response truncated` |
| `unavailable` | `[system] Bot unavailable` |
| `router_fallback` | `[system] Routed automatically` |

`<sid8>` comes from the message meta and never changes after write, so the projection is stable.

`turn_started` / `router_fallback` have the same status as `interaction_request` in the table above: **after P4 / P6 nothing writes them any more**, the projection is kept only so an old history still reads byte-for-byte the same (§4.2 determinism, and ADR-106 D14 — the presentation layer hides them, the context does not). The `notice_type` values written today are `session_choice` / `confirm_continue` (the addressing questions of ADR-106 D6). They do enter the context, because that is a question put in front of the human — but through the generic arm of `notice_text`, `[system] Notice: {notice_type}`, not a line of the fixed-text table above; the table lists the legacy arms and the channel facts that still have dedicated text.

### 4.4 Window anchor and batch trimming

The naive "last N messages" implementation drops the oldest message on every new one, shifting the whole array and changing the prefix hash — cache hits collapse to near zero. This design uses an **anchor + batch trim** to amortise rebuilds.

The window is sized in **context (tokens)**, not in rows: a one-word "ok" and a 2 KB incident report are not the same amount of context, so a fixed row count is simultaneously too generous for chatty transcripts and too tight for dense ones. The trimming criterion is therefore `max_tokens`; rows are only a transport ceiling (one Gateway page).

- `anchor_seq`: the front boundary of the window — the `seq` of the newest row already excluded; every returned row satisfies `seq > anchor_seq`;
- `max_tokens`: default 8,000 tokens (configurable in the Bot Setup panel as `chat_router.history_max_tokens`, clamped 1000–64000), estimated through the unified `crate::token::count_text`. The Gateway's 32 KiB page byte cap is ≈ 9.1k tokens at the default 3.5 chars/token, so the default sits just inside the transport ceiling;
- `slack_tokens`: default `max_tokens / 8` — how far the window may grow past the budget before it is rebuilt;
- `retain_tokens`: default `max_tokens / 2` — the context kept after a rebuild;
- `max_rows`: rows one Gateway page can carry (50 minus the margin for the current message and the anchor row). Transport-determined; a config may tighten it (`chat_router.history_window`, demoted to a row ceiling). A rebuild keeps `max_rows / 2` rows.

Per turn:

```
history = rows with seq > anchor_seq      // excluding the current message
if len(history) > max_rows:               // transport ceiling
    keep the newest max_rows / 2 rows       // batch rebuild too, never one row per turn
    anchor_seq = seq of the newest dropped row
if total_tokens(history) > max_tokens + slack_tokens:
    walk back from the newest until retain_tokens is exceeded (keep >= 1 row)
    anchor_seq = seq of the newest dropped row
```

In steady state `anchor_seq` is unchanged and Block B only grows at the tail; rebuilds are amortised over the gap between `retain_tokens` and `max_tokens + slack_tokens`, so one happens roughly every 0.6 of a budget worth of new content rather than once per message. A chatty transcript never reaches the token budget; the row ceiling bounds it with the same rhythm — 48 → 24 rows, then append up to 48 again — so the steady-state window sits between 25 and 48 rows (the retired design oscillated between 17 and 41). A single oversized row never empties the window — the newest row is always kept, because losing the message the user just sent hurts routing more than carrying one slightly over-budget row.

`anchor_seq` lives in ChatSessionManager memory; after a Runtime restart there is no persisted anchor, so the window is re-anchored to the newest page (one acceptable miss). Because a token budget cannot be converted to a row count up front, each turn asks for the Gateway's full page (50 rows) and the token budget decides how much is actually projected; the Gateway's own page byte budget still backstops it.

### 4.5 Excluding the current message

The Gateway persists before delivery, so the current user message is already at the end of chat history. Block B must exclude it to avoid duplication after merging with Block C (the same lesson as ADR-060 §5.5):

- group @: match by `in_reply_to` (the shared `user_message` row id);
- 1:1: match by the envelope `message_id`.

If matching fails (e.g. a pagination boundary), keep the history as-is — prefer one duplicate over a dropped message.

## 5. Block C: Dynamic Block at the Tail

### 5.1 Contents

| Field | Example | Notes |
|---|---|---|
| `now` | `2026-10-21T14:03:00+08:00` | current time (appears only here) |
| `speaker` | `alice` | sender of the current message (required in groups) |
| `surface` | `group` / `dm` | scenario |
| `draft` | `model=claude-sonnet, workspace=ws-1` | envelope `session_config_json`, empty if absent |
| `candidates` | see §5.2 | at most 10 |
| `task` | `project=proj, task=T-12` | only for PM task follow-ups |
| `attachments` | `report.pdf (application/pdf, 12KB), shot.png (image/png, 340KB)` | this turn's attachment metadata; the line is **identical** to the history projection in §4.1, produced by the same render function |

The attachment line appears only when the turn actually carried files, and always sits right after `[user message]`. It is **byte-for-byte** the line Block B paints for the same message once it becomes history — the turn being routed and the same turn viewed as history must look alike, otherwise the router quotes an old screenshot while being blind to the one just attached.

### 5.2 Candidate list format

```
[candidates]
S1  working   2m    chat   Fix login redirect
S2  idle      3h    task   Review ADR-098
S3  closed    2d    chat   Refactor auth middleware
```

Columns: alias, status, last activity (relative time allowed only here), source (chat/task), title. No session ids, owners, or models — fewer tokens and less leakage; the router may only use an alias in `exec_session_route_confirm` or the read-only `exec_session_read_round`; it cannot deliver through one.

Ordering: `last_active_at` descending. The order is stable (ties broken by title) so the same candidate set renders identically every turn. (The former `current` marker column was retired with ADR-106 P5 — candidates sort purely by recency, and the kernel prompt no longer teaches the column.)

### 5.3 Merge with the current message

Block C and the current message are merged into the final user message:

```
[runtime context]
surface: group
speaker: alice
now: 2026-10-21T14:03:00+08:00
draft: (none)
[candidates]
S1  working   2m    chat   Fix login redirect
S2  idle      3h    task   Review ADR-098

[user message]
Continuing the login redirect issue, and please check the review comments on ADR-098
[attachments] login-error.png (image/png, 182KB)
```

An attachment-only turn (empty or whitespace-only `text`, at least one upload **or** reference) is **not** an empty message: the `[user message]` slot carries the fixed placeholder `(no text — the message is its attachments)` followed by the attachment line. An empty body reads as "the human said nothing" and biases the model away from routing; the fixed placeholder says they sent something and simply did not type. The placeholder is byte-fixed (decision reproducibility) and shares one predicate with the decision log's `attachment_only` (`context::is_attachment_only`), so "the log says attachment-only while the prompt rendered text" cannot happen. Whether a turn carries content at all has that same single owner (`context::turn_has_content`): the routing gate in `chat_turn_text` asks it and Block C asks it, so a turn can no longer pass the gate on one list and render as blank on the other.

The benefit: the final message carries the whole "this turn" view, while the system and history before it stay byte-stable.

## 6. Request Parameters and Caching

### 6.1 cache_control breakpoints

| Provider | Mechanism | Breakpoint |
|---|---|---|
| Anthropic | explicit `cache_control: {type: "ephemeral"}` | the Block A system message, and the last Block B message |
| OpenAI / Azure | automatic prefix cache | no marker; relies on byte stability |
| DeepSeek / other OpenAI-compatible | automatic prefix cache (if supported) | same |
| Ollama | none | ignored |

The `ChatMessage.cache_control` field already exists (ADR-060); only the flagging is new. Block C and the current message are not breakpoints.

### 6.2 Fixed request parameters

Byte-identical across turns:

- `model` / `provider` (from the `chat_router` config, independent of messages);
- `temperature` (default 0), `max_tokens` (default 8,192 as `chat_router.max_output_tokens`, clamped 1024-32768, settable in the config file and deliberately off the UI wire). The ceiling has to fit an information round's think + tool arguments + final text **and** an `exec_session_create` brief. The old 2,048 did not fit the latter: the truncated response carried an incomplete tool-call JSON, `act_call()` found no act, and the whole turn degraded to a chat sentence — the user saw a bot message and no execution session was created. `finish_reason == "length"` (Anthropic's `max_tokens`, normalised to `length` by the provider layer) is now checked explicitly and degrades as a truncation rather than being read as a decision, so it no longer masquerades as `reply` / `empty reply` in the decision log;
- `tools`: `exec_session_create` + `exec_session_route_confirm` plus the read-only information tools the bot has enabled (`memory_recall`, GET-only `http_request`) plus the always-present read-only `exec_session_read_round` at the tail, serialised from fixed literals in fixed field order — byte-stable for a given (binary version, enablement set). The act names the prompt teaches and the set advertised here are pinned to each other by a unit test (`tool.rs::the_prompt_teaches_exactly_the_tools_the_wire_offers`); drifting once was enough;
- `tool_choice`: `auto`, never varying;
- the `assistant(tool_calls)` / `tool` messages an information round produces live only inside that turn's request — never written back to chat history, never entering Block B.

### 6.3 Minimum cacheable length

Some providers require a minimum prefix length to cache (typically 1024 tokens). Block A is usually 1–2KB; A+B passes the threshold after a few turns. Do not pad content for this; report hit rate against the cacheable prefix.

### 6.4 prefix_hash

Hash `Block A bytes + tools schema bytes + Block B bytes` (e.g. first 8 bytes of SHA-256) and record it in the decision log. Uses:

- verify the prefix is unchanged in steady state;
- identify which change (prompt, trim, projection format) invalidated the cache.

## 7. Observability

Each `chat-router-decisions.jsonl` line adds:

```json
{
  "prefix_hash": "9f2c1a7b",
  "anchor_seq": 42,
  "history_len": 18,
  "attachments": 1,
  "attachment_only": false,
  "prompt_tokens": 3120,
  "cache_read_tokens": 2816,
  "cache_write_tokens": 0,
  "hit_rate": 0.90
}
```

`attachments` is a **count** of this turn's files; `attachment_only` marks the placeholder branch of §5.3. Neither records filenames, mime or size — the decision log is routing metadata, not message content (ADR-096). They exist for observability: before them, a turn carrying a file and the same text carrying nothing produced identical log lines, which is why the router's blindness to attachments stayed invisible. Older lines read as `attachments: 0` / `attachment_only: false`, so the format stays backward compatible.

Acceptance targets (v1):

| Metric | Target |
|---|---|
| Share of steady-state turns with an unchanged `prefix_hash` | ≥ 90% (100% for turns without a trim) |
| OpenAI steady-state `cache_read / prompt_tokens` | ≥ 70% |
| Anthropic steady-state `cache_read / (input + cache_read + cache_write)` | ≥ 60% |
| Batch rebuild frequency | at most once per `slack + retain` turns |

Metrics are observational only and never change routing behaviour.

## 8. Failure and Fallback

| Scenario | Handling |
|---|---|
| chat history read fails | this turn uses Block A + Block C only; the prompt notes history is unavailable; fall back to the legacy router |
| current message matching fails | do not delete history; allow one duplicate |
| provider has no cache | behaviour unchanged, only extra token cost |
| `chat.md` too long/unreadable | truncate on a UTF-8 boundary when too long; log a WARN and fall back to the built-in default prompt when unreadable |
| Block A assembly fails | use the built-in base + display_name so the turn stays available |

## 9. Test Plan

- **Projection determinism**: two projections are byte-equal; card text is fixed; truncation preserves UTF-8; attachment metadata format is fixed.
- **Prefix stability**: with the window not exceeded, `prefix_hash` is unchanged for N consecutive turns; trims happen only at the threshold; `anchor_seq` moves in batches.
- **Block isolation**: Block A has no dynamic content; Block C has no history; the current message appears exactly once.
- **Cache markers**: after Anthropic serialisation, `cache_control` appears only at the intended positions; OpenAI requests do not carry it.
- **Prompt layering**: any non-blank `chat.md` replaces the whole built-in chat prompt; absent, the built-in default (kernel + manifest persona + scenario) is used; `chat.md` never enters the execute prompt.
- **Regression**: routing results after a trim equal those without a trim (fixed MockProvider output).
- **Capability self-knowledge**: `## Capabilities` is byte-stable for a given capability set (independent of input order); its single door is taken from the `EXEC_SESSION_CREATE_TOOL` constant; `declared but not installed` is a set difference; an empty capability set returns `None` (a bare package's Block A is byte-identical); it survives a `chat.md` override and still precedes `## Identity`; each group over its cap renders `(+N more)` and one oversized name cannot break the budget.

## 10. Relationship to Other Documents

| Document | Relationship |
|---|---|
| ADR-060 | Extends the Block A/B principle to the chat layer and adds Block C |
| ADR-063 | `chat.md` is a new package-level override, excluded from the execute prompt symmetrically |
| ADR-066 | Reuses cache-token accounting and hit-rate semantics |
| ADR-096 | Candidates and history are read through bounded reads, never JSONL bodies |
| Design 27 | Message vocabulary and write-back channels are unchanged; this design only decides what enters the model |

## 11. Revision (2026-11-04): the act family rename, `exec_session_read_round`, and the hard caching constraint

**The act family rename.** The router's two acts move from the historical nicknames `new_task` / `propose_existing` to `exec_session_create` / `exec_session_propose_continue`, in one family with the read-only tool: the names describe the object operated on (an execution session), not the model's subjective judgement ("is this a new task"). The old names join `RETIRED_ACT_NAMES`' drift guard, and the kernel prompt and the wire tool/parameter names stay pinned to each other by the existing unit tests; `allow_new_task` is the confirmation card's wire-protocol field and is not part of this rename. The rename and the literal changes cost one provider prefix-cache miss — expected, and stable from then on.

**The new read-only act: `exec_session_read_round`.** Answering "how did that task turn out" previously had no legitimate information source: the `execution_round` reference row carries no body (D1), Block B does not project round content either (D4's write-time derivation serves the execution side), and the safety tail forbids claiming what an execution session did — together they left the model only a refusal. The new tool rides the same info-tool loop (under the same per-turn model-call timeout budget): `target` takes a candidate alias from this turn's alias table (the permission-filtered set — no new authorization surface), `rounds` clamps to 1–3; the implementation reuses the D4 round projection read in-process (sidecar fold + two bounded row reads + the attachment-window endorsement), disk-only so Closed sessions read fine; the answer body is cut at 2KB, the question summary at 512B, and the whole result passes `truncate_info_result`'s 8KB ceiling. Every failure (bad alias, unreadable, moved coordinates) is an explicit hole in the tool_result text — never a whole-turn degrade. There is no `exec_session_send_msg`: addressing stays with the human, keeping ADR-106 D6's silent-delivery ban. The safety tail relaxes accordingly to "you may report only what `exec_session_read_round` returned this turn; never claim what an execution session is doing or will do".

**The hard caching constraint** (so the presentation change is never misread as a context reshuffle): sinking a block's anchor to its newest row happens in the presentation layer only; Block B's seq-deterministic projection is untouched, and the transcript's visual order was never the function that produces the model's order. Execution-session information may enter the router's context through exactly two doors: the Block C dynamic region (rebuilt every turn, outside the cached prefix), or Block B's seq-deterministic projection. Visual re-layout of execution blocks — including the presentation-contract fold fork by `opened_new` (see ADR-106's revision) — never feeds back into the projection order. The `execution_round` reference rows themselves are not projected into Block B for now: "knowing a round was dispatched and how it ended" is covered by `exec_session_read_round`, at no cost of prefix stability.

**Reference-material assembly (folded in by revision 2026-11-04 · reference redrawing)**. A turn carrying `@session` references reads its material through the single reader `pinned_chat_refs` (the pinned quadruple `{agent_instance_id, session_id, round_id, terminal}` from `params.chat_refs`) — the level-3 suppression check, the Block C segment and the delivered `referenced_round` parts all go through this one reader, so "did this turn quote material?" has exactly one answer. Rendering has **one producer**, `render_pinned_rounds`: each ref reuses the same lines `read_round_result` paints for `exec_session_read_round` (question / answer / card, keeping the per-field clamps — answer 2KB, question 512B), prefixed with the source coordinates and the non-terminal mark (`(was still running)`); it is disk-only (`fold_or_rebuild` + `project`), so a `Closed` session is still readable, and every failure shape is an explicit hole, never a swallowed ref. The segment budget is `REFS_TOTAL_MAX_BYTES = 8 KiB`: five full-size references would out-shout the human's own message, so refs past the budget collapse into one line `dropped: reference budget exhausted` and stop — the reader learns the material was cut, it never learns it silently vanished. The assembled bodies enter **both** places: Block C's dynamic `[referenced rounds]` segment (rebuilt every turn, never in the cached prefix, per §1's stable-prefix principle), and — when the turn is dispatched — the execution side's `referenced_round` reference parts verbatim (ADR-107, `params.context_refs` → the `context_ref` system row). The same bytes, so what the router was shown and what the execution session receives cannot drift. The level-3 continuation branch does not fire for a refs-carrying turn (a reference is already explicit material, so the model is not left to guess the target).

## 12. Revision (2026-11-11): the continuation confirmation becomes a tool — `exec_session_route_confirm`

**The defect shape.** After the human clicks "new task" on a confirmation card, the next router turn runs with `continuation_refused=true` and no candidates; the model (measured: MiniMax-M3) produced no act at all on that turn and answered with plain prose. The runner's no-act branch published the `agent_message` row as usual — leaving the card and the reply side by side: the card closes only when an execution round attaches back to the row it asked about (`question_answered`, `chat_view.rs`), and prose is not a round, so the card stayed "pending" forever. This breaks D6's either/or contract — route (card closes) or reply (no card), never both. A context hint ("plain text is not a legal answer this turn") does not bind the model tightly enough.

**Decision 1: the confirmation is a tool, and the click answers the model.** `exec_session_propose_continue(target, why)` is renamed to `exec_session_route_confirm(target, why)` (the old name joins `RETIRED_ACT_NAMES`). Calling it parks the turn: the card row is written (same shape — `system_notice` with `notice_type: "confirm_continue"`), an oneshot responder is registered in the `ChatSessionManager` card registry, and the turn waits up to 120 s. Three endings:

- **continue**: the registry receives "continue S_x" — alias→session_id is data the runtime already knows, so the message is delivered straight to the target session and the model is **not called again** (every extra round-trip is another chance to not comply);
- **new task**: the refusal comes back as a tool result, and the model is expected to call `exec_session_create(background)` so the new session still gets its brief; if it still does not, the turn degrades to the deterministic new-session route — the `background` may be lost, the human's message never is;
- **timeout / cancel**: the card is dropped from the registry and the turn falls back to the existing ladder (the slow path); later clicks are handled as ordinary addressing.

Parking occupies the chat's drain task (the per-chat serial invariant already runs one turn at a time), capped by the 120 s timeout; after a timeout the slow path keeps the human unblocked.

**Decision 2: clicks are claimed before the ladder.** The inbound loop (`gateway_loop.rs::route_intent_inbound`) consults `ChatSessionManager::claim_card_answer` before queueing: if the envelope's `chat_row_id` + `source_chat_session_id` match a live card, the oneshot wakes the parked turn and the envelope is dropped (no ladder, no double delivery); otherwise the existing ladder runs unchanged. The frontend is untouched: card row shape, the re-delivery transport (`forceNew` / `targetSession`), the `question_answered` projection, and the wire field `allow_new_task` all stay as they are.

**Decision 3: the hard interception is defense in depth.** When `continuation_refused=true` and the model produces no act: one feedback message is injected and the turn retries once; a second no-act degrades — and never writes an `agent_message` row. It guards the residual paths of the tool design (timeout, process restart, stale cards); it complements the tool, it does not replace it.

**Observability.** The decision log (`chat-router-decisions.jsonl`) gains two optional columns: `confirm_wait_ms` (how long the turn parked) and `confirm_result` (`continue` / `new_task` / `timeout`). An `act` value of `exec_session_route_confirm:S_x` means this turn wrote a card.

## 13. Revision (2026-11-23): `## Capabilities` — the bot's capability face enters Block A

**Defect shape.** Asked "can you do X" in a chat, the router answered "I can't" — while X was exactly what the execution sessions are good at: the MCP server was there, just not in the router's hands. Three things compounded: the router's wire tools are the acts plus two read-only tools; the kernel `CHAT_ROUTER_BASE_PROMPT` states that those four acts are all its tools, and classifies "questions about yourself" as answerable without routing; and the safety tail forbids promising outcomes. The bot's real capability face (`[[mcp_servers]]`, `core.all_tools`, the skill registry) never reached the router's context, so "I can't" was the only self-consistent answer.

**Decision: the inventory goes into Block A, and it must carry the only door.** An inventory alone creates the second confusion — knowing `shell` is there but not how to enable it — so rules and data are added together, rules first: not one listed capability is runnable by the router; exactly one door leads from a capability to action, `exec_session_create`; there is no switch in front of it (the SessionToolLayer's B layer can only subtract, and `session_config` is not an enable button). The `declared but not installed` difference is computed in code. The section is appended at the same point as `## Identity` (after the tail), so a `chat.md` override cannot delete it.

**Rejected alternatives.** (1) A prompt-only "never say you can't" prohibition: it lies about capabilities the bot genuinely lacks. (2) A new read-only `agent_capabilities` tool: it costs one extra model call per turn, and the refusal happens precisely when the model does not think it needs to call anything — kept as the upgrade path, triggered when the inventory gets truncated to `(+N more)`.

**Boundaries left untouched.** The kernel (2 432 B budget, §3.2), the wire tool set, the safety tail and ADR-099 D6's structural boundary are all unchanged: this revision only writes already-existing capability facts into the context, and the router still holds no execution tool.
