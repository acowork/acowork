/**
 * The rail's window rules — which slice of a session's turns is on screen.
 *
 * A transcript of 300 exchanges gets 300 marks; at that density the marks are
 * two pixels apart and the rail is a grey edge with no aim. So the rail shows a
 * WINDOW of `RAIL_MAX_MARKS` and the window SLIDES: activating a mark centres
 * it, which pulls more marks into view on the far side, and clicking those walks
 * the window up (or down) the history until it reaches the first (or last)
 * turn.
 *
 * The window is a pure function of "how many turns exist" and "which one is
 * active" — it knows nothing about which turns are loaded, which is what lets a
 * fresh session draw an index of its whole history from `turn_total` alone
 * (`turnLedger.ts`). How many marks there are comes from the ledger; where they
 * sit comes from here; how they look is `TurnRail.tsx`.
 */

/** How many marks the rail shows at once (30 — a longer index than the first
 *  cut, still short enough to keep a 9px row a comfortable click target). More
 *  turns fit by sliding the window, never by shrinking the marks. */
export const RAIL_MAX_MARKS = 30;

/**
 * How far the marks are drawn from their laid-out position, in px — the strip's
 * continuous displacement.
 *
 * The rail shows a window of marks; scrolling slides that window one row per
 * turn. Making the slide an ANIMATION (a transition from the offset to zero)
 * always reads as a step, because between two turns the column is stationary and
 * then something moves. Driving the displacement from the reader's own position
 * does the opposite: `position` is fractional, so the strip is displaced by
 * exactly as much as the reader has travelled into the turn, and the mark changes
 * at the moment the travel completes. Nothing is left to animate.
 *
 * Zero in the two cases where there is nowhere to travel:
 *   - the window is parked because every turn fits (`total <= max`), so sliding
 *     the strip would just shift the marks off the ticks;
 *   - the reader is at the LAST turn, whose window cannot slide further.
 */
export function railSlideOffsetPx(
    ledger: { turnTotal: number },
    position: number | null,
    pitchPx: number,
    max: number = RAIL_MAX_MARKS,
): number {
    if (position === null || ledger.turnTotal <= max) return 0;
    const last = ledger.turnTotal - 1;
    if (position >= last) return 0;
    const clamped = Math.max(0, position);
    const within = clamped - Math.floor(clamped);
    return -within * pitchPx;
}

/**
 * The slice of turns the rail displays.
 *
 * Rules, in the order they matter:
 *   - fewer turns than `max` → show them all, start at 0;
 *   - an anchor (the turn under the viewport, or the one just clicked) → centre
 *     it, so the reader sees where they are AND what is above and below;
 *   - no anchor → park at the bottom, where a session normally starts reading.
 * The window never leaves the transcript: `start` is clamped to the last window.
 */
export function railWindow(
    count: number,
    anchorIndex: number | null,
    max: number = RAIL_MAX_MARKS,
): { start: number; shown: number } {
    const shown = Math.max(0, Math.min(count, max));
    if (shown === 0) return { start: 0, shown: 0 };
    const last = count - shown;
    if (anchorIndex === null || !Number.isFinite(anchorIndex)) return { start: last, shown };
    const centred = anchorIndex - Math.floor(shown / 2);
    return { start: Math.max(0, Math.min(centred, last)), shown };
}