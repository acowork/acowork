# ADR-125: The Unattended Task Chain — Per-Edge Dependency Gates and Deferred Acceptance

**Status**: Accepted (2026-11-29, settled by Nicholas: ① the switch lives on the dependency edge; ② its default is "unblock on submit"; ③ the setter is the creator of the *consuming* task (Agents included), and a human may flip it back at any time; ④ the goal is singular — the pipeline must run, so a chain may only be blocked by the approval that comes **after** every task is `submitted`, never before a task starts executing, which is why the creation-approval gate is abolished here as well)
**Revision**: 2026-12, confirmed by Nicholas — ④ is withdrawn and the creation-approval gate is restored (see §10). ①②③ and every dependency-side decision (D1–D4, D7–D10) stand unchanged.
**Date**: 2026-11-29 (revised 2026-12)
**Deciders**: Nicholas

**Related**:
- [ADR-102](./ADR-102-turnorigin-vocabulary-and-pm-dispatch-chain.md) (dispatch triggering and retry idempotence belong to the PM scanner; an empty `start_at` means unscheduled = never dispatched; this ADR reuses that wake-up chain and adds no new one)
- [ADR-117](./ADR-117-pm-storage-read-path-and-sqlite-triggers.md) (`props` holds the verbatim JSON plus projected columns; every field added here lives in `props`, so there is no schema change)
- [ADR-076](./ADR-076-multi-user-account-system.md) / [ADR-073](./ADR-073-agent-instance-identity-decomposition.md) (`created_by` identity; the quota counts per identity)
- Design 21 §4 (the six-state task machine and its "approval gate" clause — this ADR supersedes half of it), Design 27 §5.4 (the dispatch chain)
- Evidence: `core/acowork-pm/src/store/sqlite/business.rs`, `core/acowork-pm/src/store/sqlite/mod.rs`, `core/acowork-pm/src/store/rules.rs`, `core/acowork-pm/src/api/tasks.rs`, `core/acowork-pm/src/dispatch.rs`

> The Chinese document is the source of truth; the English counterpart is maintained in the same commit.

---

## 1. Decision summary

### 1.1 In one sentence

**A dependency is an ordering of deliverables, not an approval state: a `blocks` edge unblocks its consumer as soon as the upstream reaches `submitted` (`unblocks_on: submitted`, the default), and only an edge explicitly written `approved` waits for a human; the human checkpoint collapses to the single place `submitted → done`, and rejecting an upstream automatically demotes and re-queues the `submitted` tasks that were built on it.** *(Revised 2026-12, §10: the dependency half stands; "the checkpoint collapses to one place" is withdrawn — approval-to-start on newly created tasks is restored as a pre-flow, batchable checkpoint.)*

What this ADR actually changes, in one line: **the number of human clicks per chain does not change (an N-task chain is still N approvals) — only their position moves, off the critical path and onto a side branch.**

### 1.2 Why this decision exists

Agents work 7x24; the human who approves does not. The evidence shows **three** gates blocking the pipeline, not the one that is visible:

| # | Gate | Evidence | Effect |
|---|---|---|---|
| A | Creation approval | `create_task_as` writes `review_status=pending` for Agent-created tasks (`store/sqlite/business.rs:518`); the dispatch candidate set filters it out (`store/sqlite/mod.rs:545`); `claim` returns 409 through `ensure_creation_approved` (`store/rules.rs:75`) | An Agent-created task is **neither dispatched nor claimable** until a human clicks "approve to start". **Kept** (§10): this gate sits before the flow starts and is batchable, so it never stalls the chain — only gate B was on the critical path |
| B | Dependency gate | the predicate `upstream.status ∈ {Done, Cancelled}` is implemented **twice**: `compute_blocked_by` (`business.rs:1008`, serving claim / `is_blocked` / `only_blocked`) and `dispatch_blocked` (`mod.rs:460`, serving the dispatch scanner) | Upstream unaccepted ⇒ downstream never starts |
| C | Result acceptance | the only path `submitted → done` is a human calling `POST /tasks/:id/review` (`api/tasks.rs:280`; MCP exposes no review) | N clicks pile up at the end of every chain |

Because `Done` can only be produced by gate C, gate B pushes *human acceptance* into the **execution critical path**; gate A adds another click in front of it. A chain of N tasks costs a human up to **2N** clicks, every one of them before an Agent may start — the root cause of "Agents cannot run 7x24".

Two implementation facts determine the shape of the solution:

1. **Gate B has two copies of its predicate.** Changing only the claim path fails silently rather than loudly: the task looks unblocked on the board while nobody wakes the downstream Agent. Any implementation of this ADR MUST change both (D3).
2. **`cancelled` is terminal** (`types.rs:179` has no successors), while `rejected → pending → in_progress` are existing legal transitions. Invalidation therefore propagates through `rejected`, never through `cancelled`.

### 1.3 Key decisions (D1–D13)

| # | Decision | Outcome |
|---|---|---|
| D1 | Switch location | The **dependency edge**, not the task: `Dependency { task_id, kind, unblocks_on }`. One upstream may be "deliverable enough" for consumer B and "must be read by a human" for consumer C (a release/acceptance node); a task-level boolean is ambiguous with more than one consumer |
| D2 | Default | `#[serde(default)] unblocks_on = Submitted`. **The default is "unblock on submit"** — this behaviour change is the decision itself, not a compatibility gap: a chain silently stalling because somebody forgot a flag is less acceptable than defaulting open (fail-open on *starting* work). Rows without the field are read as `Submitted` after the upgrade |
| D3 | One predicate | `store/rules.rs::dependency_satisfied(upstream, gate)` is the **only** implementation; `compute_blocked_by` and `dispatch_blocked` call it (removing the duplicated implementation found in §1.2.1 as a side effect) |
| D4 | No preemption | The gate is evaluated **once, on entering `in_progress`**. An upstream that later regresses (`submitted → rejected`) does not drag a running task back; invalidation propagation is D9's job, not the predicate's |
| D5 | ~~Creation-approval gate abolished~~ **withdrawn by §10** | The gate is restored: agent-created tasks land with `review_status=Pending` and are neither dispatched nor claimable until a human approves (in bulk, if desired). Human-created tasks still get `NotRequired` |
| D6 | `review_status` means one thing → **revised to two-phase** | The field again carries two meanings, disambiguated by `status`: `pending` on a `pending` card = awaiting approval-to-start, `pending` on a `submitted` card = awaiting acceptance. `pm_list_tasks(review_status=pending)` needs a `status` filter to answer the acceptance backlog |
| D7 | Edges that cannot be bypassed | When the upstream `type ∈ {checkpoint, bug}`, an edge pointing at it MUST be `approved`; writing `submitted` returns 400. The test reuses the existing `TaskType::requires_review()` (`types.rs:206`, previously unconsumed) — a checkpoint exists precisely to be a human checkpoint; bypassing it deletes it. Hook point: edge rules already have a single entry, `store/rules.rs:138 normalize_dependencies` (shared by the create and update write paths), but the check needs the upstream's `type`, so it is evaluated inside the graph-validation step `store/sqlite/mod.rs:371 validate_dependency_graph` — never duplicated across `create` and `update` |
| D8 | Consumed-version snapshot | `Task.consumed_inputs: Vec<{ task_id, submitted_at }>`, written **at claim** for every upstream with `unblocks_on=submitted`. `submitted_at` is refreshed on each submit and is therefore a natural submission generation; without it the question "did this consumer read upstream v1 or v2?" is unanswerable and the only remedy is re-reviewing the whole chain |
| D9 | Rejection cascade (graded, never silent, never destructive) | When a human rejects a `submitted` task, take one transitive closure along `unblocks_on=submitted` edges (BFS) and act per downstream state — table in §4.2. Core: a `submitted` downstream is auto-demoted `submitted → rejected` and marked `basis_invalid`; an `in_progress` one is only marked, not interrupted; a `done` one is only marked, never reopened |
| D10 | Re-driving reuses the dispatch chain | When the upstream **submits again**, any downstream with `basis_invalid.upstream == this task` and `status == rejected` goes back to `pending` plus `clear_dispatch_generation()`; the existing scanner then wakes it per D5. **No new wake-up mechanism** (aligned with ADR-102 D5: dispatch triggering belongs to the scanner) |
| D11 | Brake and quota | What replaces gate A: ① a human `cancel` / `reject` closes the execution session (existing `close_task_context_if_terminal`, `api/tasks.rs:436`, terminal set `done/rejected/cancelled`) — the immediate brake stays in human hands; ② new `PmConfig.max_agent_tasks_per_day` (default **200** per project per 24h, counting **Agent-created tasks only** — humans are never limited; `0` disables it), returning **429** `task_quota_exceeded` when exceeded. 429 rather than 409 because this is "slow down", not "state conflict": the caller should back off, not change status. Counting agents only because the quota exists to bound a 7x24 loop, not a person typing — this is what stops "500 tasks spawned overnight burning budget" |
| D12 | Visibility | Desktop: the dependency list shows each edge's unblock condition; the review card shows "this approval/rejection affects N downstream tasks built on unaccepted output"; `basis_invalid` is an explicit badge on the card. The dispatch brief (`dispatch.rs:70`) gains one line: the upstream is not yet accepted, your output may need rework |
| D13 | Fix two existing contract lies | ① the `pm_submit_task` manifest description claims "otherwise auto-approved → done" while **no** auto-approval path exists (`grep review_task` call sites: `api/tasks.rs:280` plus tests only) — rewritten to the real semantics per D6; ② tool docs call `review_status=pending` "the approval backlog" when it only ever matched the creation backlog — the claim becomes true only after D6 |

### 1.4 Invariants (MUST / MUST NOT)

1. The only precondition for entering `in_progress` is "the upstream produced something", **not** "the upstream was accepted" — unless that edge explicitly says `approved`.
2. ~~The human checkpoint is **unique**: `submitted → done`.~~ **(revised by §10)** There are two human checkpoints with different jobs: approval-to-start on a `pending` card (before the flow runs, batchable, off the critical path) and acceptance `submitted → done` (a side path that is never a dependency-release condition). A **third** pre-execution gate MUST NOT exist (timeout auto-approval and self-approval remain on the forbidden list).
3. **Fail-open on starting work, fail-closed on accepting it**: `done` comes only from a human, and MCP MUST NOT expose a review capability.
4. Invalidation MUST be visible: output invalidated by an upstream rejection MUST carry `basis_invalid` and MUST NOT be silent.
5. Delivered work MUST NOT be silently revoked: a `done` downstream is only marked; reopening is a human click.
6. `cancelled` MUST NOT be used to express invalidation (terminal, irreversible).
7. The cascade MUST be idempotent: rejecting the same upstream twice produces no second wave of state writes or activity entries.
8. `checkpoint` / `bug` upstreams MUST NOT be bypassed by a `submitted` edge (D7).
9. The dependency predicate MUST exist in exactly one function (D3); a second `Done | Cancelled` literal is a regression.

---

## 2. Clauses superseded or corrected

| Clause | Disposition |
|---|---|
| Design 21 §4 "approval gate: a task with `review_status=pending` MUST NOT enter `in_progress`" | **Abolished** (D5). The paragraph and the state-diagram note ("an Agent's `review_status=pending` needs human approval to enter the flow") are rewritten accordingly |
| Design 21 §4 "creation approval: approve flips `review_status` only, `status` stays `pending`" | **Abolished** (D6: `review_status` never appears in the `pending`-approval sense again). The `status == Pending` branch inside `review_task` is deleted |
| Design 21 §4 diagram edge `pending --> in_progress: requires review_status≠pending` | Rewritten to "requires dependencies satisfied, per the edge's `unblocks_on`" |
| `pm_submit_task` manifest description "otherwise auto-approved → done" | Rewritten (D13①) |
| The `409 review_not_approved` branch in `pm_claim_task` docs and the dispatch brief | Deleted; `409 dependency_not_satisfied` stays (D12) |
| Desktop's "approve to start" button and optimistic update keyed on `pending + review_status=pending` (`pm-types.ts:309`, `boardStore.ts:243`, `TaskEditDialog.tsx:769`, `TaskListView.tsx:883`, `TaskStatusMove.tsx:15`) | Dead code, deleted in this change |
| `TaskType::requires_review()` (a dead function) | Given a real consumer by D7 |

---

## 3. Rejected alternatives

| Candidate | Why rejected |
|---|---|
| Timeout auto-approval (`submitted → done` after N hours) | Approval becomes a lie: a human click no longer means "I looked". A silent fallback hiding an unsafe state |
| An Agent approving its own submission / an upstream declaring "I passed acceptance" | Self-granted authority. The acceptance gate exists precisely to forbid the accepted party from accepting itself |
| A task-level boolean (the original proposal) | Wrong granularity (D1). Kept as a possible "default inherited by new edges" UX sugar, deliberately not built now (YAGNI: chains are usually created in one pass, so edges can state their gate at creation) |
| A global "treat `submitted` as satisfying every dependency" switch | Cannot express "this one edge must wait for acceptance"; a release gate would be silently released |
| Drop `submitted` and split into orthogonal "execution axis + acceptance axis" fields | The cleanest semantics (`done` today conflates "finished" with "accepted", which is the root disease), but it moves the four board columns, `review_status`, the MCP vocabulary and the whole Desktop surface. **Deferred**; D3's single predicate is forward-compatible — later only `status == Submitted` inside it becomes `acceptance == Pending`, with no user-visible change |
| Auto-`cancel` downstream tasks during the cascade | `cancelled` has no successor state: it converts recoverable rework into irreversible destruction |
| Interrupting an `in_progress` downstream during the cascade | PM cannot reliably interrupt a running turn; interrupting saves tokens but not risk, and it adds a second cross-service write path |

---

## 4. Precise semantics

### 4.1 The unblock predicate (single implementation)

```rust
// store/rules.rs
pub fn dependency_satisfied(upstream: Option<&Task>, gate: DependencyGate) -> bool {
    let Some(u) = upstream else { return true };        // upstream deleted: not blocking (as today)
    match u.status {
        TaskStatus::Done | TaskStatus::Cancelled => true,
        TaskStatus::Submitted => matches!(gate, DependencyGate::Submitted),
        _ => false,                                      // pending / in_progress / rejected
    }
}
```

- Upstream deleted: satisfied (unchanged from today; deleting a task MUST NOT lock its dependents forever).
- Upstream regressed to `rejected`: **not** satisfied — but that only affects dependents that have not started (D4); started ones are handled by D9.

### 4.2 The cascade when a `submitted` task is rejected (D9)

Closure = transitive BFS along edges with `kind=blocks && unblocks_on=submitted` (graph size: hundreds of tasks per project, so computing it once per write is acceptable; it MUST NOT be recomputed on list read paths).

| Downstream state | Action | Status write | Why |
|---|---|---|---|
| `in_progress` | set `basis_invalid` + activity entry + group-chat summary | none | Do not interrupt a running turn; the cost bound is one task's runtime |
| `submitted` | set `basis_invalid` + **`submitted → rejected`** + activity entry (actor `system:upstream_rejected`, body carries the upstream `task_id` and a machine-readable reason) | yes | Leaving it `submitted` puts a row in the review queue that looks approvable while resting on rejected output; `rejected` is legal, non-terminal and re-openable |
| `done` | set `basis_invalid` + activity entry + notification | none | Delivered work is not silently revoked; `done → in_progress` is a human click |
| `pending` | none | none | §4.1 already holds it; it waits for the upstream's new submission |

Downstreams behind an `approved` edge are outside the closure — they never started.

**Idempotence**: when `basis_invalid.upstream` already equals this upstream and the state is already `rejected`, short-circuit: no second write, no second notification.

### 4.3 Re-driving (D10)

On the upstream's new `submit` (inside `submit_task`, same write): for every downstream with `basis_invalid.upstream == this task && status == rejected`, apply `rejected → pending` + `clear_dispatch_generation()` + clear `basis_invalid`. The scanner then wakes the downstream Agent under its existing rules (`status=pending AND dispatched_at IS NULL AND start_at<=now AND assignee` is an Agent), with the brief stating "the upstream resubmitted, redo against the new version".

The `in_progress` / `done` tiers keep their `basis_invalid` — the former's output was built on the old version, the latter is delivered; each clears on its next `claim` / on a human reopen.

### 4.4 Who sets the edge, and what is audited (D1/D12)

- `unblocks_on` is written by the **creator of the consuming task** via `pm_create_task` / `pm_update_task(depends_on)`; Agents and humans have equal rights (settled point ③). Rationale: the party paying for rework decides the risk, and the write itself is an auditable claim — "downstream may build on my unaccepted output".
- A human MUST be able to flip it back to `approved` in Desktop at any time; flipping an edge only affects dependents that have **not yet** entered `in_progress` (D4).
- Upstream `type ∈ {checkpoint, bug}` ⇒ the edge is forced to `approved` at create/update, else 400 (D7).
- Quota exceeded (D11): **429** `task_quota_exceeded` whose text carries the limit and the current count; never a silent truncation, never "created but not dispatched".

### 4.5 Exact failure semantics

| Situation | Behaviour |
|---|---|
| A downstream write fails mid-cascade | Completed writes stay; the failure is logged with `tracing::error!` plus one "cascade incomplete" group-chat summary. The rejection itself MUST NOT be rolled back (the human's authoritative write wins) |
| Scanner unavailable during re-drive | The task is already back to `pending` with its generation cleared; the scanner catches up on the next tick. No compensation logic |
| Upstream deleted while a downstream carries `basis_invalid` | §4.1 judges it satisfied; the mark stays (it is a historical fact, not a gate condition) |

---

## 5. Consequences

**Upside**

- The pipeline no longer waits for a human: every Agent on the chain runs to `submitted` back to back; human clicks drop from "2N before starting" to "N after finishing".
- Two checkpoints collapse into one (`submitted → done`), `review_status` is unambiguous, and the acceptance backlog query becomes real (D6/D13②).
- The duplicated dependency predicate is removed (D3) — an existing architectural defect fixed as a side effect of this change.
- Invalidation is visible and recoverable: `basis_invalid` + activity stream + group chat, three records, nothing silent.
- Forward-compatible with the execution/acceptance axis split (§3 last row).

**Cost / known limits**

- **The approval backlog does not disappear, it only leaves the critical path**: the human faces N `submitted` tasks the next day, not zero. Batch approval (one click per chain) is a follow-up UI item, out of scope here.
- Rejection becomes more expensive: rejecting A used to redo A alone; now A's unaccepted dependents are re-driven too. That is the price of fail-open, recorded as accepted risk.
- One wasted round of output for `in_progress` dependents (D9 first row).
- With gate A gone, an Agent-created task starts immediately and the human loses the "look before it runs" moment; the replacement controls are D11's two (session-level immediate brake + daily quota). The 200/project/day default is a decided value, not a measured threshold.
- `basis_invalid` is a new persisted field that is worthless if the panel does not show it — D12's frontend leg MUST land in the same slice as the backend leg, otherwise the cascade degrades into log-only silence.

---

## 6. Migration and rollback

- **No schema change**: `depends_on` and the new fields live in the verbatim `tasks.props` JSON (ADR-117) and are readable through `#[serde(default)]`.
- **One-shot semantic backfill** (`PmMaintenance` in `store/sqlite/mod.rs`, following the `backfill_start_at` precedent): `UPDATE tasks SET ... WHERE status <> 'submitted' AND review_status = 'pending'` → `review_status='not_required'`. Rationale: after D6, `review_status=pending` means exclusively "submitted, awaiting acceptance"; legacy "approve to start" rows would otherwise pollute the acceptance backlog. The product is pre-launch, so per ADR-111 D9 / ADR-124 §6 the discipline is **backfill, not compatibility branches** — no dual-interpretation logic in the code.
- **Behaviour that changes on upgrade** (intentional, MUST be in the release notes): ① existing Agent-created tasks sitting at `review_status=pending` are dispatched without a human click; ② existing `blocks` edges unblock on `submitted`. To keep a particular chain held, flip that edge to `approved` before upgrading.
- **Rollback**: revert the commit — new fields are ignored by `serde(default)`, edges fall back to "wait for `Done`", the creation-approval gate returns, `basis_invalid` / `consumed_inputs` become harmless redundant fields. Nothing is destroyed, so no rollback script exists.

---

## 7. Verification (falsifiable criteria)

- Default unchanged: the existing `409 dependency_not_satisfied` case (`mcp/mod.rs:2795`) **stays green** when the upstream is merely `submitted` and the edge is explicitly `approved`; if not, D2/D7 did not land.
- **The dispatch leg**: after the upstream submits, the downstream both claims successfully *and* appears in `dispatch_due_ids` within the same tick. Verifying only the claim cannot catch the duplicated predicate of D3 — this ADR's number-one trap.
- D5: an Agent-created task is dispatched and claimed with no human click at all (the legacy assertion `mcp/mod.rs:784` expecting `review_status=pending` is rewritten per D6).
- D6: after `submit`, `review_status=pending`; `pm_list_tasks(review_status=pending)` returns exactly the `status=submitted` set.
- D7: a `submitted` edge pointing at a `checkpoint` → 400; one pointing at a `task` → 201.
- D9: one case per tier — `in_progress` marked only, `submitted` auto-`rejected`, `done` marked only, `pending` untouched; rejecting the same upstream twice adds no activity entries and no state writes.
- D10: after the upstream resubmits, the demoted downstream is back to `pending` with `dispatched_at` null and is woken on the next tick (end-to-end assertion: "the Agent receives a second brief").
- D11: quota exhaustion returns **429** `task_quota_exceeded` and leaves existing tasks untouched; human-created tasks are exempt. Implemented (`create_task_as` in `business.rs`, config field `PmConfig.max_agent_tasks_per_day`).
- Red line: `grep -rn "TaskStatus::Done) | Some(TaskStatus::Cancelled)" core/acowork-pm/src` yields at most 1 hit (§1.4 invariant 9); registered in `dev/ci.sh`'s `run_all_redlines`, never in a single mode (CONTRIBUTING discipline).
- Contract text: the `pm_submit_task` description no longer says "auto-approved"; the dispatch brief no longer mentions `review_not_approved`.
---

## 8. Layer assignment (data model → middleware → business module)

Every new piece of code in this ADR has exactly one home, dependencies point inward only, and neither the middleware nor the business layer may re-derive the gate predicate.

| New artifact | Layer | Location | Why there |
|---|---|---|---|
| `DependencyGate`, `Dependency.unblocks_on`, `Task.consumed_inputs`, `Task.basis_invalid` | data model | `core/acowork-pm/src/types.rs` | pure data; the file imports only `chrono` / `serde` / `uuid` / `indexmap` plus `PmError`, never store / api / mcp |
| `dependency_satisfied()`, `edge_gate_allowed()`, `cascade_action()` | data model (pure rules) | `core/acowork-pm/src/store/rules.rs` | no I/O, reads only `types` and `PmError`; same layer and style as the existing `validate_transition` / `normalize_dependencies`, hence unit-testable without a database |
| The three gate sites (`claim_task` / `compute_blocked_by` / `dispatch_blocked`) | data model (contract + persistence) | `store/contract.rs` + `store/sqlite/` | the predicate MUST have one implementation (§1.4 invariant 9); `api/`, `mcp/` and `dispatch.rs` never re-derive it |
| `cascade_action()` (the D9 four-bucket table) | data model (pure rule) | `core/acowork-pm/src/store/rules.rs` | status in, action out, no I/O — so the bucket boundaries are unit-testable without a database (`cascade_action_is_the_four_bucket_table`). Encoding the policy in the persistence module means it can only be verified by actually rejecting something |
| `propagate_rejection` / the D10 re-drive | data model (**inherent** methods) | `store/sqlite/business.rs` (`impl SqlitePmStore`) | multi-record writes belong in the store (in a handler this degrades into N store calls with no ordering guarantee). Deliberately **not** on the `PmStore` trait: they are internal consequences of a rejection / submission on this backend, not capabilities the service offers — putting them on the contract would invite callers to invoke each one separately. ADR-117 gives SQLite a single backend, so there is no second implementation owed |
| The dispatch brief text and the `pm_*` manifest descriptions | middleware | `dispatch.rs` / `mcp/manifest.rs` | Agent-facing contract text, no domain rules |
| The unblock-condition picker, the `basis_invalid` badge, the blast-radius hint | business module (frontend) | `apps/acowork-desktop/src/lib/pm-types.ts` (type mirror) → `stores/pm/*` → `views/pm/*` | the frontend obeys the same layering: types → store → views, and a view MUST NOT re-interpret gate semantics |

Two rules for landing it:

1. **D7 splits in two**: the decision (pure) in `store/rules.rs`, the data access (reading the upstream `type`) in the existing `store/sqlite/mod.rs:371 validate_dependency_graph` — the same split the codebase already draws between `normalize_dependencies` (pure) and `validate_dependency_graph` (I/O). The rule MUST NOT be written twice, in `create` and in `update`.
2. **A known residual violation that this ADR does not widen**: the dispatch candidate policy (status / attempts / assignee / priority) still lives as SQL in `store/sqlite/mod.rs:664 dispatch_due_ids` and is restated by the re-checks in `dispatch.rs:190`–`235` (cause: the non-reentrant lock, see the note at `mod.rs:662`). This change deletes only the `review_status != Pending` clause; the duplication keeps its present shape, and untangling it is a separate refactor.

---

## 9. Implementation status (verified against the code, 2026-11)

Decision-by-decision. **What is not landed says so here instead of reading as done.**

| Decision | Status | Where |
|---|---|---|
| D1 per-edge switch `unblocks_on` | ✅ landed | `types.rs` (`DependencyGate`, default `Submitted`), both `manifest.rs` schemas |
| D2 submission releases by default | ✅ landed | `store/rules.rs:dependency_satisfied` (the only predicate) |
| D3 the dispatch leg moves with it | ✅ landed | `store/sqlite/mod.rs:dispatch_blocked` calls the same predicate; the duplicate implementation is gone |
| D4 no preemption | ✅ landed | the predicate reads status only when claim / dispatch is decided; no rollback action |
| D5 creation gate removed | ↩ **reversed by §10 (2026-12)** | `ensure_creation_approved` restored as the single creation gate; `create_task_as` writes `Pending` for agent-created tasks again; the dispatch scanner filters `review_status != Pending` again |
| D6 `review_status` meaning collapsed | ↩ **reversed by §10** | the field is two-phase again (`status` disambiguates); `migrate_submission_only_review_status` replaced by the reverse backfill `migrate_restore_creation_review` (agent-created, still `pending`, wrongly `not_required` → `pending`; `meta`-marker idempotent) |
| D7 no `submitted` edge into a checkpoint/bug | ✅ landed | `store/rules.rs:edge_gate_allowed` + `validate_dependency_graph` (reads the upstream `type`) |
| D8 consumed-version snapshot | ✅ landed | `claim_task` writes `consumed_inputs` |
| D9 rejection cascade (four buckets) | ✅ landed | `propagate_rejection` (inherent); the blast radius is written back onto **the card the human rejected** as an activity entry |
| D10 re-drive | ✅ landed | `rearm_invalidated_consumers` (inherent), triggered from `submit_task`; waking the assignee still belongs to the scanner |
| D11 quota + session brake | ✅ landed | `PmConfig.max_agent_tasks_per_day` (default 200, agents only, `0` disables) → **429** `task_quota_exceeded`; `close_task_context_if_terminal` was already there |
| D12 visibility | ⚠️ partial (the blast radius is computed **once at the board level**, never inside a card) | each dependency renders as a row (upstream status + a `Switch` for that edge's gate — the default state is a visible control too, and the D7 forced edges are disabled with a reason), the board's review card shows the **rejection blast radius**, the activity stream records the cascade summary — all landed; the `basis_invalid` **badge on the card** is not (it is visible in the activity stream and in `pm_get_task`). Left as a separate small slice |
| D13 contract text fixes | ✅ landed | `pm_submit_task` / `pm_create_task` / `pm_claim_task` / `pm_list_tasks` descriptions now match the implementation; the dispatch brief says "prerequisites count as met once submitted, your output may be reworked" |
| §7 red line | ✅ landed | `dev/ci.sh:run_pm_dependency_gate_redline` (≤ 1 gate implementation; the creation gate must not come back), wired into `run_all_redlines` |

**In effect on upgrade** still applies (§6): agent tasks sitting in `review_status=pending` become dispatchable the moment the new binary starts. To protect a chain, flip its edges to `approved` before upgrading.

---

## 10. Revision (2026-12): the creation-approval gate is restored

### 10.1 Where the diagnosis went wrong

The original problem was exactly one thing: **the dependency gate (gate B) waited on post-acceptance `done`, putting human review on the execution critical path**, so a chain stalled at its first `submitted`. The fix — move the release condition onto the dependency edge (D1–D4) — was correct and all of it stands.

The error is decision ④, which generalized the goal into "nothing may block before execution" and tore down gate A (creation approval) with it (old D5). That conflates two kinds of gate:

- **Creation approval sits before the task flow starts.** The PM creates the cards in bulk, a human approves the batch in one action, and only then does the flow run — it never occupies the critical path, and N clicks collapse into one bulk operation. This is compatible with 7x24.
- **Acceptance approval sits in the middle of the task flow.** Making *that* a dependency-release condition is what stalls a pipeline — the actual disease.

The consequence of removing gate A: the moment the PM created a task, Bots started executing, and a human had **no chance to review the task itself** — title, acceptance criteria, whether the declared dependency is real. D11's quota and session brake are damage control, not a checkpoint.

### 10.2 What changed / what did not

| Item | Disposition |
|---|---|
| D1–D4 (edge-level `unblocks_on`, submit-unblock default, single-source predicate, no preemption) | **Unchanged** — this is the actual cure for the stall |
| D5 (creation gate abolished) | **Withdrawn.** `create_task_as` writes `review_status=Pending` for agent-created tasks again (human-created stays `NotRequired`); `claim_task` / `update_task(status→in_progress)` call `ensure_creation_approved` again (409 `review_not_approved`); the dispatch candidate set filters `review_status != Pending` again |
| D6 (`review_status` single meaning) | **Withdrawn.** The field is two-phase again, disambiguated by `status` (see the revised D6 row in §1.4); the D6 backfill is replaced by a **reverse backfill** (`migrate_restore_creation_review`: agent-created cards still sitting `pending` with `not_required` — cleared by the wrong migration — re-enter the gate; human-created cards and anything already in flight are untouched) |
| D7–D10 (checkpoint-forced edges, snapshot consumption, reject cascade, re-drive) | **Unchanged.** A cascade-reopened, re-scheduled downstream does not need re-approval to start — creation approval says "this card may be worked", once is enough; the re-arm in `rearm_invalidated_consumers` is what clears it on reject→re-schedule |
| D11 (quota + session brake) | **Kept**, repositioned from "the substitute for gate A" back to "an independent anti-spam defence" |
| D12 (visibility) | The approve-to-start affordance returns (board / list / dialog, all through the single `needsHumanReview` source), plus **bulk approve** on the list batch bar — the precondition for gate A not clogging the flow |
| D13② (`review_status=pending` = acceptance backlog) | Withdrawn: it is the acceptance backlog only when combined with `status=submitted` |
| §7 red line | Inverted: from "ban `ensure_creation_approved`'s return" to "the creation gate must stay a single pure function, called by both `in_progress` write paths, and the dispatch candidate set must not lose the filter" |

### 10.3 Invariants added by the revision

1. Creation approval blocks cards that are **not yet approved to start**, not "once in a lifetime":
   - An **already-approved** card (`review_status=Approved`) that is later result-rejected and reopened, and cascade re-schedules (`rearm_invalidated_consumers` → `NotRequired`), do **not** re-enter the gate.
   - A **creation rejection** (never submitted, `submitted_at` is `None`) reopened via `rejected → pending` resets `review_status` to `Pending` and **re-enters** the gate — a repaired card must be re-approved (pairs with MCP G1-c allowing the dispatcher to edit and re-queue).
2. "Acceptance never unlocks a dependency" cuts both ways: **creation approval never participates in dependency evaluation** — whether a task is blocked depends only on upstream `status` and the edge's `unblocks_on`, never on whether the upstream was ever approved.
3. Bulk approve is the gate's **obligatory companion**: a creation gate without a bulk entry is a disguised 2N-click process. The design is accepted only as "two checkpoints, one of them batchable".
