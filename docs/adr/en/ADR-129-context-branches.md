# ADR-129 Context Branches: Active Archiving, Job Unification, Archive Cards

- **Status**: Accepted
- **Date**: 2026-02-15
- **Decision makers**: Architecture group
- **Supersedes**: ADR-032 (the `context_recall` entry point and budget); the subagent design's `RetainedContext` side ledger and its "results stay resident" behaviour
- **Amends**: ADR-061 §13.2 (invariant wording)
- **Related**: ADR-082 (session SQLite side ledger), ADR-101 (Memory service boundary), ADR-106 / ADR-107 (round projection and chat bubbles), ADR-126 (shell soft-yield)

## Context

The runtime carried three unrelated ways of "not blowing up the context window": L1–L5 tiered compression,
ADR-032's `context_recall`, and the subagent `RetainedContext`. All three fold up history that is finished but
may still be asked about, and each pays its own price: compression rewrites O(span) in place with fidelity
decided by the summariser; recall is bound one-to-one to compression artifacts; subagent results live on as
`User` notice rows that never leave the context.

What none of them solved is **semantics**. Compression is **passive**: it only knows the context is nearly
full, not that a piece of work has ended. Archiving is **active**: a bounded, self-contained phase of work —
structurally the same thing as one subagent task — is worth folding up once it is over. So archiving is not
triggered by a threshold: the model calls it, guided by the prompt.

## Decision

### 1. Archiving is a tool the model calls; the tool calls no model

`context_archive` is one tool call, and its `goal` / `conclusion` / `evidence` arguments **are** the archived
artifact. The tool only runs a file and index transaction: **it calls no model, writes no summary, picks no
boundary**. The runtime does not archive on the model's behalf at a threshold either — that would degrade
"when to fold" back into compression's passive semantics and add an implicit LLM call with more cost and more
variance.

### 2. The index and the projection change only at archive time

The index (`index.jsonl`) and the projection (the catalog the model reads) sit at the **front** of the context.
Every change to them invalidates the prompt cache from that line onward. Therefore:

- **A subagent finishing writes no index row and re-renders no projection**; it appends one notice line to the
  trunk, in order;
- **Archiving does one index-related thing**: append the `J-*` accumulated since the last archive together with
  this `B-*`, in one go;
- Within one archive cycle the index grows at most once and the projection is re-rendered at most once.

### 3. Storage: archiving MOVES the span out of the log

- Archiving really does move that stretch of the context: the audit copy goes to `branches/B-*.jsonl` first,
  then `conversations/{sid}.jsonl` is truncated at `keep_from_offset`. Afterwards the log holds only what is
  **not** archived, and the branch files are the single copy of the archived span, not a duplicate of it.
- So the two sides are strictly linear and never interleave: **every archive happened before everything the log
  still holds**. That one sentence is the whole composition rule — no anchors, no boundary inference, no dedup —
  and a live session and a re-opened historical one take the same read path.
- Truncation invalidates the ADR-106 D4/D5 round-projection positions (`RoundRecord.user/answer` are indices
  inside that one file). One place owns that consequence, `ConversationWriter::truncate_front`: it rebuilds the
  log index, deletes the `{sid}.jsonl.rounds` side table so the next read rebuilds it from the surviving rows,
  and clears the compaction offset. That is why truncation is the **last** step of the archive transaction.
- The archived span is **taken from the in-memory trunk** (the window threshold guarantees it is in memory);
  nothing reads the whole log.
- Branch storage is a separate directory that does not affect the log:

```
{work_dir}/conversations/
  {session_id}.jsonl            # the un-archived log, append-only (archiving drops its prefix)
  {session_id}/
    index.jsonl                 # one line per branch, append-only; its window is what the model sees
    branches/B-00007.json       # the model's own text: {goal, conclusion, evidence[]}
    branches/B-00007.detail.md  # rendered view (for humans; never parsed back)
    branches/B-00007.jsonl      # verbatim audit copy of the archived span
    jobs/J-00003.jsonl          # a job's request and result, verbatim
    jobs/J-00003.result.json    # the subagent's own text: {goal, conclusion, evidence[], quality}
    jobs/J-00003.result.md      # rendered view
```

### 4. The structured contract (one schema, three users)

```json
{ "goal": "what this stretch was for", "conclusion": "outcome, decisions, open items", "evidence": ["location — concluding fact"] }
```

- `goal`: the phase's objective, one paragraph.
- `conclusion`: outcome, decisions, open items; one sentence each.
- `evidence`: **concluding facts with a location**; every entry carries a locator (`path:section/function`, a
  backticked command, a line number) and states what changed / what was verified / what is missing — never the
  research or the analysis. Intermediate steps may be omitted because the verbatim text is in the audit copy.
- `brief` is composed by code as `goal → conclusion`; the model writes no template. Cap 512 characters,
  **reject, never truncate**.

`context_archive`'s three arguments are this schema, a subagent's final answer is this same schema, and both
share one validator: all three fields non-empty, at least one `evidence` entry, every entry carrying a locator.
**No text or heading matching**, hence no multilingual problem; the rendered `.detail.md` / `.result.md` follow
the session language and are never read back. The only text rule rejects process narration (marked
`quality: verbose`, never rejected); a forced landing that is not valid JSON becomes `quality: unstructured`
with the brief falling back to the first line, and content is never lost.

### 5. The archive transaction (no model call)

1. Preconditions: the session has a trunk, at least one complete round trip, and no round in flight. Otherwise
   return a failure text and let the model keep working.
2. Validate the three arguments; on failure **nothing on disk changes**.
3. Write `branches/B-NNNN.json` and `branches/B-NNNN.detail.md` → fsync.
4. Take the span from the in-memory trunk and write `branches/B-NNNN.jsonl` (audit copy) → fsync.
5. **Commit point**: one append of the index rows — the not-yet-indexed `J-*` (in completion order) first, this
   `B-*` last — one fsync.
6. At the end of the tool round (`apply_branch_commits`, before this round's result rows are written): the log
   drops the archived span with `truncate_front(keep_from_offset)` → fsync — no anchor row, no boundary
   inference, the log simply holds what is not archived; the in-memory trunk is cleared to
   `[system head] + [projection]`; then the `archive_complete` doorbell goes out (payload carries only
   `branch_id`, QoS 1, not retained) — a surface **re-reads** on it, never appends.
7. The round's own `context_archive` `tool_result` row is not written: the card *is* that row, and keeping it
   would leave an orphan result paired with a `tool_call` that was truncated away. The model still gets the
   result through history.

Crash safety: between 3 and 4 → detail without original, not indexed, left on disk with a warning; between 4 and
5 → both files but no index row, healed into one when the session opens (brief composed from `conclusion`,
`evidence` from the `.json`); after 5 → consistent; step 6 unfinished → the next open re-renders the projection
from the index and replays the log tail, losing nothing.

### 6. The job (subagent) unification

One subagent task **is** one archivable stretch of work; only its boundary is drawn explicitly by the parent:

- **While running**: the subagent works within its own context budget (goal-driven checkpoint trimming plus a
  150 KB cap on total tool results). Nothing about it reaches the index.
- **When it finishes** (not when archiving happens): allocate `J-NNNN` and write `jobs/J-NNNN.jsonl`,
  `jobs/J-NNNN.result.json`, `jobs/J-NNNN.result.md`. Everything the index needs is already there; the index row
  is a deterministic function of `.result.json`.
- **The trunk gets one line**: `[subagent finished] J-00003 · brief` — no index write, no projection re-render.
- **At archive time** the not-yet-indexed `J-*` are appended together with this `B-*`.
- `context_recall` serves both index rows and `jobs/*.result.json`, so a job is retrievable the moment it ends.

The output contract is enforced by prompt **and** spawn parameters: the subagent system prompt fixes the JSON
answer shape, and the `context_subagent_spawn` `prompt` parameter description requires the caller to state the
goal, the boundary, the completion criterion and this output format.

### 7. Guidance (the half that costs nothing)

- Tool description and system prompt explain when to archive (a phase closing, a stretch with a beginning and an
  end, before switching topics) and when not to (work unfinished, no conclusion yet).
- **At 80% of the window**, inject a user message that forces `context_archive` this turn, with nothing else
  bundled in.
- A failed nudge falls back to **L1–L5 compression** — a passive memory-side net that is orthogonal to archiving,
  so the next archive is still possible.

### 8. Retrieval budget

`context_recall` serves `B-*` and `J-*` through one entry point: by default only `goal` + `conclusion`
(≤400 tok); `full=true` returns every `evidence` entry (≤4000 tok, with an explicit truncation note); at most 2
calls per turn; session soft threshold 20% / hard threshold 40% of the window. `context_list` pages the catalog
outside the window (20 per page, 100 max, 2 pages per turn).

### 9. Frontend: archive cards, loaded on demand

The archived artifact is also the **chat rendering**: `goal` / `conclusion` naturally form a user/assistant
bubble pair.

- **L1 (default)**: `goal` / `conclusion` are just two messages in the stream, no longer hung under a tool row.
- **L2 (expand)**: the `evidence` list, each entry checkable.
- **L3 (expand again)**: a read-only paginated view of the archived original.

**An archive card does not come from a tool row.** Once the archive commits, that stretch — including
`context_archive`'s own rows — has left the log, so in a historical session the call does not exist at all.
Rendering the card from the tool result welds the two sides together and guarantees two divergent code paths.
The source is the **archive record**: the read-side middleware `transcript/stream` expands `index.jsonl` into
**two** messages — `goal` (user) and `conclusion` (assistant) — in front of what the log still holds, and hands
one message stream to the frontend. This is **view composition only; no persisted data changes**: an archive is
not a user turn (a subagent's goal was written by an agent), so writing a `user` row to disk would make the disk
lie.

| Level | Source | When it loads, and its cap |
|---|---|---|
| L1 | the bubble pair `stream` composes (`index.jsonl` → `goal`/`conclusion` from `branches/B-*.json`) | with the `/messages` page, zero extra requests; live and history take the same path |
| L2 | `evidence` from `GET /sessions/{sid}/branches/{id}` | only on expand, cached by id, one fetch per card |
| L3 | `GET /sessions/{sid}/branches/{id}/raw?offset=&limit=` | only on a second expand; 50 rows per page, read-only, never prefetched |

So there is **no** archive-list endpoint: a request that never happens cannot slow the first paint, and there is
no second ordering implementation on the frontend that has to agree with the backend's. No prefetch while
collapsed; expanding shows a skeleton and a failure affects only that card and is retryable; card rows live in
`VirtualRowList` under the existing `React.memo` and stable-id rules, and expansion state is component-local —
never written to the session, never causing a whole-list re-render.

**The catalog is read from disk in exactly two places**: when a session loads, `index.jsonl` is read once into
memory (session-scoped, destroyed with the session), and when an archive commits that copy is refreshed.
`context_list` / `context_recall` always read memory and never re-parse the file.

### 10. Module ownership

| Layer | Module | Job | Dependency rule |
|---|---|---|---|
| Data model | `conversation/` (existing) | log read/write, rows, offsets, writer | **does not know branches** |
| Data model | `branch/layout` | branch storage: `index.jsonl`, `branches/`, `jobs/` | **does not know the trunk** |
| Data model | `branch/contract` | the `{goal, conclusion, evidence}` schema and validator (pure) | no IO |
| Data model | `branch/projection` | catalog rendering for the context side | no IO |
| Middleware | `transcript/stream` (new) | the **only** place that knows two stores are one story: the archived prefix expanded into a bubble pair, logical numbering, one paginated read | imports both stores, nothing else |
| Middleware | `rounds`, `http/rounds`, `http/branches` | round projection and the three card levels both read from `stream` | never touches storage directly |
| Middleware | `branch/recall`, `tools/context_branch` | model-side retrieval budget and the three tools | via the host snapshot |
| Business | `agent/archive`, `agent/jobs`, `agent/context_branch_host` | archive transaction, job landing, per-round host and clearing timing | composes the layers above |
| Business | `tools/subagent`, `prompt` | subagent output contract, the 80% nudge | text and constraints |

Hard rule: the two stores never import each other; cross-store composition happens only in `transcript/stream`.
There is no second data model on the frontend — a card is a projection of branch storage, the chat stream is a
projection of `stream`, and both are terminal, immutable and memoizable.

## Rejected alternatives

| Alternative | Why rejected |
|---|---|
| The runtime picks the boundary and calls a model to summarise at the threshold | Structurally compression: the model neither picks the boundary nor should be steered by a tool, and it adds an implicit call |
| Cut a span on archive and keep the last round | Cutting destroys a phase's integrity, and "archived" overlaps "still in the trunk" — compression already does that |
| Free-text detail validated by text matching | Multilingual and mixed-language output cannot be matched reliably; structured JSON keeps validation and rendering apart |
| Rotate the log into `seg-*` segments with a rename | It changes the single-file coordinate semantics ADR-106 D4/D5 depend on, so the execution block, search and export all have to change; storage pressure must not drag read-side correctness down with it |
| Write the index as each subagent finishes | The index sits at the front of the context, so a mid-session append shatters the whole prompt cache |
| Make a job retrievable only after the next archive | The result is on disk; waiting is a delay with no benefit |
| Load every archive card in one request | The card count grows linearly with the session; viewport paging plus lazy levels is the strategy the explore block already proved |

## Consequences

**Upside**

- Archiving is O(span) with a single audit copy: the log and every read path stay untouched — execution block,
  search and export are unaffected.
- The index and the projection change once per archive cycle: a subagent finishing no longer shatters the cache.
- Archiving and jobs share one layout, one schema, one validator, one retrieval path.
- One `{goal, conclusion, evidence}` artifact serves both the context index and the chat rendering, and the
  frontend receives the familiar round-projection shape.

**Downside**

- It relies on the model calling the tool; a failed nudge leaves only compression, so long-session quality
  depends on the prompt.
- The log only grows: an archived span costs its bytes twice (log plus audit copy) — storage traded for zero
  read-side change.
- After the trunk is cleared, "what we just did" is no longer verbatim in context, only recallable; the quality
  of `evidence` locations decides usability.
- The 80% nudge occupies a user turn and can distract that round.

**Rollback**

Without `index.jsonl` a session degrades to "all history in context" and compression keeps working; unregistering
the three tools disables archiving, and the branch files are on no read path.

## Implementation

Data model: `core/acowork-runtime/src/branch/{layout,contract,projection,recall}.rs`. Middleware:
`core/acowork-runtime/src/transcript/stream.rs`, `rounds.rs`, `http/{rounds,branches}.rs`. Business:
`core/acowork-runtime/src/agent/{archive,jobs,context_branch_host}.rs`,
`core/acowork-runtime/src/tools/{context_branch,subagent}/`. Frontend:
`apps/acowork-desktop/src/components/chat/` (three-level archive cards reusing `VirtualRowList` and the round
projection cache).