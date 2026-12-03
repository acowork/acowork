/**
 * `visibleBlockRange.ts` — "visible" is not "rendered".
 *
 * The regression this pins: the reading position was saved as
 * `virtualizer.getVirtualItems()[0]`, i.e. the first RENDERED row. The rendered
 * window pads the visible range by `overscan` on both sides, so with
 * `overscan: 5` that row is five blocks above the one the reader was looking at.
 * Restoring it scrolled those five blocks to the top — a session switch that
 * came back "far up the history", not a few pixels off.
 */
import { describe, expect, it } from "vitest";
import { firstVisibleIndexAt, lastVisibleIndexAt, spansOf } from "./visibleBlockRange";

/** Ten rendered rows of 100px, the reader sitting at row 5's top edge. */
const ROW = 100;
const spans = Array.from({ length: 10 }, (_, i) => ({
    index: i,
    start: i * ROW,
    end: (i + 1) * ROW,
}));

describe("firstVisibleIndexAt", () => {
    it("returns the row at the offset, NOT the first rendered row (overscan)", () => {
        expect(firstVisibleIndexAt(spans, 500)).toBe(5);
        expect(firstVisibleIndexAt(spans, 520)).toBe(5);
        expect(firstVisibleIndexAt(spans, 0)).toBe(0);
    });

    it("resolves an offset that falls inside the row gap to the following row", () => {
        // Rows are measured without the virtualizer's gap; 4px of empty space
        // belongs to the NEXT row, which is what the reader sees below it.
        const gapped = [
            { index: 0, start: 0, end: 96 },
            { index: 1, start: 100, end: 196 },
        ];
        expect(firstVisibleIndexAt(gapped, 98)).toBe(1);
    });

    it("falls back to the last rendered row when the offset is stale", () => {
        expect(firstVisibleIndexAt(spans, 99_999)).toBe(9);
    });

    it("is null when nothing is rendered", () => {
        expect(firstVisibleIndexAt([], 0)).toBeNull();
    });

    it("accepts the virtualizer's own items through spansOf", () => {
        expect(spansOf(spans)).toEqual(spans);
    });
});

describe("lastVisibleIndexAt", () => {
    it("stops at the row whose top is past the viewport's bottom edge", () => {
        // 735px viewport from 500 → bottom edge 1235 → rows 5..9 (row 10 does
        // not exist here), row 9 starts at 900 < 1235.
        expect(lastVisibleIndexAt(spans, 500, 735)).toBe(9);
        expect(lastVisibleIndexAt(spans, 500, 100)).toBe(5);
    });

    it("never reports a row above the offset", () => {
        expect(lastVisibleIndexAt(spans, 950, 10)).toBe(9);
    });

    it("is null when nothing is rendered", () => {
        expect(lastVisibleIndexAt([], 0, 700)).toBeNull();
    });
});