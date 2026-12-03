# Chat Transcript Scroll Contract

> Version: v1.0 | Updated: 2026-12-03

---

## 1. The problem (measured facts)

Switching or restoring a session made the Deliverables row flicker about five
times; scrolling up a few rows and then switching away and back refreshed the
transcript repeatedly and landed on the wrong position. The probe logs
(`[vml]` / `[deliv]` / `[sc]`) gave the evidence:

| Observation | Value | Meaning |
|-------------|-------|---------|
| `blocks` during restore | 6 → 60 → 81 → 115 → 142 → 170 | the transcript grows in batches while restoring |
| the commit where it grew | `range=[0..17]` but `top=262` (stale) | the visible window was computed from an **expired offset** |
| the next frame | `top=7558`, `range=[50..59]` | the bottom pin corrected the offset only then |
| `[deliv] unmount/mount` | once per batch, five in total | the deliverables row left the window and remounted |

The root cause was not "content loads slowly" but a **wrong contract**: a
start-anchored virtualizer, plus three hand-written `scrollTop` writers on the
outside (bottom pin, prepend compensation, init-scroll rAF retry). Every writer
ran one commit behind the virtualizer, so each batch committed one frame of DOM
whose window did not contain the tail, and repaired it in the next frame.

## 2. The contract (this decision)

A chat transcript is a **reversed feed**: output appends at the tail, history
prepends at the head, and the tail entry keeps growing while streaming.

| Option | Value | Rationale |
|--------|-------|-----------|
| `anchorTo` | `"end"` (always) | The stable edge is the **tail**. A prepend does not move the reader's eye; a tail size change is absorbed as a delta. Independent of "do we follow". |
| `followOnAppend` | `isExecuting` | Following is an **output behaviour**: only an executing session has output. Content growth in an idle session (paging, fold rebuild, late measurement) must never pull the reader to the bottom. |
| `scrollEndThreshold` | `8px` | The transcript keeps a third of the viewport blank below the last row, so the resting position already sits at the DOM end (distance 0); a few pixels of measurement noise must not read as "the reader left the bottom". |
| the browser's native `overflow-anchor` | **off** (`[overflow-anchor:none]`, see §3) | Native anchoring rewrites `scrollTop` **in a frame that runs no React render**, so the app cannot observe it; it corrects against our end anchoring and the difference is exactly those few pixels. Two compensations cannot own one viewport. |

`isExecuting` is the existing single signal `isProcessing(sessionStatus)`
(`src/lib/types.ts`) — the same source the send button and the streaming
indicator read; there is no second notion of "busy".

## 3. Layering

| Layer | Module | Responsibility |
|-------|--------|----------------|
| Data model | `transcriptScrollPolicy.ts` | Pure function: `isExecuting → { anchorTo, followOnAppend, scrollEndThreshold }`, assertable without rendering. |
| Middleware | `VirtualMessageList` + `useScrollController` | Declare intent only; the scroll physics belong to virtual-core. **No component writes `scrollTop` any more.** |
| Middleware | `transcriptViewportClass.ts` | The one declaration that native scroll anchoring is off; the three transcript surfaces (`ChatPanel` / `AgentChatView` / `GroupChatPanel`) may only reference it, never hand-copy it. |
| Business | `ChatPanel` | Passes `isExecuting: sending` and stays out of the scroll maths. |

## 4. What landed

- New `apps/acowork-desktop/src/components/chat/transcriptScrollPolicy.ts` (+ 3 unit tests).
- `VirtualMessageList.tsx`: `useVirtualizer` takes `...transcriptScrollPolicy(sending)`;
  the bottom pin is gone (`pinToBottomRef` / `lastPinTopRef` / `pinDeadlineRef`
  and the commit-time layout effect); `scrollToBottom()` now calls
  `virtualizer.scrollToEnd({behavior:"auto"})`.
- `useScrollController.ts`: the prepend shift effect is gone; `liveUpdate`'s
  auto-follow is gated by `isExecutingRef`; new config field `isExecuting: boolean`.
- `ChatPanel.tsx`: passes `isExecuting: sending`.
- Tests: two new cases (an idle session does not follow after three growths; a
  switch to executing follows immediately), and the existing 53 pass.

Second batch (the residual few-pixel beat):

- New `apps/acowork-desktop/src/components/chat/transcriptViewportClass.ts`
  (`TRANSCRIPT_VIEWPORT_ANCHOR_CLASS`); all three transcript viewports now
  reference it. Previously the exec and group surfaces hand-copied
  `[overflow-anchor:none]` and `ChatPanel` — the surface that anchors hardest —
  did not have it at all.
- New guard test `transcriptViewportClass.test.ts` (7 cases): the token's value;
  each of the three surfaces imports it and applies it to a `className`; none of
  them re-types the literal.
- All temporary probes removed (`[vml]` / `[vml-jump]` / `[deliv]` / `[sc]`).

## 4.2 Third batch: turn-based navigation and the `/turns` contract

The right unit for restoration is not a page, a pixel, or a block — it is a
TURN (one human message plus everything the agent did until the next human
message). The other three all drift:

| Unit | Why it is unstable |
|------|--------------------|
| Pixel | Fonts, code highlighting, mermaid, images and fold state all change height |
| Block index | The window is rebuilt per page, so the index moves; an explore run folds into one block and the position inside it is lost |
| Message offset (page) | Guessing a page from a message index rounds to a page boundary; the saved block is not in the page that boundary loads, which is why a restore landed "many records above" |

So the data source and the display logic are split (this round's decision):

| Owner | What |
|-------|------|
| **Server (`GET /sessions/{sid}/turns`, §5.2.2 of the protocol doc)** | The turn sequence itself: each turn's `[start,end)` raw span, its navigation key (the id of the first visible row), and `turn_total` / `message_total`. `limit` counts TURNS and a turn always comes back whole; `tail=true` anchors to the end; `rows=false` returns spans only. |
| **Client** | Every display policy: how many turns fill a page (`pageTurnCount`, using the observed `renderedRatio` to account for explore collapse), the 30-mark sliding window (`railWindow`), clicking an unloaded turn = `offset=turnIndex&limit=n`, and the rail's highlight read back from "visible blocks → raw rows → turn" (`dominantTurnIndex`, majority of pixels, ties to the later turn). |

Client modules, by layer:

| Layer | Module | Responsibility |
|-------|--------|----------------|
| Data model | `turnLedger.ts` | Pure data: merge a `/turns` response (wire → model), totals, row→turn lookup, rail marks, page sizing, majority-of-pixels turn choice. No DOM, no React. |
| Data model | `railWindow.ts` | Pure: where the rail's window sits (show all / centre the anchor / park at the tail / clamp at both ends). |
| Middleware | `lib/turns-api.ts` | Transport: URL building (`offset=0`, `limit=0`, `tail`, `rows=false` must be actually sent) and error semantics (a non-2xx is an error, not an empty page). |
| Middleware | `chatStore.loadTurnWindow` / `probeTurnTotal` | One navigation slot (`loadSequence` + `abortController`); a turn jump REPLACES the window rather than merging — a merge leaves a hole while the offset/limit cursor describes a contiguous window. |
| Business | `ChatPanel` | Saves `(turnKey, turnIndex, turnTotal, firstVisibleBlockId, blockOffset)`; a restore probes the totals first, trusts the index when `turnTotal` matches, otherwise verifies it against `turnKey`; the position inside the turn lands exactly via the existing `scrollToBlockId(id, blockOffset)`. |

Invariants:

1. **The rail's length is the server's `turn_total`**, never the number of turns
   folded out of the loaded blocks — that number follows the scroll position
   ("a fresh session shows a few ticks; scroll a bit and more appear").
2. **An unloaded turn is still a clickable address** (`RailMark.loaded === false`,
   drawn slightly dimmer); clicking it fetches `offset=k`.
3. **A live new turn needs a fresh probe**: when the tail block becomes a human
   message, `probeTurnTotal()` runs once — otherwise `turn_total` is one short
   and the turn the reader is watching has no highlight.
4. **A failed jump (`key === null`) is not an error**: the session is shorter than
   the rail believed; converge `turn_total` and release the pin.

## 5. Alternatives (not taken)

| Option | Verdict |
|--------|---------|
| react-virtuoso + `firstItemIndex` | Workable, but it means maintaining two virtualization stacks, and the prepend bookkeeping is still our code. |
| `@virtuoso.dev/message-list` | Hits this exact problem (`prepend` / `items-change` / `auto-scroll-to-bottom`) but is **commercially licensed** and closed source. |
| A bespoke intent state machine | Still "fix the current one", with every edge case hand-tested; let the library own the physics first, then decide whether one is needed. |

## 6. Rollback

A single commit: delete `transcriptScrollPolicy.ts`, restore the pin and the
prepend compensation, restore `liveUpdate`'s single gate. No data model, no
protocol, no migration.

## 7. Open questions

1. **The residual 4px beat**: diagnosed and fixed. The logs proved our anchoring
   was not the error — in steady state every frame satisfied
   `top === sh − clientHeight` and `total` stopped changing at 16245; the motion
   happened **between two renders** (a `scrollTop` write with no React render),
   and the only mechanism with that signature is the browser's native scroll
   anchoring. Turned off per §2 and held by `transcriptViewportClass.test.ts`.
2. **Unstable deliverables row id**: `deriveDeliverables` keys off `turn[0].id`,
   and a fold merge takes it from `block-…` to `msg-…`, breaking the "stable key"
   premise. It must be generated from the turn's first **message** id.
3. **Restore state machine (next step)**: a single arbiter over
   `loading → placing → settled`; during `placing` the four paging entries are
   closed, and a failed anchor placement **no longer** falls back to the bottom.