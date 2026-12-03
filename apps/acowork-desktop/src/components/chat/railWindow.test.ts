/**
 * `railWindow.ts` — where the rail's sliding window sits.
 *
 * The whole point of the window is that a 300-turn session stays clickable: at
 * most `RAIL_MAX_MARKS` rows, and the window walks the history instead of
 * shrinking the marks. These cases pin the three rules (fit all / centre the
 * active turn / park at the tail) and the two clamps (never before the first,
 * never past the last).
 */
import { describe, expect, it } from "vitest";
import { RAIL_MAX_MARKS, railSlideOffsetPx, railWindow } from "./railWindow";

describe("railWindow: a capped window that slides", () => {
    const MAX = RAIL_MAX_MARKS;
    const HALF = Math.floor(MAX / 2);

    it("shows the whole history when it fits", () => {
        expect(railWindow(7, 0)).toEqual({ start: 0, shown: 7 });
        expect(railWindow(MAX, MAX - 1)).toEqual({ start: 0, shown: MAX });
    });

    it("parks at the bottom when nothing is active (a session opens at its tail)", () => {
        expect(railWindow(300, null)).toEqual({ start: 300 - MAX, shown: MAX });
    });

    it("centres the active turn, pulling marks into view on both sides", () => {
        // Reading turn 50: the window is centred on it.
        expect(railWindow(300, 50)).toEqual({ start: 50 - HALF, shown: MAX });
        // Clicking the top mark of that window moves the window up by HALF.
        expect(railWindow(300, 50 - HALF)).toEqual({ start: 50 - MAX, shown: MAX });
        // …and so on until the first turn: the window stops at 0.
        expect(railWindow(300, 3)).toEqual({ start: 0, shown: MAX });
    });

    it("stops at the last window instead of sliding past the tail", () => {
        expect(railWindow(300, 299)).toEqual({ start: 300 - MAX, shown: MAX });
        expect(railWindow(300, 300 - HALF)).toEqual({ start: 300 - MAX, shown: MAX });
    });

    it("never asks for more marks than there are turns", () => {
        expect(railWindow(0, 5)).toEqual({ start: 0, shown: 0 });
        expect(railWindow(5, 99)).toEqual({ start: 0, shown: 5 });
    });
});


describe("railSlideOffsetPx: the strip follows the reader", () => {
    const ledger = (turnTotal: number) => ({ turnTotal });

    it("is the fraction of the turn, one row of travel per turn", () => {
        // 12.25 on a 9px pitch: the column has come a quarter of the way from
        // turn 12 to turn 13, so it is drawn 2.25px up (the marks travel up as
        // newer turns arrive).
        expect(railSlideOffsetPx(ledger(100), 12.25, 9)).toBeCloseTo(-2.25, 5);
        expect(railSlideOffsetPx(ledger(100), 12, 9)).toBeCloseTo(0, 5);
        expect(railSlideOffsetPx(ledger(100), 12.5, 9)).toBeCloseTo(-4.5, 5);
    });

    it("is zero when the window is parked because every turn fits", () => {
        // Nothing slides, so a displaced strip would just sit off its ticks.
        expect(railSlideOffsetPx(ledger(RAIL_MAX_MARKS), 3.5, 9)).toBe(0);
        expect(railSlideOffsetPx(ledger(3), 1.4, 9)).toBe(0);
    });

    it("stops at the last turn, whose window cannot slide further", () => {
        expect(railSlideOffsetPx(ledger(100), 99, 9)).toBe(0);
        expect(railSlideOffsetPx(ledger(100), 99.7, 9)).toBe(0);
        // One turn earlier it still travels — up to the moment it hands over.
        expect(railSlideOffsetPx(ledger(100), 98.5, 9)).toBeCloseTo(-4.5, 5);
    });

    it("has nothing to draw without a measurement", () => {
        expect(railSlideOffsetPx(ledger(100), null, 9)).toBe(0);
    });
});
