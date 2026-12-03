/**
 * Which blocks a viewport actually shows — as opposed to which blocks are
 * RENDERED.
 *
 * The distinction is the whole point. A virtualizer's rendered window is padded
 * on both sides (`overscan`), because a row must exist before it scrolls into
 * view. So `getVirtualItems()[0]` is `rangeStart - overscan`: with
 * `overscan: 5` it is five blocks ABOVE the first one the reader can see. Saving
 * that as a reading position and restoring it scrolls those five blocks to the
 * top, which lands the reader hundreds — sometimes thousands — of pixels up the
 * history. That is not a bookkeeping nuisance; it is a restore that visibly goes
 * to the wrong place.
 *
 * Visibility is decided against the scroll offset and the viewport, one
 * comparison per span, so it can be asserted without a DOM: the components hand
 * in the measured spans and the DOM's own `scrollTop`/`clientHeight`.
 */
export interface BlockSpan {
    index: number;
    /** Measured top of the row, in the scroll container's content space. */
    start: number;
    /** Measured bottom of the row (`start + size`). */
    end: number;
}

/**
 * Index of the first span that reaches below `offset` — the first block with any
 * pixel inside the viewport. `null` when nothing is rendered.
 */
export function firstVisibleIndexAt(
    spans: readonly BlockSpan[],
    offset: number,
): number | null {
    if (spans.length === 0) return null;
    for (const span of spans) {
        if (span.end > offset) return span.index;
    }
    // Offset past every rendered row (a stale offset, or the rows above are
    // gone): the last rendered row is the honest answer, never "nothing".
    return spans[spans.length - 1]!.index;
}

/**
 * Index of the last span that begins above the viewport's bottom edge — the last
 * block with any pixel inside the viewport. `null` when nothing is rendered.
 */
export function lastVisibleIndexAt(
    spans: readonly BlockSpan[],
    offset: number,
    viewport: number,
): number | null {
    if (spans.length === 0) return null;
    const bottom = offset + viewport;
    let last: number | null = null;
    for (const span of spans) {
        if (span.start < bottom) last = span.index;
        else break;
    }
    return last ?? spans[0]!.index;
}

/**
 * The rendered window's spans, each CLIPPED to the viewport, so a caller can
 * measure how much of a row the reader actually sees (a turn boundary often
 * falls inside the viewport: the tail of one exchange above, the head of the
 * next below — "which row is first" cannot answer which turn is being read).
 */
export function visibleSpanOverlaps(
    spans: readonly BlockSpan[],
    offset: number,
    viewport: number,
): { index: number; overlap: number }[] {
    const bottom = offset + viewport;
    const out: { index: number; overlap: number }[] = [];
    for (const span of spans) {
        const overlap = Math.min(span.end, bottom) - Math.max(span.start, offset);
        if (overlap > 0) out.push({ index: span.index, overlap });
    }
    return out;
}

/** The rendered window as measured spans — the shape both helpers take. */
export function spansOf(
    items: readonly { index: number; start: number; end: number }[],
): BlockSpan[] {
    return items.map((item) => ({ index: item.index, start: item.start, end: item.end }));
}
/**
 * A reading position that can be restored: the block the reader is looking at,
 * and how far into it the viewport sits.
 *
 * The second number is not a detail. `blockId` alone names a block, and a block
 * can be an entire explore run — hundreds of messages, thousands of pixels — so
 * "scroll to that block" means "scroll to the head of that run". Storing the
 * offset too is what makes a session switch come back to the same line instead
 * of to the top of the run it happened to be inside.
 */
export interface ScrollAnchor {
    blockId: string;
    /** Index of the block inside the window's `blocks` array. */
    index: number;
    /** Pixels from the block's top edge to the viewport's top edge (>= 0). */
    offsetWithinBlock: number;
    /**
     * The block's MEASURED height in px — the denominator that turns
     * `offsetWithinBlock` into a fraction. Without it a caller can say only
     * "somewhere in this block", and at a 9px rail pitch that is the difference
     * between motion and a step.
     */
    blockHeight: number;
}
