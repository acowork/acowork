/**
 * The blank space a chat transcript keeps BELOW its last row.
 *
 * Why it exists: the mainstream AI chats do not end the transcript flush
 * against the composer — the last row floats, and the space below it is
 * empty. The eye reads that space as "the conversation has ended", and it
 * keeps the newest answer off the input box, where a growing composer
 * would otherwise push it around.
 *
 * How it is realised: an empty block at the END of the scroll container's
 * content. The container's scrollHeight grows by that block, and every
 * bottom-anchor in the app writes `scrollTop = scrollHeight - clientHeight`
 * (VirtualRowList's pin, VirtualMessageList's pin, both `scrollToBottom`
 * handles) — so "the bottom" becomes "the bottom of the blank", and the
 * last row lands a third of a screen above the composer. No scroll maths had to
 * change: the blank is content, and the bottom is defined by content.
 *
/**
 * The ONE hard constraint: the blank must stay SMALLER than the viewport
 * (ratio < 1). The virtualizer only renders the rows that intersect the
 * visible window; at the true bottom the visible window starts at
 * `content - (viewport - blank)`. A blank of a full viewport or more would
 * push that start past the last row, and the last message would VANISH from
 * the DOM — a transcript that scrolls to an empty screen. The clamp below
 * is that guard, expressed once.
 */

/**
 * The share of the chat area's height kept blank below the last row.
 * One third — the mainstream AI chats leave a third of the area blank
 * under the newest answer, so the last row does not sit flush against the
 * composer.
 */
export const TRANSCRIPT_BOTTOM_SPACE_RATIO = 1 / 3;

/**
 * The hard ceiling (see the module header): a blank that reaches the
 * viewport height would push the last row out of the virtualizer's window.
 */
export const MAX_TRANSCRIPT_BOTTOM_SPACE_RATIO = 0.9;

/**
 * Clamps a requested ratio into the range the transcript can carry:
 * no blank at all for a non-positive or non-finite request, and never
 * more than `MAX_TRANSCRIPT_BOTTOM_SPACE_RATIO`.
 */
export function clampBottomSpaceRatio(ratio: number): number {
  if (!Number.isFinite(ratio) || ratio <= 0) return 0;
  return Math.min(ratio, MAX_TRANSCRIPT_BOTTOM_SPACE_RATIO);
}

/**
 * The spacer's CSS length: a share of the scroll viewport's content box.
 *
 * A percentage (not a pixel count) is what keeps the blank proportional to
 * the chat area: the viewport is the definite-height box the transcript
 * scrolls in, so the blank tracks a resized window without a measurement
 * pass, and it disappears with it.
 *
 * The premise is the viewport's DEFINITE height (`h-full` inside the app's
 * flex column, which is where every chat surface scrolls). In a pane whose
 * height came from its content, a percentage child resolves to `auto` and
 * the blank simply vanishes — a quiet no-op, never a broken layout.
 *
 * Rounded to four decimals: finer than a pixel on any pane, and it keeps the
 * serialised style a stable string instead of a 17-digit float.
 */
export function bottomSpaceCssLength(
  ratio: number = TRANSCRIPT_BOTTOM_SPACE_RATIO,
): string {
  const percent = Math.round(clampBottomSpaceRatio(ratio) * 1_000_000) / 10_000;
  return `${percent}%`;
}

/**
 * What the blank leaves below the last row, in pixels: the amount of the
 * scroll container's range that is NOT transcript.
 *
 * Zero when the reader's pane is asked about a surface that keeps no blank
 * (the module is written for one that does), so every caller can subtract it
 * unconditionally.
 */
export function tailBlankPx(
  el: { clientHeight: number },
  ratio: number = TRANSCRIPT_BOTTOM_SPACE_RATIO,
): number {
  return el.clientHeight * clampBottomSpaceRatio(ratio);
}

/**
 * Distance from the viewport to the LAST ROW, in pixels — the bottom a READER
 * means, not the bottom of the scroll container.
 *
 * This is the number every "is the reader at the newest content" judgement
 * needs, and the raw `scrollHeight - scrollTop - clientHeight` is not it: the
 * blank below the last row is content to the scroller, so a reader looking
 * straight at the newest message measures a third of a screen "from the
 * bottom" and never counts as being there. That single confusion cost three
 * separate behaviours: follow mode never re-armed on a scroll back down (the
 * arm rule is a distance test), the back-to-bottom arrow stayed lit while the
 * last row was fully on screen, and a session closed at the last row reopened
 * scrolled to the top of the page instead (`atBottom` snapshot). Clamped at
 * zero: a container that does not overflow has no gap at all.
 */
export function contentBottomGap(
  el: { scrollHeight: number; scrollTop: number; clientHeight: number },
  ratio: number = TRANSCRIPT_BOTTOM_SPACE_RATIO,
): number {
  const raw = el.scrollHeight - el.scrollTop - el.clientHeight - tailBlankPx(el, ratio);
  return Math.max(0, raw);
}
