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
- Design 27 (Intent is a messaging mechanism, **not** a task state machine)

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
| D2 | Location | `{package_dir}/subagents/<name>/` (**inside the package**), never `{work_dir}`. Rationale: package content is a signed deliverable replaced wholesale on upgrade, while `{work_dir}` is the instance writable layer — ADR-124 §1.3 invariant 8 already rejected unsigned deltas for skills (install-time validation looks at the package layer only). The directory name `<name>` is the addressing name (`[a-z0-9_-]{1,32}`, case-folded, duplicate → refused at load) |
| D3 | Identity | A subagent has **no** `instance_id`: it registers with neither Gateway nor Node, never appears in `/api/agents`, holds no MQTT identity, opens no HTTP port, and its `triggers` are ignored. Its only address is `subagent:<name>`, valid inside the parent process. ADR-073's three-layer identity is **not** extended |
| D4 | Unit of runtime | Not "one more struct in a core array" but a **subagent host**: `AgentCore` + its own session space + its own `work_dir`. The host is an **in-process, transport-less** tenant: core, sessions, tools, loop — and **no** HTTP router, MQTT client, chat router or workspace watcher |
| D5 | Lifecycle | Startup only parses `subagents/*/manifest.toml` into a capability registry (**no** core, **no** provider stack, **no** MCP connection). The host is built on first dispatch and reclaimed on idle (reusing the existing `idle_timeout_secs` semantics) |
| D6 | Nesting depth | **Fixed at 1.** A host is injected with `depth = 1` and its `intent_send` rejects `subagent:` targets. A `subagents/` directory inside a subagent directory is ignored (not an error) |
| D7 | Communication | **One tool, two transports**: the primary agent still sees only `intent_send`, with an unchanged parameter shape (`target` / `action` / `params` / `attachments` / `session_config` / `conversation_id`). A `target` starting with `subagent:` routes in-process; everything else takes today's Gateway path unchanged. Inbound reuses `deliver_intent_turn` (`core/acowork-runtime/src/middleware/domain/dispatch/inbound_dispatch.rs:1200`) rather than a second dispatch implementation |
| D8 | Synchrony | In-process is **synchronous**: the tool call waits for the subagent's turn to finish and returns its last reply as the tool result (default timeout 600s, hard cap; timeout = explicit failed, never an empty result). The Gateway path keeps "delivery confirmed ≠ answered". The tool result must say `delivery: in-process \| gateway` so the primary model can tell them apart |
| D9 | Permissions | A subagent's effective permissions are child manifest ∩ parent manifest (filesystem / network / shell / intent intersected independently), with a `gate.rs:43`-equivalent check redone in-process. A subagent's default `work_dir` is `{work_dir}/subagents/<name>/` unless the dispatch explicitly asks for the shared workspace |
| D10 | Capability registration | At startup each subagent's `manifest.capabilities` (`core/acowork-core/src/manifest.rs:1330`: `description` / `skills` / `input_schema` / `output_schema`) is projected into a "available subagents" block of the primary agent's system prompt and into the `intent_send` tool description. Before dispatch, `params` is validated against `input_schema` — closing a gap that exists today (`manifest.capabilities` is only parsed and self-validated; nothing consumes it at runtime). A subagent without capabilities is still addressable but marked `capabilities: []` |
| D11 | UI merge | "Merge N Bots into one" is a **build-time** Desktop action: it produces a **package** (`subagents/` + primary manifest), signed and published through the existing `dev/common/build-agent.sh`. No new runtime concept: the merged result is an ordinary Bot |

**D10 injection budget**: at most 20 capabilities per subagent; `description` truncated; over budget marks `truncated: true` (in the spirit of ADR-124's `find` limit) — five subagents must not blow up the system prompt.

## 3. Invariants (MUST / MUST NOT)

1. A subagent **MUST NOT** register with any Gateway or Node registry, and **MUST NOT** hold an `instance_id` or MQTT identity.
2. Subagent definitions **MUST** live in the signed package; they **MUST NOT** be loaded from `{work_dir}`.
3. The parent **MUST NOT** gain, through a subagent, any permission beyond its own manifest (intersection, D9).
4. Depth **MUST** be fixed at 1; a subagent's `intent_send` **MUST** structurally reject `subagent:` targets.
5. A `subagents/` directory inside a subagent directory **MUST** be ignored.
6. Failures **MUST** be explicit: a manifest that fails to parse → that subagent is not registered, a startup log line, and a visible error row in the panel (**MUST NOT** be skipped silently); a dispatch timeout → failed.
7. A subagent's secret reads and outbound network **MUST** go through the parent's authorization chain (same vault, same confirmation).
8. A subagent's sessions **MUST** be separate from the parent's session space (not in the parent's session list, not in its chat sessions).
9. Startup **MUST NOT** build provider stacks or MCP connections for a subagent (D5 lazy build).

## 4. Topology

```mermaid
flowchart LR
  U["User / Chat"] --> P["Primary agent (Runtime process, instance_id, HTTP/MQTT)"]
  P -->|"intent_send target=another instance"| G["Gateway intent routing (unchanged)"]
  P -->|"intent_send target=subagent:researcher"| R["In-process routing (reuses deliver_intent_turn)"]
  R --> S1["Host researcher (AgentCore + sessions + work_dir)"]
  R --> S2["Host reviewer"]
  S1 -.->|"rejected: depth=1"| X["subagent:*"]
  PKG["{package_dir}/subagents/researcher/ (manifest + prompts + skills + assets)"] --> S1
```

## 5. Contracts and landing points

| Surface | Landing point | Note |
|---|---|---|
| Package format | `{package_dir}/subagents/<name>/` | Same shape as a Bot package; `dev/common/build-agent.sh` packs it as-is (the zip already covers subdirectories) |
| Loading | `core/acowork-runtime/src/startup/agent_init.rs` | Startup scan → name/parse validation → capability registry; each failure becomes an error row |
| Core construction | `AgentCore::new` (`agent_core.rs`, `pub(crate)`) | Inputs = subagent manifest + subagent `work_dir` + the parent's shared provider/vault/catalog |
| Session space | New `SubagentHost { core, sessions, work_dir }` | **Each host owns its own `SessionManager` instance**; the 7924-line single-tenant `SessionManager` is not turned multi-tenant |
| Dispatch | `middleware/domain/tools/builtin/intent_send.rs` | `subagent:` prefix splits off → build an `IntentEnvelope` → `deliver_intent_turn` |
| Capability injection | `middleware/domain/package/prompt_builder.rs` | The "available subagents" block and the tool description come from one source, never two |
| Panel | `GET /agents/{id}/subagents` | name / role / description / capabilities / `origin: package` / load errors |
| Merge entry | `apps/acowork-desktop` (after CreateWizard) | Produces a package only; no new runtime concept |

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
| Subagents under `{work_dir}/subagents/` | Unsigned deltas: upgrade, audit and reproducibility all break (the same class of problem as ADR-124 §1.3 invariant 8) |
| A dedicated `spawn_subagent` tool with a task state machine | Directly contradicts Design 27's "intent is not a task state machine"; the primary agent would have to learn two mental models |
| Registering subagents as instances and routing through the Gateway | Extends three registries (the exact class of problem in ADR-073 §2.2) plus a mailbox and a permission gate, for parent–child pairs that never need cross-machine reachability |
| Turning `SessionManager` / the HTTP server multi-tenant | ~17k lines of hot-path refactoring whose only payoff is port and I/O reuse — and a subagent has no transport surface to reuse |

## 7. Phasing and rollback

- **P0 (no production change)**: measure an idle Runtime's resident memory (decides whether D5 lazy build is required); a read-only `subagents/` scan plus manifest parsing.
- **P1**: package format + loading + capability registration in the primary context (**visible only, not dispatchable**). Rollback = flip the switch off.
- **P2**: in-process dispatch (synchronous `intent_send`) + lazy host build + permission intersection + per-host bucketing.
- **P3**: `GET /agents/{id}/subagents` + the Desktop merge entry.
- **Switch**: primary manifest `[subagents] enabled` (default **false**, staged rollout). Rollback = flip it off: `subagents/` is ignored and behaviour equals today.
- **Upgrade**: `subagents/` is replaced wholesale with the package (like `skills/`); data under `{work_dir}/subagents/<name>/` is preserved (ADR-111's workspace-retention semantics).

**Falsifiable acceptance**:

1. After loading a merged package, `/api/agents` gains no new entry (D3).
2. The primary context shows the "available subagents" block; one `intent_send(target="subagent:x")` returns the subagent's reply inside the **same** tool call (D7/D8).
3. A subagent requesting a path the parent may not read → refused (D9).
4. A subagent calling `intent_send(target="subagent:y")` → refused (D6).
5. After a package upgrade the subagent definition is replaced wholesale while `{work_dir}/subagents/x/` data survives (D2).
6. A package without `subagents/` shows zero change across the full regression suite.

## 8. Open (must be answered before P2)

- **Measured resident memory** (P0 output; sets the lazy-build and reclamation thresholds).
- **Parent interrupt vs. a running child turn**: the proposal is to forward the same interrupt semantics to a running child host; a timing contract is needed.
- **Visibility of a subagent's sessions**: the proposal is a read-only transcript under the parent session, never a row in the session list (decide at P3).
