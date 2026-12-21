# ADR-135: In-Package Subagents — One Primary with Many Secondary, Reusing the Agent Definition, the Runtime and the Intent Contract

**Status**: Proposed (2026-12-17)
**Date**: 2026-12-17
**Decider**: admin
**Prerequisites**:
- [ADR-073](./ADR-073-agent-instance-identity-decomposition.md) (three-layer identity: `agent_id` / `instance_id`; registries keyed by `AgentInstanceId`)
- [ADR-104](./ADR-104-agent-manifest-declaration-surface.md) (manifest declaration surface: a capability is an **external contract**, addressed by other Agents through intent)
- [ADR-124](./ADR-124-instance-writable-layer-and-self-evolve.md) (package content is a read-only deliverable; `{work_dir}` is the instance writable layer)
- [ADR-009](./ADR-009-gateway-workspace-isolation.md) (Gateway boundary — never reads `install_path` directly)
- [ADR-111](./ADR-111-one-agent-one-name-one-file.md) (a name has exactly one writer)
- [ADR-133](./ADR-133-runtime-gateway-layering-align-node.md) (Runtime layering)
- [ADR-106](./ADR-106-chat-execution-reference-projection.md) (Chat projects execution rounds; card writes land on the exec session / `answerable_by`)
- [ADR-049](./ADR-049-session-status-substates.md) (live `session_state` vocabulary)
- [ADR-044](./ADR-044-cancellation-token.md) (request-scoped `CancelHandle`; Stop cancels the current turn only)
- Design 27 (Intent is a messaging mechanism, **not** a task state machine)

**Supersedes (partly)**: D18 supersedes [ADR-099](./ADR-099-chat-session-llm-router.md)'s "seed on create only, never apply on reuse" rule, for **in-process subagent child sessions only**. A child session is driven by the parent's dispatches, so the parent exec session's workspace / model / provider / account / reasoning_effort is its normal input and is re-applied on every dispatch; the child-owned fields (`temperature` / `context_window` / `shell_approval_threshold`) are still seeded only while the child session has no override.

## 1. Problem

A Bot that wants several specialisms has two options today, and neither is good:

1. **One manifest carrying every specialism**: tool permissions all-or-nothing (shell/fs granted wholesale), the system prompt diluted by unrelated skills, the context window occupied by one subtask's intermediate output.
2. **Let the user install N Bots by hand and coordinate them with cross-instance intent**: each needs an install, an `instance_id`, a Runtime process, an MQTT identity and a permission gate. The user becomes the orchestrator and has to authorize every Bot.

Three existing facts show that a subagent can be built by assembly alone:

- `AgentCore` (`core/acowork-runtime/src/middleware/domain/agent/agent_core.rs:76`) is a capability bundle built from a manifest, a package directory and a provider (config / manifest / tools / skills / prompt). It is **not** a transport surface and binds to neither HTTP nor MQTT.
- A Bot package (`bots/<name>-bot/`) is `manifest.toml` + `prompts/` + `skills/` + `assets/` — the single agent-definition shape.
- The intent contract (`core/acowork-runtime/src/middleware/domain/agent/inbound.rs:90`, `IntentEnvelope`: `from` / `action` / `params` / `message_id` / `conversation_id` / `in_reply_to`) already expresses "a message between sessions".

But today's intent **transport** only goes through the Gateway: the target must be a registered instance (an `instance_id`), both sides must pass the `intent:send` / `intent:receive` gate (`core/acowork-gateway/src/middleware/domain/intent/gate.rs:43`), and a successful delivery is not an answer (`core/acowork-runtime/src/middleware/domain/tools/builtin/intent_send.rs:21` — the reply arrives later as a new turn). Parent–child synchronous cooperation therefore cannot reuse the transport; it reuses the contract.

## 2. Decisions

| # | Decision point | Conclusion |
|---|---|---|
| D1 | Shape | One primary, many secondary: a Bot package may carry 0..N subagents. A subagent definition is a **complete agent directory**, isomorphic to a standalone Bot package — copying a whole package into `subagents/` makes it a subagent. No new format, no manifest dialect |
| D2 | Location (dual-source) | **Two definition roots**: predefined = `{package_dir}/subagents/<name>/` (install package, Merge / signed upgrade replaces wholesale); runtime-created = `{parent work_dir}/subagents/<name>/` (`self_evolve`, instance layer, same family as skills/mcp). Same name → **instance overrides package**. Directory name `<name>` is the address (`[a-z0-9_-]{1,32}`, case-folded). Nested `subagents/` inside a child definition is still ignored |
| D3 | Identity | A subagent has **no** `instance_id`: it registers with neither Gateway nor Node, never appears in `/api/agents`, holds no MQTT identity, opens no HTTP port, and its `triggers` are ignored. Its only address is `subagent:<name>`, valid inside the parent process. ADR-073's three-layer identity is **not** extended |
| D4 | Unit of runtime | Not "one more struct in a core array" but a **subagent host**: `AgentCore` + its own session space + its own `work_dir`. The host is an **in-process, transport-less** tenant: core, sessions, tools, loop — and **no** HTTP router, MQTT client, chat router or workspace watcher |
| D5 | Lifecycle | Startup scans package + instance `subagents/*/manifest.toml` into a capability registry (**no** core; MCP may lazy-start on first host build from the child's config); the host is built on first dispatch; idle reclaim is **D13** |
| D6 | Nesting depth / intent plane | **Fixed at 1.** Child hosts **do not register** `intent_send` / `subagent_send` (specialists do not orchestrate and do not intent-talk to other primary agents); only the primary may use Gateway `intent_send` and (when enabled) `subagent_send`. A `subagents/` directory inside a subagent directory is ignored (not an error) |
| D7 | Communication | **Two tools, two transports**: `intent_send` = Gateway A2A (`target` = instance UUID; `attachments` / `session_config` / `conversation_id`, etc.); `subagent_send` = in-process sync (only when `[subagents] enabled`; `target` = specialist name; reply in the same tool result). Gateway inbound still reuses `deliver_intent_turn` (`core/acowork-runtime/src/middleware/domain/dispatch/inbound_dispatch.rs:1200`). Desktop may still display `subagent_send` as `intent_send` to the user |
| D8 | Synchrony | In-process is **synchronous**: the tool call waits for the subagent's turn to finish and returns its last reply as the tool result (default timeout 600s, hard cap; timeout = explicit failed, never an empty result). The Gateway path keeps "delivery confirmed ≠ answered". The tool result must say `delivery: in-process \| gateway` so the primary model can tell them apart |
| D9 | Permissions / work_dir | Effective permissions = child manifest ∩ parent manifest. Unified `work_dir` = `{parent work_dir}/subagents/<name>/workspace/` (whether the definition came from package or instance); its `config/` mirrors the primary layout (`agent_tools.json` / `agent_mcp.json` / `agent_mcp_tools.json` / `agent_config.json`) |
| D10 | Capability registration | At startup each subagent's `manifest.capabilities` (`core/acowork-core/src/manifest.rs:1330`: `description` / `skills` / `input_schema` / `output_schema`) is projected into a "available subagents" block of the primary agent's system prompt and into the `subagent_send` tool description. Before dispatch, `params` is validated against `input_schema` — closing a gap that exists today (`manifest.capabilities` is only parsed and self-validated; nothing consumes it at runtime). A subagent without capabilities is still addressable but marked `capabilities: []` |
| D11 | UI merge | Embedding specialists is a **build-time** Desktop action on the Create Agent wizard (optional step after skills): it produces a **package** (`subagents/` + full primary draft), signed and published through the existing `dev/common/build-agent.sh`. No standalone bare-host merge dialog. No new runtime concept: the result is an ordinary Bot |
| D12 | Desktop runtime UX | A subagent execution session **does not** enter the primary Session tab; the parent exec transcript uses a **lightweight bubble** as the entry; opened child sessions appear on a **secondary capsule strip** bound to the current parent exec session; the child transcript is **read-only**; approval / question cards **pass through to the parent exec session**; the child turn lifecycle must complete (a reply or an explicit failed). Details in §2.1 |
| D13 | Host reclaim | In-process Runtime policy: keep D5 lazy build; drop core/MCP after idle (default `host_idle_secs=300`), keep `{work_dir}` and on-disk sessions; default `max_live_hosts=3` (LRU). Closing a capsule ≠ killing the host. Details §2.2 |
| D14 | Interrupt cascade | A parent-turn `UserStop` **cascades** to a running child turn (ADR-044 `CancelHandle`); child → parent never reverse-cascades; timeout shares the terminal shape with a different reason; Stop neither closes capsules nor kills the host. Details §2.3 |
| D15 | Config subset / Setup | A child is a config subset of the primary: tools / MCP / skills / session+model (own `agent_config.json`) are configurable. **No** memory module or memory tools; **no** `chat_history_read` (child sessions are not Chat-bound and have no Gateway participant identity); Setup UI hides memory / permission / schedule / chat session router when a child is selected. Permissions stay parent∩child manifest, not edited on the child Setup surface |
| D16 | self_evolve install | `self_evolve` may `install_subagent`: write `{parent work_dir}/subagents/<name>/` (definition, not under `workspace/`); refresh the registry so the instance overrides a same-named package definition. Same safety as skills (no path escape); never writes the package layer |
| D17 | Token / usage accounting | **Bot-wide totals** = primary + all in-process subagent hosts (shared `agent_total_*` counters; `GET …/token-stats` merges each `{work_dir}/subagents/*/workspace/…/private.sqlite`). Parent **session** cumulatives stay parent-only. Child has **no** MQTT usage identity (D3); capsule Session Status reads `GET …/subagents/{name}/sessions/{sid}/status`. When a secondary capsule is active, Bot Setup **Session Status** shows **that instance's** child session; when Setup targets a subagent type, Status lists **every instance** of that type under the current parent (still keyed by `sid`). **Agent Status** always shows the rolled-up bot totals; Tools/MCP config remains per-type `?subagent=<name>` (D15), not per session |
| D18 | Parent session workspace / model sync | Child `WorkspaceResolver` **merges** the parent's project workspace roots (keeps the child's own `__agent_home__` sandbox). On **every** in-process `subagent_send` dispatch, the child session re-applies the parent exec session's `workspace_id` / `model` / `provider` / `account` / `reasoning_effort`, and always mirrors shared `identity_context`. `temperature` / `context_window` / `shell_approval_threshold` are **seeded once** when the child session meta still has no override (child owns them afterward — Setup / agent_config must not be overwritten) |
| D19 | Atomic brief / size budget | **One dispatch = one single-goal task** (Cursor-style). The main lever is **brief and reply size**, not loop rounds: inbound `params` serialized **≤ 4 KiB** UTF-8 — over limit → explicit reject (primary must shorten or split into another `subagent_send`); outbound child reply (tool-result body before the envelope) **≤ 8 KiB** UTF-8 — over limit → truncate with `…[truncated N chars]`. `max_iterations` is **not** tightened by this decision |

**D10 injection budget**: at most 20 capabilities per subagent; `description` truncated; over budget marks `truncated: true` (in the spirit of ADR-124's `find` limit) — five subagents must not blow up the system prompt.

### 2.1 D12 details — parent bubble, secondary capsules, read-only and auth pass-through

Today's Session tab is fixed as: a **pinned Chat** + the **primary agent's execution session list** (`SessionTabBar` / `openSessionIds`). Putting child exec sessions on the same strip would collide with primary exec sessions and also violate D3 (a subagent has no instance identity and no session-list row).

| # | Surface | Decision |
|---|---|---|
| U1 | Parent transcript bubble | One primary `subagent:` dispatch lands as a **standalone bubble** in the **parent exec session** transcript. The bubble is a lightweight entry — **not** a full Chat `ChatExecutionBlock` (no round folding / in-block continue / deliverables row). It shows only: the subagent **instance display label** (`{name}-NN` by dispatch order under the parent, e.g. `reviewer-01`; addressing stays `subagent:<name>`), a summary of the **latest assistant message**, and the child session's **live status** (ADR-049 `session_state`: running / waiting_approval / idle / failed, …). Each dispatch owns a **distinct** child session; bubbles and capsules **MUST NOT** overwrite each other by type name alone |
| U2 | Click bubble | Opens that child exec session's read-only view and adds the child session to the secondary capsule strip of the current parent exec session (see U6) |
| U3 | Child transcript read-only | The user **MUST NOT** insert a `user_message` into a child exec session: no composer, no in-block continue, no `can_write` write path. Scroll and copy are fine. Intervention happens only on the parent surface (U4). The read-only page's `display` projection: when an agent-origin intent row in the child log carries no `metadata.intent`, it is rebuilt from the first-line envelope **only** on that child transcript read path (`recover_envelope_display` on `get_messages_for_log`), and the envelope's `from` **MUST** be an instance UUID; the primary transcript read path never enables it, so historical agent↔agent / PM rows in main chat render unchanged |
| U4 | Auth pass-through | Tool approvals / question cards on the child session are **not answered on the child surface**. Cards project onto the **parent exec session** (and, if the parent is bound to Chat, into the Chat block per ADR-106). The user approves / answers on the parent; the write uses the parent's initiator identity and is forwarded down into the child host. Shape matches "Chat → exec session" pass-through: the decision write path always sits on the **upper** exec surface that owns `answerable_by`; the child surface never becomes a write path |
| U5 | Session tab | **Unchanged**: still Chat + primary exec sessions. A child exec session **MUST NOT** enter `openSessionIds` / the primary strip / the history dropdown |
| U6 | Secondary capsule strip | A second row **below** `SessionTabBar`, shown only when the **active tab is a parent exec session** and that parent has opened child exec sessions. Capsules = opened child sessions under that parent (**keyed by `child_session_id`**, labeled `{name}-NN`): switchable, closable (closing a capsule closes the view, does not kill the host). Multiple dispatches of the same type → multiple capsules, never overwritten. **Bound to the current parent exec session**: switching to another primary exec tab rebinds (or hides) the strip; **MUST NOT** share one capsule strip across parent hosts |
| U7 | Complete lifecycle | A child turn MUST reach a terminal state with a reply that can be returned, or an explicit failed (timeout / denied / host error). The in-process intent contract applies: deliver + **wait for reply** (aligned with D8's synchronous tool result). A half-life of "delivered only, no answer" is not allowed |
| U8 | Attention | While the child awaits authorization, the parent bubble and the matching capsule use the existing attention dot (ADR-049); the capsule may stay highlighted until the parent answers, then return to the summary state |

**Rejected presentations**: promoting child exec sessions to first-class Session tabs; cloning the full Chat execution block for the parent bubble; sharing the secondary capsule strip across primary exec sessions.

### 2.2 D13 details — lazy host build and reclaim

Gateway per-agent `idle_timeout_secs` / auto-sleep was retired in Sept 2026. Host reclaim is an **in-process Runtime** policy and does not write back into the Gateway config surface.

| # | Point | Decision |
|---|---|---|
| R1 | Lazy build | Keep D5: startup only parses manifests; build the host on the first `subagent:` dispatch |
| R2 | What reclaim drops | Drop core / MCP / hot session tasks; **keep** `{parent work_dir}/subagents/<name>/` (instance definition + `workspace/` sessions). A later dispatch rebuilds the host and can reopen existing sessions |
| R3 | Idle condition | No running turn **and** no open secondary-capsule reference **and** time since last turn end ≥ `host_idle_secs` (default **300**) → reclaimable |
| R4 | Live cap | At most **`max_live_hosts` (default 3)** live hosts; over the cap, reclaim idle hosts by LRU; if all are busy, wait for the next idle |
| R5 | Closing a capsule | Closes the view only — **does not** reclaim or kill the host (same as D12 U6) |
| R6 | Config | Primary manifest `[subagents]`: `host_idle_secs`, `max_live_hosts` (defaults 300 / 3) |
| R7 | P0 calibration | Measure idle Runtime RSS (A), ΔRSS of a minimal lazy host (B), ΔRSS after one turn (C). Mechanism shape is fixed; tighten the default cap only if B is abnormally large, or relax `max_live_hosts` if B is tiny. **P0 measured (2026-12-18, this machine)**: A ≈ 25–57 MiB WorkingSet (many Runtimes co-resident; quiet individuals ≈ 25–30 MiB); scan+parse of 8 child manifests ≈ 1.6 MiB process Δ (`p0_scan_rss_calibration`, **not** host construction). Full host B/C wait on the slim `AgentCore` path (P2). Tool: `dev/common/adr135-p0-memory.ps1` |

### 2.3 D14 details — parent interrupt cascades to the child turn

Stop is a request-scoped `CancelHandle` (ADR-044): it cancels the current turn, not the session. While the parent blocks inside `subagent_send` waiting for the child reply, the cascade contract must be explicit.

```
User Stops the parent exec session's current turn
  → parent CancelHandle (UserStop)
  → if the current tool is an in-process subagent dispatch and the child host has a running turn
      → issue the same UserStop on the child session
      → child turn ends aborted/failed
      → parent tool result = failed(reason=parent_interrupted), delivery: in-process
  → parent turn finishes on the existing Stop path (aborted)
```

| # | Rule | Decision |
|---|---|---|
| C1 | Who may cascade | **Only** `CancellationReason::UserStop` (and the equivalent UI Stop). Parent-side compaction cancel and debug Pause **do not** cascade |
| C2 | Child → parent | **No** reverse cascade. Child failure/timeout only affects the tool result; it does not Stop the parent |
| C3 | Timeout | When the D8 deadline (default 600s) hits → Stop the child first, then give the parent `failed(timeout)`; same terminal shape as UserStop, different reason |
| C4 | Stop while awaiting auth | Child cards already projected on the parent: parent Stop → cancel the child wait and supersede unanswered cards; parent bubble marks failed |
| C5 | Capsules / host | Stop **does not** close capsules or kill the host; it only ends the current child turn; the read-only transcript may keep the aborted scene |
| C6 | Race | If the child has already replied and the parent tool future has not resumed when Stop arrives → **keep the completed reply** (do not rewrite it to interrupted) |

**Rejected**: stop only the parent while the child keeps running; Stop parent = kill the child host; child Stop killing the parent.


## 3. Invariants (MUST / MUST NOT)

1. A subagent **MUST NOT** register with any Gateway or Node registry, and **MUST NOT** hold an `instance_id` or MQTT identity.
2. Subagent definitions **MUST** come from the package root `{package_dir}/subagents/<name>/` and/or the instance root `{parent work_dir}/subagents/<name>/`; same name **MUST** let the instance override the package (D2).
3. The parent **MUST NOT** gain, through a subagent, any permission beyond its own manifest (intersection, D9).
4. Depth **MUST** be fixed at 1; a child host **MUST NOT** register `intent_send` / `subagent_send` (only the primary may Gateway-intent to other primaries, or call `subagent_send` for in-package specialists).
5. A nested `subagents/` directory inside a child definition **MUST** be ignored.
6. Failures **MUST** be explicit: a manifest that fails to parse → that subagent is not registered, a startup log line, and a visible error row in the panel (**MUST NOT** be skipped silently); a dispatch timeout → failed.
7. A subagent's secret reads and outbound network **MUST** go through the parent's authorization chain (same vault, same confirmation).
8. A subagent's sessions **MUST** be separate from the parent's session space: not in the parent's session list, not in its chat sessions, and **not** in the Desktop primary Session tab / `openSessionIds` (D12 U5).
9. Startup **MUST NOT** build a child core; MCP **MAY** lazy-start on first dispatch from the child's `agent_mcp.json`, and REGISTRY keys **MUST** carry the host name.
10. The user **MUST NOT** send a `user_message` to a child exec session; the child transcript is read-only to the user (D12 U3).
11. Tool approvals / question cards on a child session **MUST** be answered via the parent exec session (and optional Chat projection); the child surface **MUST NOT** expose a write path (D12 U4).
12. The secondary capsule strip **MUST** bind to the current parent exec session and **MUST NOT** display across parent hosts (D12 U6).
13. A child turn **MUST** end with a terminal reply or an explicit failed; an in-process dispatch **MUST NOT** finish as "delivery confirmed only" (D12 U7 / D8).
14. Host reclaim **MUST** follow D13 (in-process `host_idle_secs` / `max_live_hosts`); it **MUST NOT** depend on the retired Gateway `idle_timeout_secs`. Closing a capsule **MUST NOT** kill the host.
15. A parent-turn `UserStop` **MUST** cascade to a running child turn; the child **MUST NOT** reverse-cascade Stop to the parent; compaction / Pause **MUST NOT** cascade (D14).
16. A child host **MUST NOT** register memory tools, attach the memory panel, or register `chat_history_read`; memory and Chat history **MUST** belong only to the primary (D15 / D12).
17. Child `work_dir` **MUST** be `{parent work_dir}/subagents/<name>/workspace/` (D9).
18. `self_evolve install_subagent` **MUST** write only the instance definition directory and **MUST NOT** mutate the package layer (D16).
19. Bot-wide token totals **MUST** include in-process subagent LLM usage; parent session totals **MUST NOT** absorb child session tokens; child usage **MUST NOT** require a child MQTT identity (D17).
20. On each in-process subagent dispatch the child session **MUST** mirror the parent exec session's workspace / model / provider / account / reasoning_effort and shared `identity_context`; the child resolver **MUST** include the parent's project workspace roots; `temperature` / `context_window` / `shell_approval_threshold` **MUST** be seeded only when the child session has no override (D18).

## 4. Topology

```mermaid
flowchart LR
  U["User / Chat"] --> P["Primary agent Runtime"]
  P -->|"intent_send other instance"| G["Gateway intent routing"]
  P -->|"subagent_send researcher"| R["In-process routing"]
  R --> S1["Host researcher"]
  S1 --> WD["parent_work_dir/subagents/researcher/workspace/"]
  S1 -.->|"no intent_send / no subagent_send / no memory"| X["cannot orchestrate"]
  PKG["package_dir/subagents/researcher/"] --> Scan["Registry: instance overrides package"]
  INST["parent_work_dir/subagents/researcher/ definition"] --> Scan
  Scan --> S1
```

## 5. Contracts and landing points

| Surface | Landing point | Note |
|---|---|---|
| Package definition | `{package_dir}/subagents/<name>/` | Predefined; Merge / signed upgrade replaces wholesale |
| Instance definition | `{parent work_dir}/subagents/<name>/` | `self_evolve install_subagent`; same name overrides package |
| Child work_dir | `{parent work_dir}/subagents/<name>/workspace/` | Unified; `config/` mirrors primary (D9/D15) |
| Loading | `subagents.rs` + `agent_init.rs` | Dual-root scan; instance overrides package; `origin: package \| instance` |
| Core construction | `SubagentHostManager::ensure_host` | Child manifest + child workspace + parent provider; no intent_send / subagent_send / memory |
| Session space | `SubagentHost { core, sessions, work_dir }` | One `SessionManager` per host |
| Dispatch | `subagent_send.rs` | specialist name → in-process sync |
| Panel | `GET /agents/{id}/subagents` | Includes `origin`; Setup may R/W child `workspace/config` by name |
| Setup UI | Desktop Agent Setup | Top Primary/subagent dropdown; child hides memory/permission/schedule/chatRouter (D15) |
| self_evolve | `self_evolve.rs` | `install_subagent` → instance definition (D16) |
| Merge entry | `apps/acowork-desktop` Create wizard (specialists step) | Still produces a package only |
| Parent bubble | Parent exec transcript (Desktop) | Lightweight bubble: subagent name + latest assistant summary + `session_state`; click opens the read-only child view (D12 U1/U2) |
| Secondary capsule strip | Below `SessionTabBar` (Desktop) | Only opened child sessions under the current parent exec session; switchable/closable; not in `openSessionIds` (D12 U5/U6) |
| Read-only child view | Desktop (reuse transcript rendering, no composer) | No user insert; approval cards are not answered here (D12 U3/U4) |
| Auth pass-through | Runtime → parent exec session write path (aligned with ADR-106) | Child cards project to the parent; `answerable_by` remains the parent initiator; writes forward into the child host (D12 U4) |
| Host reclaim | Runtime `SubagentHost` lifecycle | `host_idle_secs` / `max_live_hosts`; drop core/MCP, keep work_dir (D13) |
| Interrupt cascade | Parent `CancelHandle` → child session UserStop | Aligned with ADR-044; tool result `parent_interrupted` / `timeout` (D14) |

**Process-global state that must be bucketed per host (explicit debt list)**:

| Structure | Location | Disposition |
|---|---|---|
| `SharedAgentCore` single slot | `middleware/domain/agent/level_config.rs:39` | Stays single (the parent's); subagent cores do not go here |
| MCP ensure / status REGISTRY (keyed by name) | `middleware/domain/tools/mcp/mcp_ensure.rs:73`, `mcp_status.rs:94` | Not touched while subagent hosts are lazy; once a subagent enables MCP, the key must carry the host name |
| `LOG_INDEXES` | `middleware/domain/conversation/mod.rs:1303` | Already keyed by `PathBuf` → bucketed by host for free, unchanged |
| `SESSION_META_STORES` / `SESSION_SQLITE_STORES` | same file `:4203` / `:4216` | Same, unchanged |
| `NODE` identity notifier | `service/instance_identity.rs:282` | Subagents never reach it (no identity), unchanged |
| MQTT client topics (`client.rs:1017`) | `adapter/mqtt/client.rs` | Parent-exclusive; a subagent **must not** receive an MQTT handle |

## 6. Rejected

| Alternative | Why rejected |
|---|---|
| A separate Runtime process per subagent + synchronous intent | Zero refactoring, but N processes each carrying the HTTP/MQTT/provider stack resident; a subagent would need an `instance_id`, an install, registration and a permission gate — in the user's eyes "a subagent" degenerates into "one more installed Bot" |
| Package-only definitions, no instance layer | Blocks `self_evolve` and the skills/mcp-family runtime create path; replaced by dual-source + instance-overrides-package (D2/D16) |
| Child work_dir = the definition directory itself | Breaks the primary's definition / workspace split; fixed as `…/subagents/<name>/workspace/` (D9) |
| A dedicated `spawn_subagent` tool with a task state machine | Directly contradicts Design 27's "intent is not a task state machine"; the primary agent would have to learn two mental models |
| Registering subagents as instances and routing through the Gateway | Extends three registries (the exact class of problem in ADR-073 §2.2) plus a mailbox and a permission gate, for parent–child pairs that never need cross-machine reachability |
| Turning `SessionManager` / the HTTP server multi-tenant | ~17k lines of hot-path refactoring whose only payoff is port and I/O reuse — and a subagent has no transport surface to reuse |
| Child exec sessions on the primary Session tab | Mixes with primary exec tabs, violates "no list identity" and D12 U5; users cannot tell hosts apart |
| Cloning the Chat execution block for the parent bubble | The Chat block carries round folding / in-block continue / deliverables; the child bubble only needs latest assistant + live status (D12 U1) |
| Sharing the secondary capsule strip across primary exec sessions | Auth pass-through and the open set both hang off the parent exec session; cross-parent display would mix hosts (D12 U6) |
| Reusing Gateway `idle_timeout_secs` to reclaim hosts | Auto-sleep is retired; reclaim must be an in-process Runtime policy (D13) |
| Stop only the parent / Stop parent kills host / child kills parent | Wasteful, too heavy, or kills the main dialogue; violates D14 |

## 7. Phasing and rollback

- **P0 (no production change)**: measure idle Runtime RSS and minimal-host ΔRSS (D13 R7 calibration; **does not** change mechanism shape); a read-only `subagents/` scan plus manifest parsing.
- **P1**: package format + loading + capability registration in the primary context (**visible only, not dispatchable**). Rollback = flip the switch off.
- **P2**: in-process dispatch (synchronous `intent_send`) + lazy host build/reclaim (D13) + interrupt cascade (D14) + permission intersection + per-host bucketing + complete lifecycle (D12 U7).
- **P3**: `GET /agents/{id}/subagents` + Desktop runtime UX (lightweight bubble + secondary capsule strip + read-only child view + auth pass-through, D12) + the Desktop merge entry (D11).
- **Switch**: primary manifest `[subagents] enabled` (default **false**); optional `host_idle_secs` / `max_live_hosts` (defaults 300 / 3). Rollback = flip `enabled` off: `subagents/` is ignored and behaviour equals today.
- **Upgrade**: package-layer `subagents/` is replaced wholesale; `{parent work_dir}/subagents/<name>/` (instance definition + `workspace/`) is kept; a same-named instance definition continues to override the new package (D2).

**Falsifiable acceptance**:

1. After loading a merged package, `/api/agents` gains no new entry (D3).
2. The primary context shows the "available subagents" block; one `subagent_send(target="x")` returns the subagent's reply inside the **same** tool call (D7/D8/D12 U7).
3. A subagent requesting a path the parent may not read → refused (D9).
4. A child host's tool table has neither `intent_send`, `subagent_send`, memory tools, nor `chat_history_read` (D6/D12/D15).
5. After a package upgrade the package definition is replaced; `workspace/` and instance definitions survive; same-named instance overrides package (D2).
6. A package with no dual-source `subagents/` shows zero change across the full regression suite.
7. A child exec session does not appear in the primary Session tab / `openSessionIds`; the secondary capsules rebind only with the current parent exec session (D12 U5/U6).
8. The parent bubble shows only the latest assistant summary + live status; the child view has no composer / no user insert (D12 U1/U3).
9. While the child awaits authorization, answering on the parent exec session (or Chat projection) forwards the decision; the child surface has no approve write path (D12 U4).
10. An idle host beyond `host_idle_secs` with no capsule reference is reclaimed and ΔRSS falls; a later dispatch rebuilds it (D13).
11. Stopping the parent while waiting on a child → child aborted + parent tool `failed(parent_interrupted)`; child failure does not Stop the parent; a Stop after the child has replied does not rewrite that reply (D14).
12. `self_evolve install_subagent` writing the instance layer yields catalog `origin=instance` and can override a same-named package definition (D16).
13. Child `work_dir` ends with `/subagents/<name>/workspace`; it can seed its own `agent_config.json` and kin (D9/D15).
14. Setup with a child selected hides memory / permission / schedule / chatRouter (D15).
15. `params` over 4 KiB → dispatch rejected; child reply over 8 KiB → tool result truncated with a marker (D19).

## 8. Closed open items

- **Resident memory**: mechanism is D13; P0 only calibrates the default numbers (R7), it does not change the shape.
- **Parent interrupt ↔ child turn**: settled as the D14 cascade contract.
- **Dual-source definitions / unified work_dir / instance overrides package**: settled as D2/D9/D15/D16.
