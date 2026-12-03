/**
 * The transcript's scroll contract, as a pure function of one fact: is this
 * session executing?
 *
 * ## Why this is a separate module
 *
 * These three options are the whole "which end is stable, and when do we
 * follow" decision.  Inlined into `useVirtualizer({...})` they were untestable
 * without rendering a virtualized transcript with a full adapter, so the
 * contract silently drifted: the component grew a hand-written bottom pin, a
 * prepend-compensation offset shift and an init-scroll retry that each rewrote
 * `scrollTop`, and none of them could be asserted.  As data they can.
 *
 * ## The contract
 *
 * A chat transcript is a *reverse feed*: output appends at the tail, history
 * prepends at the head, and the tail item grows token by token.  A
 * start-anchored virtualizer has to be corrected by hand for all three, and
 * every hand correction lands one commit after the visible window was computed
 * from the stale offset — one blank frame per content batch.
 *
 * - `anchorTo: "end"` — always.  The *end* is the stable edge: a prepend keeps
 *   the item the reader is looking at in place, and a size change on the tail
 *   is absorbed as a delta.  This is not about following; it is about not
 *   moving the reader.  An idle session needs it exactly as much as an
 *   executing one.
 * - `followOnAppend` — only while executing.  Following is an *output*
 *   behaviour: the reader stays glued to the newest token.  An idle session
 *   produces no output, so content that grows for other reasons (a page load,
 *   a fold rebuild, a late measurement) must never pull the reader to the
 *   tail.  That pull is what made a restored session end up somewhere other
 *   than where the reader left it.
 * - `scrollEndThreshold` — small but non-zero.  The transcript ends with
 *   `TranscriptBottomSpace` (1/3 viewport), so the resting offset IS the DOM
 *   end (distance 0), and measurement noise of a few pixels must not be read
 *   as "the reader scrolled away".
 */
export const TRANSCRIPT_SCROLL_END_THRESHOLD_PX = 8;

export interface TranscriptScrollPolicy {
  anchorTo: "end";
  followOnAppend: boolean;
  scrollEndThreshold: number;
}

/**
 * @param isExecuting the canonical `isProcessing(sessionStatus)` signal
 *   (`src/lib/types.ts`) — the same one the send button and the streaming
 *   indicator read.  Never a second notion of "busy".
 */
export function transcriptScrollPolicy(
  isExecuting: boolean,
): TranscriptScrollPolicy {
  return {
    anchorTo: "end",
    followOnAppend: isExecuting,
    scrollEndThreshold: TRANSCRIPT_SCROLL_END_THRESHOLD_PX,
  };
}
