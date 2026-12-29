# ADR-135: In-Package Subagents — One Primary with Many Secondary, Reusing the Agent Definition, the Runtime and the Intent Contract

**Status**: Accepted (2026-12-17; implementation status checked 2026-12-27, see §9.11)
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

> **Revision (2026-12-23 · chat / execute normalisation)**: new **§9** — the bot's chat / execute surfaces become two agent definitions in the package (`role = chat | execute | worker`, D17–D21); the chat agent is **stateful**, stored per counterparty under `{parent work_dir}/subagents/chat/workspace/conversations/` (D22); the group log vs chat session boundary (D23); context **never LLM-summarised; fold tools then slide to ≤10%** (D24); the parent/child relation becomes one **delegation**, blocks retire, four isomorphic layers (D25/D26); **"`@` an execution session" retires** (D27); old data migrated by script (D28). **Retires** `chat_router/`'s stateless turn and ADR-106's round projection / blocks / doorbell / waiting rows; **amends** this ADR's D8 / D13 / D15 and §3's #5 / #16. **D30 is a boundary**: task dispatch in a project group is **out of scope** for this normalisation (task dispatch is not chat; the `PmTask` channel and the group notice row stay).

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
| D6 | Nesting depth / intent plane | **Fixed at 1.** Child hosts **do not register** `intent_send` (specialists do not orchestrate and do not intent-talk to other primary agents); only the primary agent may `intent_send` (including `subagent:` and Gateway instances). A `subagents/` directory inside a subagent directory is ignored (not an error) |
| D7 | Communication | **One tool, two transports**: the primary agent still sees only `intent_send`, with an unchanged parameter shape (`target` / `action` / `params` / `attachments` / `session_config` / `conversation_id`). A `target` starting with `subagent:` routes in-process; everything else takes today's Gateway path unchanged. Inbound reuses `deliver_intent_turn` (`core/acowork-runtime/src/middleware/domain/dispatch/inbound_dispatch.rs:1200`) rather than a second dispatch implementation |
| D8 | Synchrony | In-process is **synchronous**: the tool call waits for the subagent's turn to finish and returns its last reply as the tool result (default timeout 600s, hard cap; timeout = explicit failed, never an empty result). The Gateway path keeps "delivery confirmed ≠ answered". The tool result must say `delivery: in-process \| gateway` so the primary model can tell them apart |
| D9 | Permissions / work_dir | Effective permissions = child manifest ∩ parent manifest. Unified `work_dir` = `{parent work_dir}/subagents/<name>/workspace/` (whether the definition came from package or instance); its `config/` mirrors the primary layout (`agent_tools.json` / `agent_mcp.json` / `agent_mcp_tools.json` / `agent_config.json`) |
| D10 | Capability registration | At startup each subagent's `manifest.capabilities` (`core/acowork-core/src/manifest.rs:1330`: `description` / `skills` / `input_schema` / `output_schema`) is projected into a "available subagents" block of the primary agent's system prompt and into the `intent_send` tool description. Before dispatch, `params` is validated against `input_schema` — closing a gap that exists today (`manifest.capabilities` is only parsed and self-validated; nothing consumes it at runtime). A subagent without capabilities is still addressable but marked `capabilities: []` |
| D11 | UI merge | Embedding specialists is a **build-time** Desktop action on the Create Agent wizard (optional step after skills): it produces a **package** (`subagents/` + full primary draft), signed and published through the existing `dev/common/build-agent.sh`. No standalone bare-host merge dialog. No new runtime concept: the result is an ordinary Bot |
| D12 | Desktop runtime UX | A subagent execution session **does not** enter the primary Session tab; the parent exec transcript uses a **lightweight bubble** as the entry; opened child sessions appear on a **secondary capsule strip** bound to the current parent exec session; the child transcript is **read-only**; approval / question cards **pass through to the parent exec session**; the child turn lifecycle must complete (a reply or an explicit failed). Details in §2.1 |
| D13 | Host reclaim | In-process Runtime policy: keep D5 lazy build; drop core/MCP after idle (default `host_idle_secs=300`), keep `{work_dir}` and on-disk sessions; default `max_live_hosts=3` (LRU). Closing a capsule ≠ killing the host. Details §2.2 |
| D14 | Interrupt cascade | A parent-turn `UserStop` **cascades** to a running child turn (ADR-044 `CancelHandle`); child → parent never reverse-cascades; timeout shares the terminal shape with a different reason; Stop neither closes capsules nor kills the host. Details §2.3 |
| D15 | Config subset / Setup | A child is a config subset of the primary: tools / MCP / skills / session+model (own `agent_config.json`) are configurable. **No** memory module or memory tools; Setup UI hides memory / permission / schedule / chat session router when a child is selected. Permissions stay parent∩child manifest, not edited on the child Setup surface |
| D16 | self_evolve install | `self_evolve` may `install_subagent`: write `{parent work_dir}/subagents/<name>/` (definition, not under `workspace/`); refresh the registry so the instance overrides a same-named package definition. Same safety as skills (no path escape); never writes the package layer |

**D10 injection budget**: at most 20 capabilities per subagent; `description` truncated; over budget marks `truncated: true` (in the spirit of ADR-124's `find` limit) — five subagents must not blow up the system prompt.

### 2.1 D12 details — parent bubble, secondary capsules, read-only and auth pass-through

Today's Session tab is fixed as: a **pinned Chat** + the **primary agent's execution session list** (`SessionTabBar` / `openSessionIds`). Putting child exec sessions on the same strip would collide with primary exec sessions and also violate D3 (a subagent has no instance identity and no session-list row).

| # | Surface | Decision |
|---|---|---|
| U1 | Parent transcript bubble | One primary `subagent:` dispatch lands as a **standalone bubble** in the **parent exec session** transcript. The bubble is a lightweight entry — **not** a full Chat `ChatExecutionBlock` (no round folding / in-block continue / deliverables row). It shows only: the subagent name, a summary of the **latest assistant message**, and the child session's **live status** (ADR-049 `session_state`: running / waiting_approval / idle / failed, …) |
| U2 | Click bubble | Opens that child exec session's read-only view and adds the child session to the secondary capsule strip of the current parent exec session (see U6). **Group-chat exception (2026-12-29)**: a group's top strip = the pinned "Group Chat" tab plus one **writable** execution-session tab per member; clicking an execution-session capsule inside a group chat opens / fronts a tab in **that group's** strip and **no longer** `selectAgent`-jumps to the bot's own page (group tab state lives in `chatSessionStore.groupTabs` as `(agentId, sessionId)` pairs; the 1:1 rule "Chat → Execute goes to that agent's primary exec tab" is unchanged) |
| U3 | Child transcript read-only | The user **MUST NOT** insert a `user_message` into a child exec session: no composer, no in-block continue, no `can_write` write path. Scroll and copy are fine. Intervention happens only on the parent surface (U4) |
| U4 | Auth pass-through | Tool approvals / question cards on the child session are **not answered on the child surface**. Cards project onto the **parent exec session** (and, if the parent is bound to Chat, into the Chat block per ADR-106). The user approves / answers on the parent; the write uses the parent's initiator identity and is forwarded down into the child host. Shape matches "Chat → exec session" pass-through: the decision write path always sits on the **upper** exec surface that owns `answerable_by`; the child surface never becomes a write path |
| U5 | Session tab | **Unchanged**: still Chat + primary exec sessions. A child exec session **MUST NOT** enter `openSessionIds` / the primary strip / the history dropdown |
| U6 | Secondary capsule strip | A second row **below** `SessionTabBar`, shown only when the **active tab is a parent exec session** and that parent has opened child exec sessions. Capsules = opened child sessions under that parent: switchable, closable (closing a capsule closes the view, does not kill the host). **Bound to the current parent exec session**: switching to another primary exec tab rebinds (or hides) the strip; **MUST NOT** share one capsule strip across parent hosts |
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

Stop is a request-scoped `CancelHandle` (ADR-044): it cancels the current turn, not the session. While the parent blocks inside `intent_send(subagent:…)` waiting for the child reply, the cascade contract must be explicit.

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
4. Depth **MUST** be fixed at 1; a child host **MUST NOT** register `intent_send` (only the primary agent may intent-talk to other primary agents or in-package subagents).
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
16. A child host **MUST NOT** register memory tools or attach the memory panel; memory **MUST** belong only to the primary (D15).
17. Child `work_dir` **MUST** be `{parent work_dir}/subagents/<name>/workspace/` (D9).
18. `self_evolve install_subagent` **MUST** write only the instance definition directory and **MUST NOT** mutate the package layer (D16).

## 4. Topology

```mermaid
flowchart LR
  U["User / Chat"] --> P["Primary agent Runtime"]
  P -->|"intent_send other instance"| G["Gateway intent routing"]
  P -->|"intent_send subagent:researcher"| R["In-process routing"]
  R --> S1["Host researcher"]
  S1 --> WD["parent_work_dir/subagents/researcher/workspace/"]
  S1 -.->|"no intent_send / no memory"| X["cannot orchestrate"]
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
| Core construction | `SubagentHostManager::ensure_host` | Child manifest + child workspace + parent provider; no intent_send / memory |
| Session space | `SubagentHost { core, sessions, work_dir }` | One `SessionManager` per host |
| Dispatch | `intent_send.rs` | `subagent:` → in-process sync |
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
2. The primary context shows the "available subagents" block; one `intent_send(target="subagent:x")` returns the subagent's reply inside the **same** tool call (D7/D8/D12 U7).
3. A subagent requesting a path the parent may not read → refused (D9).
4. A child host's tool table has neither `intent_send` nor memory tools (D6/D15).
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

## 8. Closed open items

- **Resident memory**: mechanism is D13; P0 only calibrates the default numbers (R7), it does not change the shape.
- **Parent interrupt ↔ child turn**: settled as the D14 cascade contract.
- **Dual-source definitions / unified work_dir / instance overrides package**: settled as D2/D9/D15/D16.

---

## 9. Revision (2026-12-23 · chat / execute normalisation)

> **Superseding revision**: the bot's chat and execute surfaces move from "two session types hard-coded in Rust" to "two agent definitions inside the package" (chat = `subagents/chat/`, execute = the package-root primary), and the chat session moves back into Runtime conversation storage. **D1–D16 all remain in force** except the ones named here (D15); external ADR clauses superseded are listed in §9.10.

### 9.1 Why

Chat and execute are two parallel systems today; normalising them **deletes** rather than adds:

| Surface | chat today | execute today | After |
|---|---|---|---|
| Implementation | `chat_router/` (prompt / context / tool / decision / runner — **7718 lines** of dedicated code) | `AgentCore` + session loop | two agent definitions + **one loop**; the prompt leaves Rust for a `.md` in the package (D18) |
| State | **stateless**: every turn rebuilds a projection from the shared log (Block A/B/C + `anchor_seq`) | has a session | **chat agent has a session too**, stored per counterparty (D22) |
| Tools | `exec_session_create` / `exec_session_route_confirm` / `exec_session_read_round` — three private acts | generic tool table | dispatching = a plain `intent_send`; only read-only queries remain (D19/D27) |
| Model config | `chat_router_config` (a dedicated router model) | `default_model` | the chat agent's own `agent_config.json` (same read/write path) |
| Projection | ADR-106: `round_id` + round side table + `rounds_cache.rs` (543 lines, in `acowork-user`) + `GET /api/chat-blocks` + waiting rows + the `round_state` doorbell + pending re-reads | delegation bubble | **one delegation edge, four isomorphic layers** (D25/D26) |
| Presentation | `ChatExecutionBlock.tsx` (1244 lines: folding / action row / answer bubble under the block / in-block follow-up) | bubble + read-only view | the same pair of components (D25) |

In one sentence: **"chat is a stateless projection" is the single root cause** of the whole apparatus (blocks, doorbell, waiting rows, round side table). Make the chat session an ordinary stateful session that exists per counterparty and that apparatus loses its reason to exist.

### 9.2 Decisions (D17–D29)

| # | Decision point | Outcome |
|---|---|---|
| D17 | Three roles | Every agent definition carries a `role`: `chat` \| `execute` \| `worker` (default **worker**). `execute` is unique = the package-root primary (today's primary agent, unchanged); at most one `chat`; the rest are workers. The role is data, not a code branch |
| D18 | Where chat lives, and its default | The chat agent is the **reserved subagent name** `subagents/chat/` (`role = "chat"`; no ordinary subagent may take the name). When a package does **not** declare it, the platform default definition stands in → existing packages behave identically. D2's dual source / instance-overrides-package / verified upgrade all apply — no new container format |
| D19 | The chat agent's tool surface | **Forbidden set** (grantable by no source): builtin write & execute tools (`shell` / `file_write` / `file_edit` / `apply_patch` / `self_evolve` / `install_subagent` / schedule and task writes). **Fixed set** (role-given, not removable): `intent_send` (target whitelist = **this bot's execute only**, D21 R4), `chat_history_read` (two scopes, D23), memory recall (**read-only**, through the bot's single memory service), GET-only `http_request` (with a switch). **Editable set**: prompt / skills / **a read-only MCP server list** (declared by the package, **not inherited** from execute's MCP list) / model / the switches above. **No iteration cap** (revised 2026-12-25): what holds the chat agent in place is its **tool surface** (the forbidden set removes everything that could run long; the fixed set is read-only calls and one-shot dispatch) plus **prompt discipline** — not a per-turn tool-iteration budget, which would only buy a "continue" nobody on the chat surface can press (there is no pause banner there). MCP's `annotations.readOnlyHint` **is** passed through (2026-12-25): the chat host drops, at the single MCP tool-assembly entry, tools the server **declares** writers — but a server that stays silent or says `true` passes → "read-only MCP" is still a **trusted declaration**, not a proven property; enforcing it stays a debt. **The chat host turn has no card surface** (2026-12-26): the Chat row IS that turn's answer row, so `TurnSurface::in_chat` drops the reference-row duty with it, and `ask_user_question` is hidden on such a turn by `hidden_tools_for_turn` (asking nobody could answer); telling a human something is one sentence (D25 N3) |
| D20 | Edge synchrony (amends D8) | Three `delivery` values: `in-process/sync` (execute → worker, D8 unchanged, tool result = the child's reply), `in-process/async` (chat → execute, tool result = a **receipt** `{session_id, round_id}`, not the answer), `gateway/async` (other instances, delivery ≠ reply). **Synchrony is a property of the edge, decided by the callee's role; the caller may not choose** |
| D21 | Four topology rules | **R1** human messages (private chat / group @) MUST enter the chat agent only; **R2** bot ↔ bot (addressed by `instance_id`) MUST enter the execute agent only; **R3** **downward = intent (a message), upward = read-only projection**: execute MUST NOT send a reverse intent to the chat agent (the graph is a one-way downward DAG — acyclic by construction, and intent never becomes a task state machine); **R4** the chat agent's intent whitelist = **this bot's execute, exactly one target** (no cross-bot intent — that is execute's job) |
| D22 | The chat session is stateful and stored per counterparty | The chat agent is an ordinary agent; its session is its conversational memory, stored under `{parent work_dir}/subagents/chat/workspace/conversations/` (D9's layout — plural `conversations`, see `conversation/mod.rs`). **Session key = `(bot, private\|group, counterparty id)`**: private = user id, group = the group chat session id; **find-or-create by key, no mapping table** (the key *is* the 1:N mapping). Inbound records only messages addressed to this bot / private messages; **the idempotency key is the group-log message id** (a Gateway redelivery MUST NOT produce a second row). Outbound: **every chat answer** gets its own group-log row (text + reference `(chat_session_id, seq)`) — **the receipt and the answer are both written** (§9.10 R2): the receipt after a dispatch is one row, the answer when the result comes back is another; an empty answer after a dispatch gets a procedurally generated receipt row (carrying no ids). Intermediate work (thinking / tool calls / delegations) stays in the chat session only, never in the group log. **The chat host's session is bound to the Chat log it answers in, as context** (`ConversationSession::bind_chat_context`, 2026-12-26): `chat_history_read` reads the group history through that binding, but it does **not** change visibility (the group gains no read on the session — that is what an execution session's binding means); context binding and the reference-row duty are two different things, split on `TurnSurface` by `in_chat` |
| D23 | Group log vs chat session boundary | The user service keeps only the **shared timeline** (human↔human + human→bot + the bot's answer rows: one for the receipt, one for the answer, D22); the bot's memory belongs to the bot (D22). **Read the whole group, write only your own**: the chat agent pages through the whole group log with `chat_history_read` (an existing builtin, via the Gateway, hard cap 50) — **a group member's basic operation, not a privilege escalation, no switch**. Reading its **own** session before the window uses the same tool's other scope (`source=self`, in-process RoundReadService, no Gateway): **one read entry, two scopes** |
| D24 | Context window: no LLM summary; fold tools then slide to ≤10% | A chat session MUST NOT be LLM-summarised or rewritten on disk (memory continuity is this role's product value). **Reuse the existing thresholds — no new numbers, no new config**: `CONTEXT_COMPACT_PERCENT` (90% trigger) / `MIN_COMPRESSION_RATIO` (keep ≤ 10%). **Once triggered (auto or manual), MUST land at ≤10% in two steps with no stop in between**: (1) fold **prior-round** tool results in memory (`abandon_tool_result`-style placeholders; pairs stay intact); (2) **slide** the window to keep only the newest 10%. Fold-without-slide is forbidden — folding already breaks the prefix cache, so stopping there pays the miss without reclaiming the window. Dropped / folded content **stays on disk**, merely leaves the model window, and is read back via D23's `source=self`. "Forgetting" MUST NOT be caused by an LLM summary. The Desktop usage menu may trigger the same path manually (copy distinct from execute's summary compress; sync, no cancel) |
| D25 | One delegation view | A parent session holds exactly **one** kind of reference to a child session: a **delegation** = `(parent session, child session, callee name, session_state, latest answer)`. Both edges (chat → execute, execute → worker) produce **the same object**. **N1** one `(parent session, child session)` gets **one bubble** (a follow-up updates the same bubble); **"block" retires as a standalone concept** (folding / `hasFollowUp` / the answer bubble under the block / the action row are all carried by the bubble + the read-only view). **N2** one projection contract: the parent row stores only a reference (child session id + round id + callee), the state is `session_state` (the ADR-049 vocabulary), content is read from the child session itself — "reference, not copy" is promoted to a general rule. **N3** two components reused across surfaces: `DelegationBubble` + `ChildSessionView` (read-only transcript); the write entry always lives on the parent surface. **The read-only child view takes the shape its surface has** (2026-12-26): desktop embeds `ChildSessionView` in the parent surface, mobile opens the full-page execution session screen it already has (`chat/detail`, pushed onto the nav stack) — the contract is "the bubble is the only entry to the child session, the child is read-only, the back key returns", not "every surface must embed the same component". **Reverse discipline**: unifying MUST move chat toward the bubble; MUST NOT add folding / follow-up / deliverables rows to a subagent bubble (D12 U1's rejection stands) |
| D26 | Four isomorphic layers | Group / private log → (reference) → chat session → (delegation) → execute session → (delegation) → worker session. **Every layer is the same kind of node (a transcript); every edge is the same delegation**; components, state vocabulary and card-projection rules are shared across all four |
| D27 | "`@` an execution session" retires | Humans no longer `@` an execution session. ADR-106 D6's addressing ladder levels 1–2, the `exec_session_route_confirm` card, and the three private acts `exec_session_create` / `exec_session_read_round` **all retire**: the previous execution's result is already memory inside the chat session's window, and "continue what we were doing" is expressed naturally by the chat agent dispatching another `intent_send` to that delegated child session. "Force a new session" no longer has a dedicated control; plain language expresses it |
| D28 | Old data migration | **Write a script** moving the old data into the chat agent's workspace, with cleaning (the content format changed): old chat rows → new session rows. Cleaning rule: per counterparty keep only "human → bot" and "bot's final answer" rows; **drop** reference rows / notice rows / act rows / deliverables rows / round headers / waiting rows; bucket into D22's session key. Requirements: `--dry-run`, idempotent (a rerun adds nothing), count reconciliation (source rows → target rows, drops counted by class). **Old data is kept read-only, never deleted**; with the switch off, behaviour equals today |
| D29 | Host and reclamation (amends D13) | The chat host is **exempt from reclamation** (always online); `max_live_hosts` counts workers only. There is exactly one chat host (many counterparties = many sessions, not many hosts); R1 lazy creation still holds for it (first private message / first mention) |
| D30 | **Boundary: the task-dispatch line is not touched** | **Task dispatch is not chat.** Task dispatch in a project group keeps today's channel: PM → an `action: "task"` intent (`TurnPolicy::PmTask.router_eligible = false`, `core/acowork-core/src/intent.rs`) → the **task execution session** at `conv:task:{project}:{task}`; the row `chat_turn::open` writes into the group log is a **task-system notice**, and the one row written back to the group when the task ends is unchanged; the `task-close` / `task-review` / `doc-review` receipts are unchanged. **The task line does not go through the chat agent and does not enter the chat session**; the chat session records only "what the group said to this bot + the bot's final answer". When the chat agent reads group history through `chat_history_read`, a row carrying `task_id` is a **task-system notice, not an instruction addressed to it** (one line in the chat agent's prompt, **no runtime mechanism**; the worst case is one extra dispatch, never a lost task). **Rejected**: normalising task dispatch into "an `@` in the group" — that costs a runtime `dispatch` policy column + a delegation-ticket table + late-written dispatch rows + a group-log filter + crash reconciliation, all to push "a task" onto the "conversation" track |

### 9.3 Division of labour (written into the chat agent's prompt; also an acceptance-checkable behaviour)

**The chat agent answers directly** (no dispatch): pure queries (memory / history / group context / what this bot can do), clarification and confirmation (`ask_user_question`), small talk, and anything **whose answer follows from the context already read and which has no side effect**.

**The chat agent MUST dispatch to execute**: any action with a side effect (writing files, running commands, calling write APIs, creating tasks, notifying another bot); work needing a tool chain / many steps / long duration; reading data outside the chat agent's own permissions.

**The rule of thumb**: when unsure, dispatch (with `background` written clearly) — one extra dispatch beats the chat agent acting on its own or guessing.

### 9.4 Topology

```mermaid
flowchart TB
  L["Group / private chat log (user service, shared, written by humans)"]
  L -->|"the @botB row + reference"| CB["botB chat session<br/>subagents/chat/workspace/conversations/"]
  L -.->|"chat_history_read (whole group)"| CB
  L -->|"reference (botA final answer + reference)"| CA["botA chat session"]
  CA -->|"delegation intent_send(in-process/async)<br/>receipt session_id + round_id"| EA["execute session"]
  EA -->|"delegation intent_send(in-process/sync)"| WA["worker subagent session"]
  EA -.->|"upward is read-only projection only, no reverse intent"| CA
  O["Other bot instances (addressed by instance_id)"] -->|"direct, never enters the chat agent"| EA
```

### 9.5 Deletion list (what this revision pays out)

| Object | Location | Disposition |
|---|---|---|
| `chat_router/` stateless turn (Block A/B/C, `anchor_seq`, `ChatSessionManager` slots, decision log, three private acts) | `core/acowork-runtime/src/middleware/domain/agent/chat_router/` (7718 lines) | **retires**; Block A's prompt text becomes the chat agent definition |
| Round side-table cache | `core/acowork-user/src/rounds_cache.rs` (543 lines) | retires (bot-private data no longer cached in the user service; back on `proxy.rs`'s existing read path, per ADR-009) |
| Round projection read API | `core/acowork-gateway/src/adapter/http/chat_blocks.rs` | retires |
| The block folding layer | `apps/acowork-desktop/src/components/chat/ChatExecutionBlock.tsx` (1244 lines) | folding / action row / answer bubble under the block retire; replaced by `DelegationBubble` + `ChildSessionView` |
| Waiting rows / `round_state` doorbell / claim window / pending re-reads | ADR-106 revisions | retire (**"who will answer" stops being an open question**: a dispatch returns a receipt) |
| Addressing ladder levels 1–2, two-level `@`, `exec_session_route_confirm` | ADR-106 D6 | retire (D27) |

### 9.6 Rejected (new in this section)

| Option | Why not |
|---|---|
| A stateless chat agent rebuilding a projection from the shared log every turn | That is the single root cause of today's complexity (blocks, doorbell, waiting rows, side table); once the chat session is back home it *is* the history |
| The chat session and the group log are the same object | The group log is a **shared timeline** (every member sees it); the chat session is the bot's **private memory**. Conflating them makes "one group, N bots" inexpressible |
| LLM-summarising the chat session | Memory continuity is the role's product value; an LLM rewrite breaks the prefix cache. What is allowed is in-memory tool fold + slide to ≤10% (D24), disk unchanged, readable back |
| Making "read the whole group log" a switch or a permission | A group member's basic operation, not a privilege escalation |
| Keeping the "`@` an execution session" addressing ladder | The execution result is already in the chat session window; the human's mental model is "talking to a bot" |
| Granting builtin write / execute tools to the chat agent | chat is the only surface in the system driven by **arbitrary group-member input**; letting group text reach shell is prompt injection straight into the execution surface. **That prohibition has nothing to do with whether MCP may be configured** |
| Bundling "delete `rounds_cache`" with "swap the rendering model" in one change | Two independent rollback surfaces (P4a / P4c) |
| Normalising task dispatch into "an `@` message in the group" | Pushing "a task" onto the "conversation" track costs a runtime `dispatch` policy column + a delegation-ticket table + late-written dispatch rows + a group-log filter + crash reconciliation; **task dispatch is not chat** and has its own channel. Keeping today's `PmTask` policy and the group notice row is enough (D30) |

### 9.7 Amendments to earlier decisions / ADRs

**Amending ADR-135 itself**:

- **D15**: "children hide memory / permission / schedule / chatRouter" → for `role=chat` the **MCP page is visible and switchable** (read-only whitelist); memory management / permission / schedule / chatRouter stay hidden.
- **§3 invariant #5** (a child host MUST NOT register `intent_send`) → holds for workers; **chat is the exception** (it may `intent_send`, whitelist = this bot's execute, D19/D21 R4).
- **§3 invariant #16** (a child host MUST NOT register memory tools) → holds for workers; **chat is the exception** (read-only recall, D19).
- **D8** (`delivery: in-process | gateway`) → three values (D20).
- **D13** (host reclamation) → the chat host is exempt, `max_live_hosts` counts workers only (D29).

**Superseding ADR-106 (chat / execute boundary)** — kept: reference-not-copy (promoted to D25 N2's general rule), the live delivery-failure alert (D5), the ADR-107 reference part; **retired**: D6's addressing ladder and two-level `@`, the 2026-11-03 claim window and `round_state` doorbell, the 2026-11-08 round header, the 2026-11-10 block folding and answer bubble under the block, the action row (in-block follow-up / `@` reference / copy whole block); **kept but moved up a layer**: the reference row goes from (chat row → round) to (group-log row → chat-session message seq).

**Superseding ADR-099** (a chat router turn is a stateless LLM turn) → the chat agent is an ordinary agent session (D22).

**Amending ADR-110** (the chat router's model / provider) → simply the chat agent's own `agent_config.json`.

**Unchanged**: ADR-049 (`session_state` vocabulary), ADR-044 (Stop cancels only the current turn; D14's cascade stands), ADR-101 (memory belongs to the service, one per bot), ADR-105 (group default responder — routing stays on the user-service side), ADR-109 (session-level tool narrowing, deny-list semantics), ADR-107 (reference part), ADR-009 (Gateway boundary).

### 9.8 Staging and rollback

> Scheduling, landing sites (file:line) and the deletion list live in the implementation plan: [chat-execute-normalization-plan.md](../../plan/zh/chat-execute-normalization-plan.md). This section fixes only the stages and the rollback surfaces.

- **P4a (rendering unification, execute surface only)**: `DelegationBubble` + `ChildSessionView` (D25) — the short version, do it first.
- **P4b (chat surface adopts the same components)**: the block folding layer retires; old blocks sit behind a switch.
- **P4c (chat session comes home)**: D22 + D24 + D19's role tool surface + D23's read scopes; `chat_router/` retires.
- **P5 (retirement and migration)**: `rounds_cache.rs` + `chat_blocks.rs` + doorbell / waiting rows retire (D24's read-back is the precondition); run the D28 migration script (`--dry-run` first).
- **Switch**: retired (2026-12-25, landed together with the C5 `chat_router/` deletion). The `chat_agent` config block and `AgentConfig::chat_agent_enabled()` are gone: the chat agent is the **only** handler of a chat turn, and there is no router to fall back to. **Rollback = revert the commits** (there is no flag left to turn off). Rendering (P4a/b) and storage (P4c) can still be rolled back separately.

**Falsifiable acceptance (new in this revision, continuing §7's 14 items)**:

15. A bot that does not declare `subagents/chat/` gets the platform default chat agent and shows zero change across the full regression suite (D18).
16. The `role=chat` tool table has no `shell` / `file_write` / `file_edit` / `apply_patch` / `self_evolve` / `install_subagent`; configuring anything carrying a write tool shows a visible warning in Setup (D19).
17. With one read-only query MCP configured for the chat agent, a question is answered **without creating an execution session** (D19).
18. An `intent_send` from the chat agent to this bot's execute returns the receipt `{session_id, round_id}` rather than an answer; one addressed at another bot instance is refused (D20 / D21 R4).
19. A group with N bots → one group log, N chat sessions; botA's chat session has no `@botB` row, yet botA can read it from the group log (D22 / D23).
20. The same `message_id` delivered twice → the chat session holds exactly one inbound row (D22 idempotency).
21. A bot row in the group log = an **answer row** for that request (receipt + result, append-only, never rewritten) + a reference `(chat_session_id, seq)`; the chat session's intermediate rows are not in the group log; **the receipt row carries no ids**; when the model answers with empty text after a dispatch, the Runtime generates the receipt row procedurally (D22 / §9.10 R2).
22. At 90% context (or on manual trim) prior-round tool results are folded, then the window slides to keep the newest 10%; on-disk row count does not shrink; `chat_history_read(source=self)` reads the dropped rows back (D24).
23. The chat session's on-disk bytes are unchanged by fold+slide (no LLM summary, no on-disk rewrite) (D24).
24. One dispatch from the chat surface → **one** bubble; a follow-up updates **the same** bubble; no second block appears; opening it from the desktop execute surface shows **the same** `ChildSessionView` component, while mobile opens its own full-page execution session screen (D25 N3: the read-only child view takes the shape its surface has).
25. A subagent bubble has no folding / follow-up / deliverables rows (D25 reverse discipline).
26. The migration script's `--dry-run` prints per-counterparty source/target row counts and drops by class; a rerun is idempotent (D28).
27. After P5, ADR-106's `GET /api/chat-blocks` and `rounds_cache.rs` no longer exist and the chat surface renders without regression (§9.5).
28. **The task-dispatch line shows zero change**: `TurnPolicy::PmTask.router_eligible == false`, the `action:"task"` intent, the group log's task notice row and the end-of-task row written back to the group, and the `task-close` / `task-review` / `doc-review` receipts all stay as they are; a task execution session **never appears** in any chat session transcript (D30).
29. **A reference is an entry point** (§9.10 R2 #7): clicking a bot row in the group → that chat session's read-only transcript at the seq → clicking a bubble → the execute session; **both hops are read-only**; an ordinary group member does not see the entry.

### 9.9 Closed open items

- **Where chat history lives**: settled as D22 — the bot's own, in Runtime conversation storage; only the group / private chat log is shared. (The earlier idea that the chat agent is stateless and chat history lives in the user service is **void**.)
- **May the chat agent configure read-only MCP**: yes (D19, the editable set); `annotations.readOnlyHint` is now passed through (`McpToolDef.annotations` + `is_declared_writer` in `acowork-mcp`), and the chat host drops a tool the server itself declares a writer at the single MCP assembly funnel (`mcp_manager::chat_drops_mcp_tool`, 2026-12-25). **Still not a proof**: a server that stays silent or says `true` keeps its reach — "read-only MCP" remains the list owner's declaration (the debt stands, see §9.8 #17 note).
- **Context policy**: no LLM summary; fold prior-round tools then slide to ≤10%, reusing the existing 90% / 10% thresholds (D24).
- **`@` an execution session**: retired (D27).
- **Reading the whole group log**: a group member's basic operation, no switch (D23).
- **Old data**: scripted migration with cleaning (D28).
- **Task dispatch in a project group**: **unchanged**, the task line stays; the chat agent treats a `task_id` row in the group log as a historical fact only (D30).

### 9.10 Projection rules (two, settled 2026-12-24)

The three upward edges carry only two kinds of thing: worker→execute and execute→chat carry the same
**delegation view**; chat→group log carries a **message row**. So there are **two** rules, not three.

**R1 Delegation projection** (shared by both delegation edges)

1. **Key = the child session id** (not `message_id`, not `round_id`): one `(parent session, child session)` is one bubble; a follow-up updates the **same** bubble (D25 N1).
2. **Content is two things only**: the ADR-049 status word + the latest answer. Intermediate steps, tool calls and chunks never travel up — they belong to the child session.
3. **The bubble is read-only; the callee receives a result, not a bubble.** A synchronous delegation (execute→worker) returns a tool result; an asynchronous one (chat→execute) returns a receipt `{session_id, round_id}` and the answer arrives in a later turn.
4. **Anything the child session needs a human to decide (approval / ask_question) is raised on the parent surface**, never inside the child — D25 N3, "the Write entry is always on the parent surface". **An execute turn delegated by chat asks nothing at all**: it talks to the chat session through its intent answer and nothing else, one straight line. The runtime marks that turn's surface `has_human = Some(false)` (`delegated_execute_surface`, `intent_send.rs`) — so `ask_user_question` disappears from the tool list, a hallucinated call is rejected, and a tool approval is auto-rejected instead of waiting; `intent_send` is already gone under the responder role. **Nothing can park this turn**, so the chat never waits for an answer that will not come; a question that must be asked is the chat's own answer row in the group.
5. **Opening the bubble is a read-only `ChildSessionView`**; a parent transcript never inlines a child transcript.

**R2 Group-log edge** (append-only, never rewritten)

1. **Each chat answer is one row**; one request may produce several answer rows (receipt + result), linked by reference.
2. **No status rows in the group log**: no "working on it" row that changes — that is the waiting row P5 is retiring, reinstalled; mutability lives in the child session, not in the log.
3. **Dispatch implies a receipt**: after a chat → execute dispatch, **the same turn must answer**; when the answer text is empty, the Runtime generates one sentence procedurally from the receipt (e.g. "handed to the execution side, working on it") — guaranteed by code, not by the model's good behaviour, or a human stares at a request that goes silent for half an hour.
4. **That sentence carries no ids** (no session id, no round id): the people in the group are group members, not developers.
5. **When the result comes back to chat (the next turn) there must be another answer row**, even if it only restates the conclusion.
6. **Final answers only**: the chat session's intermediate rows never enter the group log.
7. **A reference is an entry point** (settled 2026-12-24): the `(chat_session_id, seq)` on a group-log row is clickable; it opens that chat session's **read-only** transcript at that seq, and a bubble there opens the execute session (R1 §5 applied one level up). This is **following a pointer on demand**, not a projection: no new state, no new table, no new read API (`GET /agents/{id}/subagents/{name}/sessions/{sid}/messages` already works for `name = chat`; `ChildSessionView` already has the explicit `target` entry). **Both hops are read-only** — the only write entry is the group log; a detail page you can type into would give one conversation two writers. **The entry is visible to the bot's owner / operator only**: what it opens is the bot's private memory. **Not done**: a shortcut from a row straight to the execute session (one chat turn may delegate 0..N times, so the shortcut would need a mapping table — the very kind §9.5 retires), breadcrumbs, a chain-aggregating API.

**Rejected**: making "working on it" a mutable status row (three rules / waiting rows return).

### 9.11 Implementation status (checked 2026-12-27)

The body of P1–P5 has landed (`chat_router/`, `rounds_cache.rs`, `chat_blocks.rs`, the desktop and mobile `ChatExecutionBlock.tsx` are gone; `DelegationBubble` / `ChildSessionView` / capsule `/subagents` / the `role` tool surface / group-level routing are all in place). These gaps were closed or recorded by this check:

- **D18 vs D2 conflict (fixed)**: `seed_default_chat_agent` wrote the platform default into the **instance** layer (`{work_dir}/subagents/chat/`), while D2 says a same-named instance definition overrides the package one — a package-layer `subagents/chat/` added by a later package upgrade would have been shadowed forever by the earlier seed. The seed now drops a `.platform-default` marker, and an instance definition counts as "unmodified platform default" only when `manifest.toml` / `prompts/system.md` are byte-identical to the built-in defaults; in `merge_subagent_scans` such an entry yields to a package-layer definition of the same name (the package wins). Assertion: `d18_seeded_default_never_shadows_a_package_chat_definition`.
- **Child definition write layer and Reset gate (closed)**: D2 says a same-named instance definition overrides the package one, so the **instance layer is the writable layer** — the first Setup write to a package-layer `subagents/<name>/` copies the whole definition to `{work_dir}/subagents/<name>/` and re-points the registry at the copy (`setup_prompt_target_writable` / `materialize_instance_definition`), so a package upgrade no longer silently reverts an operator's edit. Reset only applies to a seed with `origin == Instance` (and, for chat, the `.platform-default` marker); a package-declared definition answers `unsupported`. Assertion: `d18_child_prompt_reset_refuses_package_origin_and_writes_nothing`.
- **Per-group `chat.md` override retired (deleted)**: the ADR-099 "one `chat.md` per group" has had **no consumer** since §9 (the Runtime never reads it, and the only entry point — the settings card — is gone). Per §9.5 ("this round pays by deleting"), the user-service seed / GET / PUT / DELETE routes, the Gateway's `chat_prompt` delivery field, the desktop editor's `__chat_group__` sentinel surface, and the whole ADR-099 router kernel in `acowork_core::chat_prompt` (`CHAT_ROUTER_BASE_PROMPT` / scenarios / the `# Safety` tail applier / `default_chat_prompt`) are deleted; only `render_prompt` / `AGENT_NAME_PLACEHOLDER` / `DEFAULT_CHAT_AGENT_PROMPT` remain. A future per-group override must be redesigned around the D22 session key, not resurrected from the old surface.
- **Chat usage booked again (restored)**: after `chat_router/` was deleted, `record_chat_llm_usage` had zero call sites and chat tokens stopped reaching `chat_token_usage`. `AgentCore` now carries `chat_usage` (late-bound, copied to child hosts by `share_provider_plane_from`), and a chat host turn with `TurnSurface.in_chat` books each model call through the same funnel keyed by `conv.chat_session_id()`. `chat_kind` stays empty: a chat host turn carries no such fact, and nothing reads the column (the D22 session key already spells private/group).
- **A realtime signal for the chat surface (source swapped, doorbell retired)**: D3's zero-write meant "a round finished" produced no chat row, so the bubble could only wait for the 15 s backstop; after §9 the chat agent **does** write a row at the end of every turn (R2). The signal is therefore the stream the surface already reads: a chat row arrives, and only the mounted, still-changeable blocks of that chat are re-read (Desktop `chatBlockStore.noteChatRows`, called from `chatSessionStore.refresh`; the same function on Mobile, called from its `chatSessionStore.refresh`). The `round_state` doorbell's **only** remaining value (a round parked on a card) disappears with R1 §4: a chat-delegated execute turn has `has_human = Some(false)` and `ask_user_question` hidden — nothing can park it. So the doorbell and the `PENDING_POLL_MS` poll are gone: the Runtime's `ChunkEvent::RoundState` / `publish_round_state` / MQTT publish, proto field 34 (`reserved 34` now), the Tauri bridge arm, Desktop `chatStore`'s case and `noteRoundState`, Mobile's `ROUND_STATE_TOPIC` subscription and `decodeRoundSignal`, and `ConversationSession::flush_now` / `WriterCommand::SyncBarrier` (which existed only so the bell could not outrun the record it announced). The round side table's writes (`note_round_state`) stay — that is the projection, not the notification.
- **D28**: the script is written (temp directory, not committed) with `--dry-run` / idempotency / per-kind drop counts / whole-tree source snapshot backup / `--rollback` (deletes only the target files its own manifest names). **Rehearsed successfully on a copy of the gateway machine's data (2026-12-27)**: 102 chat sessions → 11 counterparties (6 written, 5 empty groups had no body), a rerun skipped every one as already migrated, `--rollback` removed 6/6 without touching seed rows, a jsonl hand-edited after migration was refused, and the source tree's 742 files were byte-identical afterwards. Not yet run on real data. **Only the message text travels**: attachments (images + thumbnails + sidecars under `files/`) and `meta` (`message_id` / `task_id` / `in_reply_to` / `mentions`, …) do not enter the new session — on the real data **all** 273 kept rows carry `meta`, 77 of them with a `task_id` linking the conversation to a PM task / execution artefact; the source stays read-only and the manifest's `source_sessions` is the way back. **Roll back early**: once a migrated session receives a new message the runtime appends to that same jsonl → the bytes change → `--rollback` refuses and needs an explicit `--force`.
- **Still unverified**: the full-host ΔRSS of D13 R7, and the second half of §9.8 #27 (chat-surface rendering on a real machine).
