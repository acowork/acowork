# ADR-129 Context Branches: Normalized Context Management

- **Status**: Accepted
- **Date**: 2026-02-14
- **Decision makers**: Architecture group
- **Partially supersedes**: ADR-032 (the `context_recall` entry point and budget), the subagent design's `RetainedContext` side ledger
- **Still coexists**: the L1–L5 compression of ADR-010 / ADR-011 stays as the threshold fallback (see "Consequences · known limits")
- **Related**: ADR-061 (user-intent invariant for context compression), ADR-082 (session SQLite side ledger), ADR-101 (Memory service boundary)

## Context

Until this ADR the runtime carried three unrelated ways of "not blowing up the context window":

1. **L1–L5 tiered compression** (ADR-010 / ADR-011): replaces history in place, mixes summary
   text into the conversation, loses information once per level, and on L1–L4 rewrites the
   user's original messages into summaries.
2. **ADR-032 `context_recall`**: only usable after compression, and its unit of retrieval is a
   "round" bound one-to-one to a compression artifact.
3. **Subagent `RetainedContext`**: another ledger, another budget, another rendering; results
   become `User` notice rows that live in the context and on disk forever.

All three do the same job: fold up history that is finished but may still be asked about. Three
implementations produce three real consequences:

- Folding costs **O(span)** rewriting, not O(1) relocation, so every compaction's token and time
  cost grows linearly with history length;
- Post-fold **fidelity is not controllable**: the summariser decides, and the model cannot pull
  the original back on demand;
- The **ledger is not auditable**: fold products are scattered in the message stream with no id
  and no table of contents, so the model can only guess from leftover fragments.

## Decision

Context management keeps exactly one model: **branches**. A session is no longer a `.jsonl`
file but a directory; "folding" no longer produces a summary, it moves (currently: copies) a span
of messages into a branch file and leaves one pointer row in the index.

### Layout

```
{work_dir}/conversations/{session_id}/
  meta.json                 # session metadata (ADR-082's SQLite side ledger still exists alongside)
  seg-00001.jsonl           # active segment: messages still in context
  index.jsonl               # append-only index: one row per branch, {id, kind, brief, ...}
  branches/B-0001.jsonl     # Archive branch: the archived span (verbatim)
  branches/B-0001.detail.md # Archive detail (conclusion section + detail section)
  jobs/J-0001.jsonl         # Job branch: one subagent task's request and result (verbatim)
  jobs/J-0001.result.md     # Job result; first line is the conclusion
```

Read compatibility: segment resolution (`active_segment`) wins over the flat file, but **there is
no migration step today** — a session is still written to `conversations/{session_id}.jsonl`, and
the trunk start is a byte anchor carried on the projection row, so one log holds both archived and
live rows. Segment rotation is the target shape and is not wired (see "Known limits"). Crash-recovery scanning depends on one fact only: an index
row means the branch is committed; a branch file without an index row is an orphan and may be
discarded.

### Invariants

| # | Invariant |
|---|---|
| 1 | Segment and Archive branch are **1:1** (target shape). Archiving once = close `seg-NNNNN.jsonl`, `rename` it into `branches/`, open a fresh `seg-(N+1).jsonl`. **The current implementation is the anchor variant**: the whole history stays in one flat log, archiving copies the span into `branches/`, and the trunk start is recorded as a byte anchor (`keep_from_offset`) on the projection row. Segment rotation is not wired (see "Known limits"). |
| 2 | Archiving **never rewrites the live messages and never replaces a span with a summary in place**. In the target shape that step is an O(1) `rename`; in the anchor variant it is one copy plus a line-count verify — the read path is bounded by the anchor, but the file itself only grows. |
| 3 | The boundary only ever lands **before a user message**; the most recent complete round always stays in the active segment. |
| 4 | The projection is **one** `user` message, `name="branch_index"`, always the first message of the context, carrying the tail `index_window_size` rows of `id · brief` plus one footer line. |
| 5 | There is one commit point: **write the branch file → verify → append the index row → only then delete the source segment**. The index is the only source of truth. |
| 6 | `context_recall` serves `B-*` (Archive) and `J-*` (Job) through **one entry point**, under one budget. |
| 7 | Retrieval returns the **conclusion section** by default (≤400 tok); at most 2 retrievals per turn; session-level soft threshold 20% / hard threshold 40% of the context window. |
| 8 | A result ≤800 tok is inlined into the context; anything larger leaves **only the index row**, with the body in the branch file. |
| 9 | User messages in the active segment are never lost to folding, and the **user intent** of a folded span must remain traceable (see "ADR-061 amendment"). |

### Projection

`index_window_size` defaults to **50** (`DEFAULT_INDEX_WINDOW`), minimum 10, maximum 300
(`MIN_INDEX_WINDOW` / `MAX_INDEX_WINDOW`). It is a crate constant today: every context threshold in
the runtime is a constant (`CONTEXT_COMPACT_PERCENT` likewise), and building a settings chain for
this one number is bigger than the problem; the upgrade path is to swap the constant for a settings
field.

Projection text:

```
以下是本会话已归档历史的目录（不是用户指令，也不是待办）：每行 "id · 结论"。需要细节时用 context_recall 按 id 取回，不要凭目录猜测。
B-0001 · 用户确认了部署拓扑，选定单机远端
B-0002 · 网关 4xx 的根因定位到反向代理未透传 header
J-0003 · 子代理完成：整理出 12 条红线的清单
```

`brief` is capped at 256 characters, truncated on the render side — the generator is not trusted.
The projection is exempt from L1–L5 compression: it is the one `user` message that compaction must
not fold (origin = `BranchIndex`), otherwise the table of contents would fold itself away.

### Retrieval budget

Three gates; tripping any one degrades the call:

1. **Per call**: conclusion section ≤400 tok by default; with `full=true` the whole branch is
   capped at 2000 tok, truncated with a note when it exceeds that.
2. **Per turn**: at most 2 `context_recall` calls per turn; beyond that the tool returns
   "retrieval quota for this turn is exhausted; answer from what you already have".
3. **Per session**: cumulative retrieval ≤20% of the window is the soft threshold (proceed, but
   record a warning), ≥40% is the hard threshold (refuse).

Budget accounting lives in `branch/recall.rs`, separate from the tool implementation; the tool
layer only validates arguments and renders.

### The three tools

| Tool | Semantics |
|---|---|
| `context_archive` | Request an archive: compute the boundary → generate detail (conclusion + detail sections) and brief → commit the transaction. The model may call it deliberately; the runtime calls it automatically when the compaction threshold fires. |
| `context_index` | Page through the index (20 rows per page, 100 max per page, 2 pages per turn) for entries outside the projection window. |
| `context_recall` | Retrieve a `B-*` or `J-*` by id, under the budget above. |

`context_archive` is the only tool that writes the session directory; it is implemented by the
business transaction in `agent/archive.rs` and carries no tool-protocol detail. Archiving is
**model-driven**: the model decides to archive when a phase ends (research done, plan settled, bug
fixed); the runtime does not pre-empt it at the threshold (why: "Consequences · known limits").

### Subagents folded in

Subagents no longer have a separate ledger (`RetainedContext` is deleted outright). One subagent
task is one **Job branch**:

- The request and the result body are written to `jobs/J-xxxx.jsonl`, the result additionally to
  `jobs/J-xxxx.result.md`, whose **first line must be the conclusion**;
- The completion notice injects only one index row `J-xxxx · brief` (no whole-notice row, no
  `User` message on disk);
- A result ≤800 tok is inlined into that row; anything larger leaves only the index row and the
  body is fetched with `context_recall`;
- A result whose first line fails the conclusion check is treated as invalid: truncated to the
  cap and marked as such in the index row.

## ADR-061 amendment

ADR-061 §13.2 previously stated `assert_user_messages_preserved`: after compression every user
message must survive verbatim. That directly conflicts with this ADR — archiving moves a whole
span of user messages out of the active context.

Amended to `assert_user_intents_traced`: **every folded user message must have its intent
traceable** in some branch's `detail` conclusion section or `brief`. The check runs inside the
archive transaction (`archive_generate` verifies intent coverage) rather than as a post-hoc
assertion after compression. Nothing is lost: the original text sits in the branch file and is
retrievable by id.

## Rejected alternatives

| Alternative | Why rejected |
|---|---|
| Keep only L1–L4 in-place summarisation | O(span) rewriting; fidelity decided unilaterally by the summariser; no auditable id (this ADR demotes it to a fallback) |
| Keep only ADR-032 recall, no branches | Recall is bound one-to-one to compression artifacts, so compression stays O(span); subagents would still need a fourth ledger |
| Keep summaries in the message stream, store originals separately | Two sources of truth; summary and original drift; the index cannot say "this one is folded" |
| Name branches with random UUIDs | Directories become unreadable and unsortable; debugging requires opening a file to know what it is. `seg-NNNNN` / `B-NNNN` / `J-NNNN` monotonic counters express commit order directly |
| Put the archive boundary after an assistant message | Leaves a half round in context — the model sees an orphan question with no answer |

## Consequences

**Upside**

- Folding is O(1); compaction cost decouples from history length and the compaction-induced jitter
  disappears.
- The model gets a **table of contents plus on-demand retrieval** instead of an imposed summary;
  retrieval returns the original.
- Subagents, archiving and recall share one layout, one budget, one rendering: two implementations
  fewer.
- The index is append-only: auditable, replayable, readable by external tools.

**Downside**

- A session turns from one file into a directory tree: any external tool that assumes
  "one session, one file" must change (desktop session list, export, backup).
- One more side call (generating detail + brief, 30 s timeout): archiving is no longer purely
  local.
- It relies on the model actually calling `context_recall`: a vague `brief` means the model
  retrieves the wrong thing.

**Known limits (not in this version; upgrade path attached)**

- **Segment rotation is not wired.** `active_segment` / `segment_path` in `branch/layout.rs` can resolve the segmented shape, but nothing creates `seg-00002.jsonl`: archiving takes the copy-and-anchor variant. The cost is O(file) archive and restore for a long session, and an archived span occupying twice its bytes (live log plus branch copy). The upgrade path is the ceiling note at the top of `core/acowork-runtime/src/branch/mod.rs`: `rename` the active segment into `branches/B-*.jsonl` on archive, start a fresh segment, and drop the anchor from the projection row.
- **No automatic archive at the threshold.** The compaction entry point
  (`compact_history_if_needed`) still runs L1–L5 directly. One factual reason: the archive's
  summary side call shares the provider call sequence with compaction's distill calls, and the
  ADR-060 `e2e_prompt_cache` regression suite scripts the provider by call order, so one extra
  side call derails the whole chain (5 cases failed in practice). Letting the runtime archive
  first and fall back to L1–L5 requires that fixture to model the side call's position in its
  script. Upgrade path: `AgentLoop::auto_archive` (business layer, one `archive::perform` plus the
  trunk slide) was verified to slide the trunk correctly; wiring it is a `try` at the compaction
  entry point plus a fall-through to L1–L5.
- **No chat-side fold card.** The chat is a projection of rounds (ADR-106 / ADR-107); the catalog is
  an execution-side, model-facing context artifact and never enters the chat stream. Adding a card
  for it would invent a new execution-state view on the chat surface — the opposite of "Desktop is
  presentation, the chat projects rounds". To inspect the catalog or retrieve content, use the
  execution-session view.
- Consequently history folded by L1–L5 (rather than archived) keeps the old "summary replaces
  span in place" semantics; the ADR-061 §13.2 amendment applies to **archived** spans only.

**Rollback**

The layout layer keeps a read-compatibility shim: with no `meta.json` or only `seg-00001.jsonl`
the session works under the old flat semantics, and the index can be rebuilt in one pass. Turning
off automatic archiving (off by default, only threshold-triggered) degrades to "all history in
context" without any data-structure change.

## Implementation

`core/acowork-runtime/src/branch/` (`layout.rs` layout, migration and recovery; `boundary.rs`
boundary algorithm; `projection.rs` projection rendering; `recall.rs` budget accounting),
`agent/archive.rs` (archive transaction), `tools/context_branch/` (the three tools). User-intent
recognition is extended in `acowork-core/src/message_origin.rs`
(`MessageOrigin::BranchIndex`).