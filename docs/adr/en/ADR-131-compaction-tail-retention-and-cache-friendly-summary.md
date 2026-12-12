# ADR-131: Compaction Keeps One Contiguous Tail; the Summary Request Reuses the Real Request to Hit the Prefix Cache

**Status**: Proposed (2026-12-10)
**Date**: 2026-12-10
**Decider**: Nicholas
**Prerequisites**:
- [ADR-011](./ADR-011-compaction-as-distillation.md) (unified policy for context summarization and distillation)
- [ADR-053](./ADR-053-agent-specific-compaction-prompt.md) (Agent-level compaction prompt)
- [ADR-060](./ADR-060-prompt-cache-friendly-context-block-reorg.md) (Prompt-Cache-friendly context block reorg — Block A/B/C/D and `cache_control`)
- [ADR-061](./ADR-061-context-compression-byte-budget.md) (5-level decreasing compaction strategy — this ADR **revises** its retention shape and its target)
- [ADR-066](./ADR-066-usage-accounting.md) (usage four-tuple accounting)

**Supersession**: this ADR partially supersedes ADR-061 — it keeps the summary-marker contract, the level ladder, the abolished FIFO and "no silent degradation when the LLM is unavailable", and rewrites "which messages are retained" and "what counts as enough compression".

**Revision 2026-12-11**: the retention half of this ADR ("which messages are retained", "what counts as enough compression") is **reverted** to ADR-061 - see section 0. Only 3.3/3.4 (the summary request reuses the real request, and the failure checks) remain in force. **Revision 2026-12-12**: 3.3.1/3.4 relax "ask the model for a `<summary>` block" and the "three failure checks" into "plain handoff text + the runtime adds the marker + two checks" (see 3.4). **Same-day follow-up**: §3.3 `thinking_mode` / `max_tokens` aligned with code — copy `thinking_mode`/`reasoning_effort` from the session head (disabling thinking zeros the prefix cache); raise `max_tokens` independently to `SUMMARY_OUTPUT_BUDGET` so hidden reasoning cannot exhaust a chat-sized output cap and leave empty content (see §3.3 / §3.4).

---

## 0. Revision 2026-12-11: retention reverted, summary request kept

The first version bound two independent things into one change:

1. **The shape of the summary request** (3.3): system replaced by `COMPACTION_SYSTEM_PROMPT`, `tools: None`, history flattened to `[User]: ...` text. Any one of those throws the prefix cache away from the first token, so one compaction is billed at full-history price. **This part was right and stays.**
2. **The post-compaction retention shape**: the five-level picking rules (L1-L4 assistant windows + verbatim/fold tool results) replaced by a single `overflow + headroom` tail. **This part was wrong**: retention happens *after* summarization - it neither changes what the summarizer reads nor how the cache hits, so there was no reason to touch it. It also behaved worse: `overflow` is measured against the 100% budget while the trigger sits at 90%, so `overflow` was always 0 and the tail was always just the headroom tier (~10K) - far less than L1/L2 kept.

After the revision:

- **Summary request**: 3.3 stands - replay the real request (system + tools + **full history**), append one instruction. The cache win comes from the identical shape, not from the range.
- **Retention**: back to ADR-061 6/20's five-level ladder plus per-agent `compression_ratio_threshold` (default 0.90), in the original order: summarize -> pick a level against the real summary size -> apply.
- **`<user_intent>` is not coming back** (the 3.5 conclusion stands): user constraints ride on the verbatim user messages L1-L4 keep, and on the `todo_write` round pair when L5 fires; anything that must outlive compaction belongs in a todo.

> Chinese doc is source of truth; this English counterpart updates in the same commit.

---

## 1. Summary

**One line**: compaction keeps one **contiguous tail** of verbatim history and folds everything before it into the summary; the summary request is the real request re-sent byte for byte with one instruction appended — so the history sits inside the provider's prefix cache and compaction costs the increment, not the whole history.

Three decisions:

1. ~~**Retention = a contiguous tail plus every user message verbatim**~~ (reverted 2026-12-11): retention is ADR-061's five-level ladder again, see 3.1/3.2.
2. ~~**How much to keep is derived from how much must be freed**~~ (reverted 2026-12-11): the per-agent `compression_ratio_threshold` (default 0.90) is the selection criterion again.
3. **The summary request reuses the real request**: same system (Block A + identity injection), same tool declarations, and the **full history** replayed as structured `ChatMessage`s (the previous real request, verbatim), with one instruction appended. That removes the `tools: None` safety net, so success checks become mandatory (three in the first version - `max-tokens`, `tool_calls`, missing `<summary>` all counted as failure; since 2026-12-12 only `max-tokens` and "empty content" survive, see 3.4).

**Non-goals**: Block A/B/C/D composition (ADR-060); summary-prompt quality engineering (ADR-053); distillation into the knowledge graph (ADR-057).

---

## 2. Background

### 2.1 Current state (code-level)

- **Retention** ([core/acowork-runtime/src/agent/history.rs](../../../core/acowork-runtime/src/agent/history.rs), `build_level_plan`): L1–L4 keep every user message, the last 5/5/3/1 assistant messages, and the tool results those assistants own (the newest round verbatim, the rest folded to placeholders); L5 keeps only system + the last real user message + the newest image. This is **a set of non-contiguous picking rules** and produces a `retained` list of scattered fragments.
- **Target** (ADR-061 §3.3): compression ratio ≥ `compression_ratio_threshold` (default 0.90, i.e. the remainder must be ≤ 10%). That target fights directly against "keep the recent conversation", so the ladder keeps tightening until it lands on L4/L5 — which throws away the most recent context as well.
- **Summary request** ([core/acowork-runtime/src/agent/episode_distill.rs](../../../core/acowork-runtime/src/agent/episode_distill.rs), `compact_with_llm`): system replaced by `COMPACTION_SYSTEM_PROMPT`, `tools: None`, history flattened by `format_messages` into `[User]: …` / `[Assistant]: …` text wrapped in `<conversation>`.

### 2.2 Two facts that had to be cleared up

1. **The summary input is already the full, contiguous history.** `compact_via_llm` reads all of `self.messages`; the level ladder only decides what is retained *after* compaction (a copy), so it never touched the history itself nor the input of the summary request. Making retention contiguous therefore changes only how the retained list is built, not history storage.
2. **The ladder's problem is not contiguity but missing control over the retained size.** Levels are discrete (5/5/3/1 rounds); overflow is continuous (20K over, 200K over). They do not line up: a small overflow still costs a big cut at L1/L2, while a large one has to fall through several levels.

### 2.3 Cost

The prefix cache compares against the byte-identical prefix of the previous real request. Any one of the three divergences above (system swapped, tools emptied, messages flattened into text) is enough to miss from the very first token. So one summary request is billed on the **whole history** — repeatedly, in a long session.

For reference: deepseek-harness `compaction-basic` is designed for exactly this (`src/index.ts:290` states that replaying system / tools / messages is "so the provider's KV cache is not invalidated"; `src/summarizer.ts:57/63/134` carries tools); codex replays `history.clone().for_prompt(...)` (`core/src/compact.rs:305`) and only replaces old tool outputs with a truncation placeholder on a **copy**.

---

## 3. Decision

### 3.1 Retention: ADR-061's five levels (reverted 2026-12-11)

> See section 0. This section restores ADR-061 6/20. The ADR keeps only "the summary request reuses the real request" (3.3); it no longer prescribes what survives compaction.

The post-compaction history is three parts:

```
[Block A / system prefix]                  <- untouched (ADR-060)
[summary marker (cumulative summary)]      <- new; User + name="compaction_summary"
[messages kept by the chosen level, order] <- L1-L4 per 3.2; L5 = last real user (+ newest image)
```

- **Every User message survives verbatim** (L1-L4): constraints live in the text, not in a paraphrase.
- **The last K assistant messages plus their own tool results**: a round is atomic - assistant and tool results are kept or dropped together, and tool results are either verbatim or folded to placeholders (`make_compressed_placeholder`), so no dangling id can appear in the schema.
- **Images**: the newest one always survives (ADR-061 19.5); older ones are folded to their labels.

### 3.2 How much to keep: the compression ratio picks the level

`plan_compression(summary, min_ratio)` walks L1 to L5 (the summary is already known, so the projection is exact):

```
selected = the first level with 1 - projected/current >= min_ratio AND projected <= budget
L5       = floor, exempt from the ratio, only has to fit projected <= budget
```

`min_ratio` is the per-agent `compression_ratio_threshold` (Agent Setup panel / `agent_config.json`), defaulting to `MIN_COMPRESSION_RATIO = 0.90`.

| Level | Assistant messages kept | Tool results |
|---|---|---|
| L1 | last 5 | last 1 round verbatim, rest folded |
| L2 | last 5 | all folded |
| L3 | last 3 | all folded |
| L4 | last 1 | all folded |
| L5 | none | - |

**The two 90%s are different things** - do not conflate them:

- `CONTEXT_COMPACT_PERCENT = 90%` (`loop_context`): the **trigger** - the projected input hits 90% of the usable input budget and compaction fires.
- `compression_ratio_threshold = 0.90` (agent config): the **target** - how much must be removed; it only matters when a level is chosen, and the user can tune it.

The earlier version made `tail_budget = overflow + headroom` the only knob, but `overflow` is measured against the 100% budget while the trigger sits at 90%, so `overflow` was always 0 and the tail was always the headroom tier (~10K). Restoring the five levels deletes that path entirely.

### 3.3 The summary request: reuse the real request

New `AgentLoop::build_compaction_request()`: take the request the main loop already assembles (`agent/loop_context.rs::build_chat_request`) -> clone -> **keep `messages` as-is (the full history)** -> push one user compaction instruction -> **copy `thinking_mode` / `reasoning_effort` from the session head** -> **`max_tokens = max(session head, SUMMARY_OUTPUT_BUDGET)`, then clamp by the model's `max_output_tokens_limit`**.

**What matters is the identical shape, not how much is replayed**:

- **It is a superset of the previous real request**: `system(Block A) + full history` is byte-identical to the last real request, with one instruction appended, so the prefix cache still hits. Retention happens *after* the summary, so the cache gives no reason to shorten the replayed range.
- **Window**: compaction fires at the 90% trigger (`CONTEXT_COMPACT_PERCENT`), and the 10% left over covers one instruction plus the summary output. The real edge is "the history already exceeds 100% of the budget" (`trim_history_to_budget`) - then this request is itself over the window and compaction fails explicitly rather than degrading silently (ADR-061 11.3), exactly as it did under ADR-061.

(The first version replayed only `msgs[..cut]` so the request "fits the window by construction" - the price was binding retention to a contiguous tail, see section 0. With the five levels back, the replayed range is the full history again.)

- **system unchanged**: the session's own Block A + identity injection; the compaction requirement lives in the appended user instruction (plain handoff text only — the runtime adds the `<summary>` marker, see 3.3.1).
- **tools carried as-is**: byte-identical to the previous real request.
- **no flattening**: `format_messages` retires from this path; `ChatMessage` items are replayed as-is (`tool_calls` / `tool_call_id` / `cache_control` / `content_parts`).
- **breakpoints untouched**: Anthropic's `cache_control` stays where it already is (system content block and the last content block of a message — `providers/anthropic.rs:148/172/594`); the appended instruction carries none, so everything before the last breakpoint hits.
- **`thinking_mode` / `reasoning_effort` copied as-is (2026-12-12)**: do **not** call `aux_thinking_mode()`. Disabling thinking or changing effort often rewrites the rendered system / chat template, so the prefix cache misses from the first token (measured hit rate ~96% → 0%). Codex / DSH / Pi keep session-level thinking for cache-preserving compaction and take only visible content as the summary. `aux_thinking_mode()` remains for distillation / title and other **non-replay** auxiliary paths.
- **`max_tokens` decoupled from the chat budget (2026-12-12)**: `max_tokens` is not part of the prefix match, so raising it does not break the cache. The session head is often a chat-sized cap (4K–16K); with thinking on, hidden reasoning can exhaust it first, leaving empty content or `finish_reason=length` after `Finished`. Compaction therefore uses an independent `SUMMARY_OUTPUT_BUDGET` (default 32K): `max(session head max_tokens, SUMMARY_OUTPUT_BUDGET)`, then clamp to the model's `max_output_tokens_limit`. Same idea as DSH's headroom-backed summarizer `maxTokens` and Pi allowing the summary request to change the output cap.
- **`COMPACTION_SYSTEM_PROMPT` stays**, but only for end-of-session distillation, no longer for context compaction.

#### 3.3.1 The appended instruction (full text)

```text
CONTEXT CHECKPOINT COMPACTION. You are now acting as a compaction engine for this
assistant: condense the conversation ABOVE into a structured checkpoint that lets
another model resume the work with no loss of essential context.

Output EXACTLY these sections, in this order, keeping every heading even when the
section is empty — write "(none)" instead of dropping it. Terse bullets, not prose
paragraphs. Do not call any tool. Brief private reasoning is fine; the checkpoint
sections must appear as the final visible answer (assistant content), not only
inside thinking.

## Current Goal and Progress
- the task as it now stands, and how far it actually got

## Key Decisions and Rationale
- what was decided, why, and which alternative was rejected

## Files and Code
- exact path: why it matters, what changed, what is still unverified

## Errors and Fixes
- exact error text: root cause, the fix, and whether the same path was re-run

## Pending and Next Step
- explicitly requested work not done, then the single next action

## Critical Context
- constraints, user corrections and preferences, open questions, and the exact
  values (paths, commands, ids, versions) a resumed model cannot re-derive

Rules:
- Preserve exact file paths, commands, error strings, identifiers and numbers
  verbatim — a reworded path is a broken pointer.
- Never echo [User]: / [Assistant]: / [Tool(...)]: role labels; state in one line
  what a tool accomplished instead.
- User messages above the cut survive verbatim and the todo state is re-injected
  separately — do not restate either.
- If the history already contains a compaction summary, it is a prior checkpoint:
  keep what is still true, drop what is stale, and merge the new information in.
- Do not mention this compaction request or that the context was compacted.
- Write in the language of the conversation. If it is too short or ambiguous to
  tell, use the language named in the user identity block.
```

Four deliberate choices:

1. **The opening does one thing only (revised 2026-12-12)**: dsh's `You are now acting as a compaction engine … Condense the conversation ABOVE …` — re-role the model and point at the history above. The first draft added three invented prohibitions ("this is not a new turn", "do not answer its last message"); neither codex nor dsh needs them, so they are gone — a guardrail with no provenance only dilutes the structural ones that matter.
2. **A fixed section skeleton (added 2026-12-12, from dsh)**: `keep every heading`, an empty section says `(none)`, and `terse bullets, not prose`. **This is the only output-size guarantee a tail user message has** — see §3.3.3: soft wording collapses to one sentence in that position, a skeleton does not. Size is set by the number of sections, not by adjectives like "detailed".
3. **No output wrapper is requested** (revised 2026-12-12; the first draft asked for a `<summary>` block). The runtime writes the marker: `loop_context` wraps the returned body in `<summary>…</summary>` itself. That split is a division of labour — a model moonlighting as a formatter turns one missing tag into "compaction failed" even though the body was perfectly usable; codex's `SUMMARY_PREFIX` and dsh's `<compacted-summary>` split it the same way. The old `<summary>` + `<user_intent>` pair is gone too (§3.5): user messages are no longer compressed and the todo list is re-injected, so no second-hand inventory has to be distilled out of a long history. If a model still copies a `<summary>` wrapper it saw in the history, the reader unwraps it — both shapes are accepted.
4. **The language rule is two sentences**. The old system prompt's three-level fallback with examples is too long inside an instruction and drowns the real contract; "follow the conversation's language, fall back to the identity block" keeps the capability.

What was removed is the set of rules that existed to patch `format_messages` distortion: the `[User]:` / `[Tool(...)]:` ban carried a full BAD/GOOD table because the old path manufactured those labels. Replaying structured messages means the model never sees a `[User]:` prefix, so the ban shrinks to one line. The same goes for "never guess `<tool_image .../>`" — replayed messages carry real `content_parts` the model can see.

#### 3.3.2 How the result is presented

The artifact is still a `User` message with `name="compaction_summary"` (ADR-061 §10), in a fixed order:

1. `[compaction meta: level=N, …]` — plain-text metadata, as today;
2. **a handoff preamble** (new; the semantics of dsh's `CHECKPOINT_PREAMBLE`): this is an automatically generated checkpoint, treat it as established background, do not restate it, do not acknowledge it, continue directly from the messages that follow;
3. the `<summary>` block (the only block; there is no `<user_intent>` any more).

Item 2 is the one both other implementations have and we lacked: a good summary is wasted if the next model treats it as a fresh task and restates it.

#### 3.3.3 Where the per-agent `prompts/summary.md` lands

- **The policy is unchanged: override.** `load_compaction_prompt()` reads `prompts/summary.md` and that file **overrides** the built-in prompt of the call site it feeds (ADR-053). The file exists for exactly one reason — letting a business scenario shape its own summary directive — so the override holds whether the destination is a leading system prompt or a trailing instruction.
- **Only the destination moved.** The compaction request's system must be the session's own Block A (or the cache misses), so summary.md can no longer go into the system. `build_compaction_instruction()` now lets its body **replace** `COMPACT_PROMPT` wholesale, delivered as the tail user message. It is not appended to, and does not append to, anything — one summary.md is one complete instruction.
- **Why appending is wrong (2026-12-12, correcting the first implementation)**: the first version stitched summary.md onto the generic section, so a single request carried two competing output contracts (the generic part demanded prose, the role file allowed headings, bullet lists and tables). The model obeyed neither: a 45k-token compaction produced 129 characters. Override is the only unambiguous shape.
- **The shape dictates the wording**: a system prompt carries identity and enforces soft requirements over time; a tail user message reads as "the user said one more thing", and soft wording collapses to a single sentence there. All nine summary.md files were therefore rewritten for the tail form: one opening sentence re-roles the model and points at the history above, and the body is a fixed section skeleton isomorphic to `COMPACT_PROMPT`. The old six-or-seven "must preserve" bullets are promoted one-for-one into section names and per-section leads (`## Files and Code`, `## Exact Targets`, `## Test Evidence`, …). Differentiation is not lost — it is pinned into mandatory slots, which is the whole point of the skeleton.
- summary.md is also the system prompt of **end-of-session distillation** (`episode_distill.rs`), where the history arrives inside a `<conversation>` block instead of above, so the opening sentence names both shapes.
- The built-in `COMPACTION_SYSTEM_PROMPT` becomes the distillation path's default system, and `COMPACT_PROMPT` the default instruction when no summary.md is shipped.

#### 3.3.4 Which model serves the summary request: the session's current model

The prefix cache is **keyed per model**: replaying the same prefix against a different model is billed as a full prompt. Cache-friendliness and "pick a separate compact model" are therefore mutually exclusive — ADR-056's three-tier fallback does not apply to compaction.

Decision: **context compaction may only use the session's current model** (session provider + current chat model). It reads neither the global fallback model chain (formerly `default_compact_models`; ADR-056 was repurposed as the turn fallback chain on 2026-12-11) nor any per-provider compact-model field (that field is gone), and a failed call is reported explicitly per ADR-061 §11.3 instead of falling back to another model — a model-switching retry is a full-price replay, and the marker's `model` field would no longer match the session (2026-12-11: a MiniMax session was compacted by qwen3.6-flash; the UI showed the wrong compaction model and an empty summary). ADR-056's chain still serves non-replay paths such as session title generation.

### 3.4 Success criteria (the price of carrying tools)

`tools: None` used to be the physical guarantee that the model could not "go call a tool and leave the summary empty". Two checks become mandatory, either of which fails the attempt without writing a summary or touching history:

1. `finish_reason == max_tokens` / `length` → failure (a truncated summary that looks like success);
2. no usable text in content after thinking blocks are stripped → failure (`validate_summary_output`).

The streaming path **waits for `Finished`** before judging — thinking before content is normal, not a premature failure. `reasoning_content` is **never** promoted to the summary (same as Codex / DSH); if `Finished` arrives with only thinking and no visible body, check 2 still fails. The usual root cause is reasoning exhausting the output budget (that is why §3.3 raises `SUMMARY_OUTPUT_BUDGET` independently); diagnostics should surface `reasoning_tokens` / `reasoning_chars` so operators do not disable thinking (which zeros the cache).

The first version had three checks; two of them (`tool_calls`, missing `<summary>`) were downgraded in the 2026-12-12 revision because they gated **format**, not **usability**:

- **`tool_calls` no longer fails**: the request carries tools (the prefix cache requires it) and the model occasionally acts first. Dropping those tool calls and keeping the text it wrote beats wasting the turn; empty text falls through to check 2.
- **A missing `<summary>` no longer fails**: the runtime writes the marker (3.3.1), so plain text is the normal shape.
- Content scoring went with them (`is_low_quality`: minimum length, `file:line` leaks, role-label echoes) — wording and layout are the model's business. Role labels and tool echoes are still stripped in `sanitize_summary_text`; they no longer discard the whole summary.

One retry at most, and **the retry must reuse the same request prefix** (same system, same tools, same cut point), re-sending only the appended instruction — the prefix is already warm, so a retry costs only output tokens. Changing the system, dropping tools, or disabling thinking to "try a different phrasing" pays the most expensive price for the retry. Then step to the next level (§3.2, keeping less) or fall to L5; if the LLM is entirely unavailable, still fail loudly per ADR-061 §1.5 — never FIFO.

### 3.5 The `<user_intent>` contract is deleted; constraints ride on verbatim user messages and todos

We used to ask the model for a second output block listing every user intent and constraint extracted from the whole history. That does not work:

- The model gets one pass of attention over this turn's input. Full-text summarization is what it is good at; "pick one class of information out of a long history, list it entry by entry, merge it across rounds" is a low-success move.
- Even when it works, it is a second-hand paraphrase — and the user's own words are still in the history.

Decision: **delete the contract**. User constraints are carried by two things, both structural, neither extracted:

1. **every User message before `cut` survives verbatim** (§3.1) — what the user said, as they said it;
2. **the `todo_write` round pair is spliced back** (§3.8) — todo state carried by the tool.

Consequences:

- the instruction asks for one block, `<summary>` (§3.3.1);
- `validate_summary_output` relaxes from "must contain both blocks" to "must contain `<summary>`", then to "must contain text at all" (a `<summary>` wrapper is unwrapped, plain text is taken whole); existing markers that contain `<user_intent>` still parse (backward compatible), new compactions stop producing it;
- `user_intent_fallback_text()` stays for reading old markers and is no longer called by the new path.

Cost and gain: constraints the user stated very early, which used to be re-stated by the model, now simply never get dropped — they live in the verbatim user messages. That is more reliable and cheaper than a generated paraphrase (verbatim text costs no output tokens).

### 3.6 Images: they travel with the span, they are not folded

codex has `compact_remote_v2_images.rs` plus an image budget; dsh has `compaction-image-offload`. We **do not follow** that.

The reason follows from §3.3: folding an image into a `<tool_image .../>` label edits the content of a replayed message, so the prefix dies from that message onward — trading thousands of tokens for the whole cache, the exact opposite of this ADR's goal. Those images were also sent in the previous real request and are already inside the cache, so replaying them costs only the output side.

The real cost peak is "many images inside the compacted span": the span grows, but it stays ≤ the window (§3.2), the request still goes out, and it is billed at cache price. If that volume starts driving compaction frequency, the right knob is the compression ratio (a deeper level → smaller retained set), not folding images.

One rule from ADR-061 §19.5 still holds: the newest image after `cut` stays verbatim in the tail; images before `cut` travel into the summary request and the summary body refers to them by label — the pixels do not belong in the summary text.

### 3.7 Explicitly not done

- **No pre-summary pruning layer** (dsh's "prune first, measure, skip summarization if it fits"). It costs a full scan plus a new placeholder semantic, and only pays off on small overflows — which §3.2 already fixes, since retention is now sized to the overflow.
- **No codex-style copy truncation** (`truncated_output_payload` in `compact_remote_history.rs`). We replay the full history, which is the same size as the last real request that already went out; truncation would trade this request's cache for nothing.

> **Addendum (2026-12-12):** §3.7 declines **pre-summary** dsh prune. Orthogonal to that is the **post-summary-failure** tool-fold fallback (ADR-061 §11.3): on `Empty`/`Truncated`, `clear_round` oldest-first until the compression-ratio keep target; hitting it counts as compaction success (`mode=tool_fold`, restore anchor unchanged).

### 3.8 Contracts left untouched

All summary-marker constraints stay (ADR-061 §10):

- role `User` with `name == "compaction_summary"` (not `System` — ADR-060 Block B would filter it out silently; not `Assistant` — glm-5.2 on Volcano Ark rejects it with 400).
- JSONL `kind="compaction"` anchor and `last_compaction_offset` still decide the restore window; restorer honours only the latest **LLM** compaction (`mode=tool_fold` does not move the anchor; it re-applies placeholders from `folded_tool_ids`).
- Level metadata (`level=N`) stays as plain text at the head of the summary content, never as a role change.
- **The `todo_write` round splice stays**: after compaction `inject_round_after_marker` must still put the last `todo_write` round pair back after the marker (ADR-060 v2 made the real round pair in history the only carrier of todo state; the Block C snapshot was deleted). The "already in the tail" test stays "is this round already in the retained set", as it was under ADR-061.

---

## 4. Alternatives considered

| Alternative | Why rejected |
|---|---|
| Keep the 5-level picking, only make the summary request cache-friendly | Caching fixes "the summary request is expensive" but not "20K overflow wipes the recent context"; both live in the same function's output, so one rewrite is cheaper than two |
| Keep every user message, compress only tool results | In long tasks user messages alone can fill the window |
| Drop tools from the summary request to save declaration tokens | The declaration is inside the cache; dropping it breaks the prefix there and saves nothing |
| Prune before summarizing (dsh model) | See §3.7: extra scan plus placeholder semantics, covered by §3.2 |

---

## 5. Impact

- `agent/history.rs`: `build_level_plan` keeps ADR-061's five-level shape (reverted 2026-12-11); `plan_compression(summary, min_ratio)` walks the levels again and `min_ratio` comes from the per-agent `compression_ratio_threshold`.
- `agent/episode_distill.rs`: `validate_summary_output` relaxes from "both blocks" to "contains text" (a `<summary>` wrapper is unwrapped, plain text is taken whole); `user_intent_fallback_text()` serves old markers only.
- `agent/episode_distill.rs`: `compact_with_llm` takes `messages + tools`; `format_messages` retires from the compaction path (kept for distillation).
- `prompt::COMPACT_PROMPT`: reduces to a bare instruction plus a fixed section skeleton (§3.3.1); `prompts/summary.md` (per-agent) still **overrides**, it just lands on the tail instruction instead of the system prompt (§3.3.3), and all nine `bots/*/prompts/summary.md` are rewritten for the tail form.
- `agent/loop_context.rs`: adds `build_compaction_request()`.
- `agent/loop_context.rs`: the compaction target is pinned to the session's current model (§3.3.4) — the `resolve_distill_targets()` three-tier chain and the unreachable-bench logic are deleted from `compact_history_if_needed`; `resolve_distill_model()` / `distill_provider()` stay for session title generation.
- Usage: `cache_read_tokens` of a compaction call should be > 0 (on the second compaction).
- AgentSetup panel: "compression ratio threshold" **stays** (reverted 2026-12-11: it selects the level again).

---

## 6. Verification

- Unit: `build_compaction_request()`'s messages equal the previous real request (system + full history, including tools order), plus exactly one appended instruction.
- Unit: the five-level ladder (`v3_level_table_round_atomic_counts` / `v3_plan_projections_monotonic_and_first_fit` / `v3_plan_default_ratio_falls_to_summary_floor`) - a level is only taken when the ratio bar is met, L5 is exempt.
- Unit: `max-tokens` and "empty content" reject without modifying history; `tool_calls` and a missing `<summary>` do not (the text is kept).
- Unit: the appended instruction asks for no output wrapper tag; a retry's second request is byte-identical in prefix to the first (only the instruction may differ).
- Unit: L1-L4 keep every User message verbatim, in original order (`v3_apply_marker_contract_and_user_preservation`).
- Unit: the last `todo_write` round pair already in the retained set is not injected twice (`SkippedAlreadyInTail`); one that was compacted away is spliced back after the marker.
- Regression: a marker written by an older version still parses its `<user_intent>` block (backward compatible); new compactions stop emitting it.
- Integration (mock provider): prefix hash identical across the two requests; `cache_read_tokens > 0` on the second.
- Regression: ADR-061 §10 marker-contract tests stay green (role / name / JSONL anchor).

---

## 7. Open

- Whether the five levels (5/5/3/1 assistants) fit every window size; the per-agent ratio knob is the only tuning surface today.
- A forced compaction on a history already over 100% of the budget sends a summary request that is itself over the window (see 3.3) - the next step, if it bites, is to drop whole oldest rounds from the replayed copy.