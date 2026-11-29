# ADR-124: An Agent's Instance-Writable Layer and the `self_evolve` Tool

**Status**: Accepted (2026-11-27, settled by Nicholas: ① the tool is named `self_evolve`; ② every execution must show an authorization prompt, reusing the shell tool-approval flow; ③ existing instances are not migrated and no seed is added; ④ skills are the Agent's own business — the tool takes a local file; ⑤ agent-authored skills are the mainstream path and must be supported; ⑥ authorization covers write operations only, reads prompt nothing; ⑦ the tool description describes capability only; ⑧ whatever gets installed must be visible in the panel; ⑨ the P1 item is folded in, not split out; ⑩ the only read is `find`: given the user's query it searches and answers "is this one installed, can it be removed", never a full inventory — skills are already in context and a full `list` wastes it; ⑪ self-toggling of built-in tools (`disable_tool`) is dropped)
**Date**: 2026-11-27
**Deciders**: Nicholas

**Related**:
- [ADR-111](./ADR-111-one-agent-one-name-one-file.md) (one instance has exactly one name; `workspace/` survives an upgrade, everything else is replaced — this ADR extends that split to skills)
- [ADR-009](./ADR-009-gateway-workspace-isolation.md) §V-A (only the Runtime reads `{package_dir}/skills/`; exactly one parser)
- [ADR-094](./ADR-094-progressive-skill-auto-load-and-load-skill-tool.md) (Progressive summary + `load_skill`; this ADR corrects its "skills live in the package only" premise)
- [ADR-072](./ADR-072-mcp-install-package-spec.md) / [ADR-090](./ADR-090-mcp-lsp-install-ownership-node.md) (declarative MCP install; the install action lives in the Agent process, PATH *is* the state)
- [ADR-029](./ADR-029-agent-tools-persistence-and-toggle.md) (persistence and broadcast of the `agent_tools.json` switches)
- [ADR-055](./ADR-055-remote-runtime-node-topology.md) (package management belongs to the Node; the instance identity projection is published upward by the Node)
- [ADR-101](./ADR-101-memory-standalone-mcp-service.md) (memory is provided by the memory service — so "write my own memory" is not this tool's business)

> The Chinese document is the source of truth; the English counterpart is maintained in the same commit.
> The full reasoning (evidence, alternatives, implementation split): the technical proposal for task `t-dcfd37ce`.

---

## 1. Decision Summary

### 1.1 One sentence

**An Agent's mutable self lives in the instance-writable layer under `{work_dir}`; package content `{package_dir}` is a read-only artifact — and the only Agent-side entry point that rewrites that layer is the built-in tool `self_evolve`, whose write operations always require a human authorization.**

### 1.2 Why the boundary is needed

A package is a verifiable artifact: `skills/`, `prompts/` and the rest are replaced wholesale on upgrade (`core/acowork-node/src/package/upgrade.rs`), and only `workspace/` survives (ADR-111). An agent's name, its self-installed MCP servers and its skills, on the other hand, are by nature **the instance's own** state and should be writable.

Today those three are scattered across several write paths, each with a defect, so simply adding a tool would hit all of them at once:

- **The only skill write path points into the package**: zip import goes Gateway `POST /agents/{id}/skills/import` → Node `skills_import` → `package::skills::install_skill_package`, landing in whatever `agent_skills_dir()` returns, `{install_path}/skills` — and that directory is replaced wholesale on upgrade, so a user-installed skill vanishes silently after one upgrade.
- **A rename does not propagate**: the name has one writer (ADR-111), but the Node-side identity projection hangs only off the reverse-proxy hook for `PUT /agents/{id}/avatar-config` (`core/acowork-node/src/proxy/mod.rs` → `republish_installed_info`). Writing the file in-process triggers nothing.
- **What was installed is invisible**: a self-installed MCP server reaches the panel through `agent_mcp.json#local`, but a skill carries no origin marker, so a reader cannot tell "packaged" from "self-installed".

### 1.3 Decision table (D1–D11)

| # | Decision | Conclusion |
|---|---|---|
| D1 | Tool shape | One built-in tool `self_evolve`, dispatched on an `action` enum, one function per action; **delete** `mcp_install` and `mcp_uninstall` |
| D2 | Capability set (6, closed) | Read: `find`; writes: `rename` / `install_mcp` / `uninstall_mcp` / `install_skill` / `uninstall_skill`. Anything outside the set is a structured error |
| D3 | Authorization | **Write operations only** require a human on every call, reusing the shell tool-approval chain; `find` prompts nothing; no on/off switch |
| D4 | Write landing places (the three of the instance-writable layer) | `workspace/config/agent_config.json#name`, `agent_mcp.json#local`, `{work_dir}/skills/<name>/SKILL.md`. `{package_dir}` is **read-only** to this tool. The built-in tool switches (`agent_tools.json`) are instance state too, but they are **not** a write target of this tool (§3 rejects `disable_tool`) |
| D5 | Two skill layers | Package layer `{package_dir}/skills/` (ships with the package, replaced on upgrade) + instance layer `{work_dir}/skills/` (writable, preserved on upgrade). Resolution is **instance first, package fallback**; a same-name override is reported explicitly and the package file is left untouched; the existing zip import is rerouted to the instance layer |
| D6 | Skill input | A **local path only** (an existing `SKILL.md`): exists / is a file / size cap / UTF-8 → parsed by the single parser → written to the instance layer → re-verified. The tool does no network download and no discovery |
| D7 | MCP resolution chain | `find` owns discovery; `install_mcp` applies a name or an explicit spec through the three-tier table at the end of this section |
| D8 | Secrets | The self-install schema carries **no `env` / `headers`**: a key-needing server only returns `required_secrets`, and keys still flow through the panel + Key Vault (ADR-090 D4). Secrets never travel through chat or plaintext json |
| D9 | Effect | Reuses `dispatch_agent_level_config` to dispatch `UpdateSkillInstructions` for the hot reload (`UpdateBuiltinTools` only for the reverse tool-switch case); **no restart, no change to session creation**. `install_skill` also returns the body verbatim, usable in the same turn |
| D10 | Visibility | MCP appears immediately through `GET /agents/{id}/tools`' `mcp_servers` / `mcp_servers_defs`; skills through the merged `GET /agents/{id}/skills` result plus `origin: package\|instance`, which the panel renders as "packaged / self-installed" |
| D11 | Reversibility and audit | Every write appends one line to `{work_dir}/config/self_change_log.jsonl` (`ts` / `tool` / `action` / `params_hash` / `result` / `inverse` / `projection`); rename / uninstall / reinstall are natural inverses |

**D7's three resolution tiers**

| Tier | Hit | Action |
|---|---|---|
| 1 | `catalog` (pushed by the Gateway, carrying an ADR-072 `install` spec) | **Add the name to `active_names` and run ensure only — no `local` copy**. The old tool errored here, the most common failure when installing a server that is already registered |
| 2 | Local PATH (one bounded health probe for an exact name; PATH directories are never walked) | Write the config only, install no binary (ADR-090 D6: PATH *is* the state) |
| 3 | A caller-supplied `spec` | A `command` hitting the interpreter blacklist (`bash`/`sh`/`cmd`/`powershell`/`pwsh`/`python -c`/`node -e`) is **rejected outright**: an MCP server is a package runner or a bare binary, not arbitrary command execution wearing the MCP name |

Success path: write `local` → activate → ensure → verify with a scratch connection and **return the tool list** → notify. Failure: roll everything back and carry the installer's stderr tail. `uninstall_mcp` touches only `local` and `active_names` and **never deletes a `catalog` entry** (Gateway property); it reports "disabled for this Agent".

### 1.4 Invariants (MUST / MUST NOT)

1. `self_evolve` **MUST NOT** write into `{package_dir}`. The single guard is the `starts_with(instance_skills_dir)` check in `uninstall_skill`; anything outside it is refused.
2. The instance skill layer **MUST** be read through the **same** parser as the package layer (the merge wrapper `skills::merged::load_merged` over `SkillRegistry::load_from_dir`) and **MUST NOT** introduce a second SKILL.md parser.
3. Every write action **MUST** request human authorization per call; the decision is made in the Runtime and **MUST NOT** trust a caller-supplied "confirmed" field, nor `allow_all_session`.
4. An MCP `command` **MUST NOT** be a direct interpreter invocation (list in tier 3 of the §1.3 resolution table).
5. What was installed **MUST** be visible in the panel (D10).
6. `find` **MUST** require a non-empty `query`; **MUST NOT** touch the network, **MUST NOT** install, **MUST NOT** degrade into a full inventory — one answer covers both kinds in at most 10 rows (`agent_config::FIND_MATCH_LIMIT`), sets `truncated: true` when it cut, and returns an empty array rather than an error for 0 hits. `install_*` **MUST NOT** search on its own.
7. The source of truth for instance state is the files under `{work_dir}`; a derived projection failure **MUST NOT** roll back a written fact, but it **MUST** be visible (the fail-visible three states of §4.3) and **MUST NOT** be silently reported as success.
8. Instance-layer skills **MUST NOT** satisfy `manifest.capabilities.*.skills`: that layer is an unsigned increment, install-time validation reads the package layer only (`core/acowork-node/src/package/install.rs`), and every list must distinguish it by `origin`.

---

## 2. Superseded / corrected clauses

| Old clause | Where | Now |
|---|---|---|
| "SKILL.md ships inside the `.bot` package at `<agent_id>.bot/skills/`" | `docs/design/zh/13-skill-system.md` §2.1 | **Extended**: the package layer stays; an instance layer `{workspace}/skills/` is added and reads merge both |
| "`skills/` is package content and is replaced on upgrade" | `docs/design/zh/02-agent-package.md` package structure, `core/acowork-node/src/package/upgrade.rs` | **Corrected**: package `skills/` still ships with the package; `{workspace}/skills/` does not |
| `load_skill` re-reads `<package_dir>/skills/<name>/SKILL.md` and `GET /skills*` reads the package layer | [ADR-094](./ADR-094-progressive-skill-auto-load-and-load-skill-tool.md) §3, `core/acowork-runtime/src/tools/builtin/load_skill.rs`, `core/acowork-runtime/src/http/skills.rs` | **Corrected**: all of them read the merged result, and list plus detail carry `origin` |
| `POST /agents/{id}/skills/import` extracts into `{install_path}/skills/` | `core/acowork-gateway/src/http/skills_api.rs` → Node `skills_import` → `core/acowork-node/src/package/skills.rs` | **Corrected**: `agent_skills_dir()` points at `{work_dir}/skills`, so import lands in the instance layer |
| Two built-in tools `mcp_install` / `mcp_uninstall` | [ADR-090](./ADR-090-mcp-lsp-install-ownership-node.md) §4.3 ("keep the `mcp_install`/`mcp_uninstall` tools") | **Superseded**: merged into `self_evolve` actions; `BUILTIN_TOOLS` loses two rows and gains one (`group: Some("Self")`, `default_enabled: false`) |
| Install errors out when `name` already exists in `catalog` | the old `core/acowork-runtime/src/tools/builtin/mcp_install.rs` (deleted by this ADR), logic moved to `usecases::mcp_install_service` | **Corrected**: it activates instead of creating a `local` copy |

**Existing documents that must be updated with this ADR** (four, in zh / en pairs): `docs/design/zh|en/13-skill-system.md` §2.1, `docs/design/zh|en/02-agent-package.md` package structure, `docs/adr/zh|en/ADR-094-progressive-skill-auto-load-and-load-skill-tool.md`'s "package-only" wording, and `docs/adr/zh|en/ADR-090-mcp-lsp-install-ownership-node.md` §4.3's old tool wording.

---

## 3. Rejected alternatives

| Candidate | Why rejected |
|---|---|
| Self-installed skills still written to `{package_dir}/skills/` | An upgrade replaces package content, so user- and agent-installed skills vanish silently; it also pollutes a verifiable package |
| A skill marketplace / built-in skill index | This need has no source directory: the Bot finds and writes skills itself and hands the tool a local file. Building an index first is speculative abstraction |
| The tool downloads URLs itself | Network fetching already exists (`web_fetch` / `http_request`); the tool only applies. One tool, one responsibility |
| Approving reads too | Read-only and side-effect free; authorization is for writes, and prompting on reads is pure noise |
| A read that returns a full inventory (the original `list`) | The skill list and the tool list are already in the system prompt and in the request; a full inventory re-injects context on every call, while one `find` query costs tens of tokens |
| No read action at all — learn state by attempting the install | Installing an already-registered server pops an approval dialog the human cannot evaluate, exactly the noise this design removes |
| A risk-graded switch ("prompt only for risky writes") | Any heuristic for "how risky" will miss a case; prompting on every write is simple and predictable |
| `disable_tool`: self-iteration toggles its own built-in tools | The panel already owns the single write path (`PUT /agents/{id}/builtin-tools`) and is visible and reversible. Narrow-only leaves the agent unable to undo its own disable (a human must open the panel); allowing both directions lets chat switch on `shell`. The benefit ("don't use X any more") does not justify the asymmetry |
| `self_evolve` may change model / temperature / context window | Directly changes cost and behaviour; that belongs to user settings |
| `self_evolve` may rewrite the system prompt / `rules.md` | A persistent prompt-injection surface, breaks the ADR-060 prefix cache, and bypasses package signing. Skills are the sanctioned extension channel |
| `self_evolve` may upgrade / downgrade its own `.bot` package | Package management belongs to the Node (ADR-055) |
| `self_evolve` may write its own memory | Memory is already a memory-service capability (ADR-101); implementing it again would create a second memory write path and bypass that service's consistency |
| `self_evolve` may change the avatar / register workspaces / schedule tasks | Low value; each domain already has its entry point |
| Keep the two old tools and add actions to each (option C) | Six actions share one pipeline (authorize → validate → write instance layer → verify → broadcast → audit); splitting them means two copies of that code. The name also sits close to the MCP wrapper prefix shape, which forces a defensive assertion (`split_prefixed_name` in `session_tool_layer` asserts the bare name `mcp_install` is not a prefixed tool name) |
| Six independent tools (option B) | Six copies of the same code and six panel switches |

---

## 4. Precise semantics of authorization, secrets and failure

### 4.1 What prompts

- **Prompts**: `rename` / `install_mcp` / `uninstall_mcp` / `install_skill` / `uninstall_skill` — every call, unconditionally, at a fixed high risk level (`agent/loop_tools.rs::approval_policy`), with no heuristic downgrade. An unknown or missing `action` prompts too (the tool then reports `unknown_action`), so a write action added later cannot ship ungated.
- **Does not prompt**: `find`, the only read action. The decision is keyed on the action name, not on "looks like a read".

### 4.2 Three default behaviours that must all hold

1. **`allow_all_session` is ineffective for `self_evolve`**: the Runtime ignores it explicitly, so a client sending `true` still gets a prompt per call. The Desktop hardcodes `false` already, but a gate must not depend on client good faith.
2. **Non-interactive / no human present means rejected**: `CliApprovalGate`'s historical auto-approval of Medium/High is documented behaviour for shell commands and **must not be reused** here; only an explicitly constructed auto-approve gate (tests / automation) can stand in for a human.
3. **No human answer means rejected**: the 5-minute timeout, Stop and cancellation all end in `Rejected`, with nothing written.

### 4.3 Rename projection: fail-visible, not fail-closed

Fact and projection are separated. `usecases::instance_identity::apply_name` first writes the name into `agent_config.json#name` and hot-updates `AgentCore::instance_name`, then asks `IdentityNotifier` to call the Node's `POST /agents/{id}/identity/refresh` (a Node-owned route next to `PUT /agents/{id}/manifest/avatar`, sharing `crate::proxy::authorize`'s `X-ACowork-Node-Token`; the Runtime receives the same token at spawn time through `--node-token`). Three states:

| `projection` | Meaning | Presentation |
|---|---|---|
| `not_applicable` | No projection hop exists (standalone Runtime without `--http-advertise-endpoint`) | No warning, no `failed` audit value |
| `projected` | The Node republished and answered 2xx | Ordinary success |
| `pending` | The fact is written and kept; the projection did not succeed (first try + 2 retries) | The tool result carries `reason` / `attempts` / `projection_detail`; the audit line records `projection: "failed"`; the next rename or Node-side refresh converges |

`pending` is **not** a failure: the name is already in effect and the sidebar catches up. Treating it as a failure would tempt the caller to roll back a write that is already correct.

### 4.4 Write budget against injection loops

At most 2 write attempts per turn and 10 per session (`PER_TURN_LIMIT` / `PER_SESSION_LIMIT` in `security::self_change`). The budget is charged **before** the prompt, so a denied attempt still counts — otherwise an injection loop could keep a human clicking Deny indefinitely. `find` consumes no budget and writes no audit line; a rejected write still writes one.

### 4.5 Secrets

The self-install schema has no `env` / `headers` field: a server that needs keys only returns `required_secrets` (names, never values). The only path that writes a secret is the panel + Key Vault (ADR-090 D4). A `catalog` entry whose `required_secrets` are unmet is never pushed by the Gateway, so such a server does not exist Agent-side — a known blind spot: a human must configure its key in the panel, and `find` cannot see it.

### 4.6 Invalid input is always an explicit error

An empty `find` query, `install_mcp` with neither `name` nor `spec`, `install_skill` with a missing path / a non-file / an oversized or non-UTF-8 file / a frontmatter `name` mismatch / a re-verification failure, and `uninstall_*` on a missing or non-uninstallable target (a packaged skill, a `catalog` MCP) — all return a structured error (`code` / `message` / `hint`) plus a next step ("call find with a keyword" / "turn it off in the panel"), never a silent degradation and never a guess at intent. A failed `install_skill` re-verification rolls back the file it just wrote.

---

## 5. Consequences

**Upside**

- One concept, one location: an Agent's own state lives entirely under `{work_dir}`, and an upgrade no longer deletes user data (the same principle ADR-111 established).
- One write path per field: name (`apply_name`), tool switches (`AgentToolsService`), skills (instance layer + single parser), MCP (`local` list) — shared by HTTP and the tool.
- Predictable authorization: writes prompt, reads do not, and no client-supplied flag can opt out.
- Reversible and audited: uninstall / rename / reinstall are inverses, and every write leaves a line in `self_change_log.jsonl`.

**Costs / known limits**

- Two layers mean one merged read; a same-name override must be reported explicitly, or "why didn't my edit take effect" becomes the next mystery.
- Instance-layer skills are unsigned and **cannot** satisfy a `capabilities.*.skills` declaration; the panel and every list must show the origin, or the reader cannot tell where the audit boundary is.
- A rename still needs one explicit Runtime → Node reprojection (§4.3), which is why the Runtime now also receives a node token (same trust domain: the Node already hands it the MQTT credential).
- The audit log is append-only JSONL and the panel does not display it in this round; it answers "what changed, can it be undone", not compliance archiving.

---

## 6. Migration and rollback

- **Drop the two old tools**: no shipped package declares them → **no migrator, no seed**; a stale name left in `agent_tools.json` is cleaned by the startup merge (the `codebase` precedent in `tools/builtin/mod.rs`). `default_enabled: false`: whoever needs it turns it on.
- **Reroute the skill landing place**: one line in `agent_skills_dir()` to `{work_dir}/skills`; skills already imported into the old package directory are cleaned by hand (the project is not shipped; ADR-111 D9 applies: no compatibility code, no migrator).
- **Rollback**: the whole commit reverts; the instance-layer directory does not affect package signing; at worst, deleting `{work_dir}/skills/` and `agent_mcp.json#local` by hand restores factory behaviour.
- **Red lines**: the only new interface is the Node-owned `POST /agents/{id}/identity/refresh` plus the `--node-token` passed at spawn; it is not inside either of `dev/ci.sh`'s Gateway segment enumerations (`/api/agents/{id}/`, `/api/nodes/{id}/`) and adds no Gateway route, so `http/permission.rs` needs no grading.

---

## 7. Verification (falsifiable checks)

- Upgrade an instance that holds an agent-authored skill: `{workspace}/skills/<name>/SKILL.md` is still there and the package skills were updated — otherwise D5 is not implemented.
- Import via `POST /skills/import`, then upgrade: the imported skill survives — otherwise D5's reroute is not landed.
- `GET /agents/{id}/skills` lists both layers and carries `origin` — missing either means D10 is not implemented.
- A client sending `allow_all_session: true` is still asked to authorize, and write actions are rejected in non-interactive mode — otherwise §4.2 is not landed.
- A write action times out as rejected when no human answers, and no path completes a write without authorization.
- `find` refuses an empty query, flags `truncated` past 10 hits, returns an empty array for 0 hits, and any query's result contains only hits.
- Repository grep: no second parser reads instance-layer SKILL.md (invariant 2).
- Rename with the Node unreachable: the name is written, `projection: "pending"` is reported, the audit line has `projection: "failed"`, and a later refresh catches the sidebar up (§4.3).
