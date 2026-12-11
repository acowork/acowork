/**
 * `turnLedger.ts` — the client's knowledge of a session's turn sequence.
 *
 * The properties under test are the ones the rail depends on and that the old
 * "fold turns out of the loaded block window" model could not provide:
 *
 *   - totals come from the server and survive any paging (a session does not
 *     appear to lose turns when the window moves);
 *   - a turn keeps its identity across pages (key, not index);
 *   - an unknown turn is a first-class answer (`loaded: false`), not a hole;
 *   - page sizing is a client policy measured from observed rows.
 */
import { describe, expect, it } from "vitest";
import {
    DEFAULT_TURN_ROWS,
    EMPTY_LEDGER,
    PAGE_TARGET_ROWS,
    applyTurnsPage,
    knownTurn,
    pageTurnCount,
    previewOf,
    railMarks,
    resetLedger,
    turnIndexAtRow,
    turnPositionAtRow,
    turnKeyAtRow,
    turnsPageOf,
    unknownWindows,
    type TurnMeta,
} from "./turnLedger";
import type { TurnsWireResponse } from "../../lib/turns-api";
import { railWindow } from "./railWindow";

const turn = (
    turnIndex: number,
    turnKey: string,
    start: number,
    end: number,
    complete = true,
): TurnMeta => ({
    turnIndex,
    turnKey,
    start,
    end,
    messageCount: end - start,
    complete,
});

// Turn 0 [0,5) · turn 1 [5,7) · turn 2 [7,9)
const T0 = turn(0, "m0", 0, 5);
const T1 = turn(1, "m5", 5, 7);
const T2 = turn(2, "m7", 7, 9);

describe("applyTurnsPage", () => {
    it("adopts the server's totals rather than counting loaded turns", () => {
        const ledger = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 137,
            messageTotal: 2064,
            turns: [T0],
        });
        expect(ledger.turnTotal).toBe(137);
        expect(ledger.messageTotal).toBe(2064);
        expect(ledger.known.size).toBe(1);
    });

    it("keeps turns learned from earlier pages (scrolling does not empty the rail)", () => {
        const tail = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 3,
            messageTotal: 9,
            turns: [T2],
        });
        const both = applyTurnsPage(tail, { turnTotal: 3, messageTotal: 9, turns: [T0, T1] });
        expect([...both.known.keys()].sort((a, b) => a - b)).toEqual([0, 1, 2]);
        expect(both.turnTotal).toBe(3);
    });

    it("returns the same ledger for a totals-only probe that changed nothing", () => {
        const ledger = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 3,
            messageTotal: 9,
            turns: [T0],
        });
        const probed = applyTurnsPage(ledger, { turnTotal: 3, messageTotal: 9, turns: [] });
        // Identity, not just equality: subscribers re-render on a new object.
        expect(probed).toBe(ledger);
    });

    it("takes a new turn count from a probe (a live turn closed and a new one opened)", () => {
        const ledger = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 3,
            messageTotal: 9,
            turns: [T0],
        });
        const probed = applyTurnsPage(ledger, { turnTotal: 4, messageTotal: 12, turns: [] });
        expect(probed.turnTotal).toBe(4);
        expect(probed.messageTotal).toBe(12);
        expect(knownTurn(probed, 0)).toEqual(T0);
    });

    // ── The cache contract: a re-read of the same bytes is not a write ──
    //
    // This is the property the turn rail's "re-probe when a new turn opens"
    // trigger depends on. A tail probe always carries turns (limit=30), so the
    // empty-page guard above never covers it; without a content fixpoint, every
    // probe produced a new ledger identity, the rail's own subscription re-armed
    // the probe, and the two together became an HTTP loop at ~30 Hz for the whole
    // time the reader's own message was the last block. See
    // `chatPanelTurnProbe.test.tsx` for the wiring half of that regression.
    it("returns the same ledger when a turn-carrying page teaches nothing", () => {
        const ledger = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 3,
            messageTotal: 9,
            turns: [T1, T2],
        });
        // A fresh response with the same content but all-new object identities —
        // what a JSON parse of the same bytes produces.
        const probed = applyTurnsPage(ledger, {
            turnTotal: 3,
            messageTotal: 9,
            turns: [{ ...T1 }, { ...T2 }],
        });
        expect(probed).toBe(ledger);
    });

    it("keeps the identity of an UNCHANGED turn when the page also teaches a new one", () => {
        const ledger = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 3,
            messageTotal: 9,
            turns: [T1],
        });
        const grew = applyTurnsPage(ledger, {
            turnTotal: 3,
            messageTotal: 9,
            turns: [{ ...T1 }, { ...T2 }],
        });
        expect(grew).not.toBe(ledger);
        // Turn 1 is byte-identical to what the ledger held: a re-read must not
        // hand the rail a new mark object for it.
        expect(knownTurn(grew, 1)).toBe(knownTurn(ledger, 1));
        expect(knownTurn(grew, 2)).toEqual(T2);
    });

    it("replaces a turn whose span or preview changed", () => {
        const withPreview: TurnMeta = { ...T2, preview: { user: "先说这个" } };
        const ledger = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 3,
            messageTotal: 9,
            turns: [T2],
        });
        // The live turn grew one row (an explore step landed) …
        const grown = applyTurnsPage(ledger, {
            turnTotal: 3,
            messageTotal: 10,
            turns: [{ ...T2, end: 10, messageCount: 3 }],
        });
        expect(knownTurn(grown, 2)).toEqual({ ...T2, end: 10, messageCount: 3 });
        // … and a probe that asks for previews after one without them is a fact.
        const previewed = applyTurnsPage(ledger, {
            turnTotal: 3,
            messageTotal: 9,
            turns: [withPreview],
        });
        expect(knownTurn(previewed, 2)).toEqual(withPreview);
    });

    it("does not invent knowledge when a degenerate answer shrinks the totals", () => {
        const ledger = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 3,
            messageTotal: 9,
            turns: [T0, T1, T2],
        });
        // Same content, negative counters: `max(0, …)` maps them to 0, so the
        // totals DO change (3 → 0) and the known turns are kept verbatim.
        const shrunk = applyTurnsPage(ledger, {
            turnTotal: -1,
            messageTotal: -1,
            turns: [{ ...T0 }, { ...T1 }, { ...T2 }],
        });
        expect(shrunk.turnTotal).toBe(0);
        expect([...shrunk.known.keys()].sort((a, b) => a - b)).toEqual([0, 1, 2]);
        expect(knownTurn(shrunk, 0)).toBe(knownTurn(ledger, 0));
    });

    it("never lets a negative or missing total reach the rail", () => {
        const ledger = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: -1,
            messageTotal: -5,
            turns: [],
        });
        expect(ledger.turnTotal).toBe(0);
        expect(ledger.messageTotal).toBe(0);
    });
});

describe("turnsPageOf", () => {
    it("maps a real /turns wire response without renaming drift", () => {
        // Typed as the transport's own response: the structural contract is
        // checked by the compiler here, so a wire-field rename fails the build
        // instead of silently producing a zero-length rail at runtime.
        const wire: TurnsWireResponse = {
            session_id: "s-1",
            turns: [
                {
                    turn_index: 3,
                    turn_key: "m-9",
                    start: 9,
                    end: 14,
                    message_count: 5,
                    complete: true,
                    rows: [],
                },
            ],
            offset: 3,
            limit: 1,
            turn_total: 8,
            message_total: 30,
            count: 1,
            grouped: true,
        };
        const page = turnsPageOf(wire);
        expect(page.turnTotal).toBe(8);
        expect(page.messageTotal).toBe(30);
        expect(page.turns[0]).toEqual({
            turnIndex: 3,
            turnKey: "m-9",
            start: 9,
            end: 14,
            messageCount: 5,
            complete: true,
        });
    });
});

describe("resetLedger", () => {
    it("drops everything on a session switch", () => {
        const ledger = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 3,
            messageTotal: 9,
            turns: [T0, T1],
        });
        const fresh = resetLedger({ turnTotal: 9, messageTotal: 40, turns: [] });
        expect(ledger.known.size).toBe(2);
        expect(fresh.known.size).toBe(0);
        expect(fresh.turnTotal).toBe(9);
    });
});

describe("turnIndexAtRow", () => {
    const ledger = applyTurnsPage(EMPTY_LEDGER, {
        turnTotal: 3,
        messageTotal: 9,
        turns: [T0, T1, T2],
    });

    it("maps a raw row coordinate to its turn, both ends inclusive/exclusive correctly", () => {
        expect(turnIndexAtRow(ledger, 0)).toBe(0);
        expect(turnIndexAtRow(ledger, 4)).toBe(0);
        expect(turnIndexAtRow(ledger, 5)).toBe(1);
        expect(turnIndexAtRow(ledger, 8)).toBe(2);
    });

    it("returns null outside every known turn instead of guessing a neighbour", () => {
        expect(turnIndexAtRow(ledger, 9)).toBeNull();
        expect(turnIndexAtRow(ledger, -1)).toBeNull();
        expect(turnIndexAtRow(EMPTY_LEDGER, 3)).toBeNull();
    });

    it("names the turn by its key, and gives no key for a turn with no rows fetched", () => {
        expect(turnKeyAtRow(ledger, 6)).toBe("m5");
        expect(turnKeyAtRow(ledger, 99)).toBeNull();
    });
});

describe("railMarks", () => {
    const ledger = applyTurnsPage(EMPTY_LEDGER, {
        turnTotal: 5,
        messageTotal: 20,
        turns: [T1, T2],
    });

    it("draws one mark per turn of the SESSION, loaded or not", () => {
        const marks = railMarks(ledger);
        expect(marks.map((m) => m.turnIndex)).toEqual([0, 1, 2, 3, 4]);
        expect(marks.map((m) => m.loaded)).toEqual([false, true, true, false, false]);
        expect(marks.map((m) => m.turnKey)).toEqual([null, "m5", "m7", null, null]);
    });

    it("covers a long session, leaving the WINDOW to the rail", () => {
        // The regression this pins: a pre-sliced list made the rail's own
        // `railWindow` see `length === max` and answer `start = 0` for every
        // anchor, so no click could ever move the column — the reported "the
        // marks jump instead of sliding", and a travel duration with no effect.
        const big = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 300,
            messageTotal: 2000,
            turns: [],
        });
        const marks = railMarks(big);
        expect(marks).toHaveLength(300);
        expect(marks[0]!.turnIndex).toBe(0);
        expect(marks[299]!.turnIndex).toBe(299);
        // … and the rail is what turns it into a window.
        expect(railWindow(marks.length, 270, 30)).toEqual({ start: 255, shown: 30 });
    });
});

describe("turnPositionAtRow (the rail's continuous coordinate)", () => {
    // Turn 0 [0,10) · turn 1 [10,20) · turn 2 [20,30)
    const ledger = () =>
        applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 3,
            messageTotal: 30,
            turns: [turn(0, "k0", 0, 10), turn(1, "k1", 10, 20), turn(2, "k2", 20, 30)],
        });

    it("is fractional inside a turn: the strip travels a whole row per turn", () => {
        // The integer part is the mark, the fraction is the displacement. A
        // quarter of the way into turn 1 must be `1.25`, not `1`.
        expect(turnPositionAtRow(ledger(), 10)).toBe(1);
        expect(turnPositionAtRow(ledger(), 12.5)).toBeCloseTo(1.25, 5);
        expect(turnPositionAtRow(ledger(), 19.5)).toBeCloseTo(1.95, 5);
    });

    it("advances by exactly one per turn boundary, with no gap to jump", () => {
        // Continuity is the property the rail needs: approaching the boundary
        // from below and leaving it from above must give the same position, or
        // the strip would snap on every exchange.
        const near = turnPositionAtRow(ledger(), 19.99)!;
        const past = turnPositionAtRow(ledger(), 20)!;
        expect(near).toBeGreaterThan(1.99);
        expect(near - past).toBeLessThan(0.02);
    });

    it("never names a turn the session does not have", () => {
        const atEnd = turnPositionAtRow(ledger(), 29.99)!;
        expect(atEnd).toBeLessThanOrEqual(2);
        expect(Math.floor(atEnd)).toBe(2);
    });

    it("answers null for a row outside the ledger, so the caller keeps its position", () => {
        expect(turnPositionAtRow(EMPTY_LEDGER, 5)).toBeNull();
        expect(turnPositionAtRow(ledger(), 99)).toBeNull();
    });
});

describe("pageTurnCount", () => {
    it("always asks for at least one turn (the jump-to-this-turn case)", () => {
        expect(pageTurnCount(EMPTY_LEDGER, 0, { renderedRatio: 0.1 })).toBe(1);
    });

    it("grows with the target row count when turns are small", () => {
        const ledger = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 100,
            messageTotal: 600,
            turns: [T0, T1, T2], // 5, 2, 2 rows → average 3
        });
        const count = pageTurnCount(ledger, 3, { targetRows: PAGE_TARGET_ROWS });
        expect(count).toBe(10); // 30 rows / 3-row average
    });

    it("asks for fewer turns when explore collapse already shrank them", () => {
        const ledger = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 100,
            messageTotal: 600,
            turns: [T0, T1, T2],
        });
        // A rendered ratio of 0.25 means 4 raw rows per screen row.
        const count = pageTurnCount(ledger, 3, { targetRows: 30, renderedRatio: 0.25 });
        expect(count).toBe(40);
    });

    it("assumes a default width before any turn is known", () => {
        const ledger = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 10,
            messageTotal: 60,
            turns: [],
        });
        const count = pageTurnCount(ledger, 0, { targetRows: DEFAULT_TURN_ROWS * 3 });
        expect(count).toBe(3);
    });

    it("stops at the tail instead of requesting turns that do not exist", () => {
        const ledger = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 3,
            messageTotal: 9,
            turns: [T0, T1, T2],
        });
        expect(pageTurnCount(ledger, 0, { targetRows: 999 })).toBe(3);
    });

    it("never exceeds the server's span ceiling", () => {
        const ledger = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 5000,
            messageTotal: 30000,
            turns: [],
        });
        const count = pageTurnCount(ledger, 0, { targetRows: 100000, maxTurns: 50 });
        expect(count).toBe(50);
    });
});

describe("previews and the rail window", () => {
    const withPreview = (turnIndex: number, user: string): TurnMeta => ({
        ...turn(turnIndex, `k${turnIndex}`, turnIndex * 2, turnIndex * 2 + 2),
        preview: { user, assistant: `answer ${turnIndex}` },
    });

    it("reads a turn's text from the ledger, not from the loaded window", () => {
        // The rail hovers marks whose rows were NEVER loaded — that is the whole
        // session, not the current page. A preview that lived in the block
        // window could only answer for the few turns on screen.
        const ledger = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 40,
            messageTotal: 80,
            turns: [withPreview(7, "an exchange from long ago")],
        });
        expect(previewOf(ledger, 7)).toEqual({
            user: "an exchange from long ago",
            assistant: "answer 7",
        });
        expect(previewOf(ledger, 8)).toBeNull();
    });

    it("says no bubble for a turn whose text is empty on both sides", () => {
        const ledger = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 2,
            messageTotal: 4,
            turns: [{ ...turn(0, "k0", 0, 2), preview: { user: "", assistant: "" } }],
        });
        expect(previewOf(ledger, 0)).toBeNull();
    });

    it("asks only for the part of the rail window it does not know", () => {
        const ledger = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 100,
            messageTotal: 200,
            turns: [withPreview(3, "known"), turn(4, "k4", 8, 10)],
        });
        // 3 and 4 are known-with-preview / known-without; both ends are missing.
        expect(unknownWindows(ledger, 0, 5)).toEqual([
            { from: 0, to: 2 },
            { from: 4, to: 5 },
        ]);
    });

    it("asks for nothing when the whole window is already known", () => {
        const ledger = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 5,
            messageTotal: 10,
            turns: [withPreview(0, "a"), withPreview(1, "b")],
        });
        expect(unknownWindows(ledger, 0, 1)).toEqual([]);
    });

    it("treats a turn known WITHOUT a preview as still to fetch", () => {
        // A probe (`tail=true&rows=false`) yields spans and keys, no text; the
        // hover would be empty for exactly the turns a reader looks at first.
        const ledger = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 2,
            messageTotal: 4,
            turns: [turn(0, "k0", 0, 2)],
        });
        expect(unknownWindows(ledger, 0, 0)).toEqual([{ from: 0, to: 0 }]);
    });
});

describe("whole-session index (what syncTurnIndex reads)", () => {
    // A turn the server answered IN FULL: span + the preview the rail hovers.
    const pvTurn = (turnIndex: number) => ({
        ...turn(turnIndex, `k${turnIndex}`, turnIndex * 10, turnIndex * 10 + 10),
        preview: { user: `u${turnIndex}` },
    });
    const ledger = () =>
        applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 400,
            messageTotal: 4000,
            // The rail opened on the newest window: turns 370..399 are known.
            turns: Array.from({ length: 30 }, (_, i) => pvTurn(370 + i)),
        });

    it("names ONE contiguous range for everything above the known window", () => {
        // The whole sequence is what the rail indexes, so the read is expressed
        // as "everything I do not have" — one range, filled front to back, which
        // is what turns every mark into a hoverable, resolvable address.
        expect(unknownWindows(ledger(), 0, 399)).toEqual([{ from: 0, to: 369 }]);
    });

    it("has nothing left to read once the sequence is covered", () => {
        const full = applyTurnsPage(ledger(), {
            turnTotal: 400,
            messageTotal: 4000,
            turns: Array.from({ length: 400 }, (_, i) => pvTurn(i)),
        });
        expect(unknownWindows(full, 0, 399)).toEqual([]);
    });

    it("re-reads a turn whose preview never arrived, until it does", () => {
        // A turn with a span but no preview is still a gap for the rail: the mark
        // is resolvable but hovers to nothing. Version skew that answers without
        // previews is `requirePreview = false` — the one case where absence is
        // the shape of every answer rather than a missing fact.
        const spansOnly = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 3,
            messageTotal: 30,
            turns: [turn(0, "k0", 0, 10), turn(1, "k1", 10, 20), turn(2, "k2", 20, 30)],
        });
        expect(unknownWindows(spansOnly, 0, 2)).toEqual([{ from: 0, to: 2 }]);
        expect(unknownWindows(spansOnly, 0, 2, false)).toEqual([]);
    });
});

describe("unknownWindows never loops", () => {
    const ledger = () =>
        applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 100,
            messageTotal: 500,
            turns: [turn(0, "k0", 0, 5)],
        });

    it("stops at the last turn the session has", () => {
        // The rail's window can reach past the sequence after it shrinks; a turn
        // that does not exist can never become known, so asking for it is an
        // unbounded loop of identical requests (the Gateway log flood).
        expect(unknownWindows(ledger(), 90, 119)).toEqual([{ from: 90, to: 99 }]);
    });

    it("asks for spans only when the Runtime cannot project previews", () => {
        const known = applyTurnsPage(EMPTY_LEDGER, {
            turnTotal: 100,
            messageTotal: 500,
            turns: [turn(0, "k0", 0, 5)],
        });
        // Version skew: the answer carries the span and no preview. Treating that
        // as "not fetched" would re-request the same range forever.
        expect(unknownWindows(known, 0, 0, true)).toEqual([{ from: 0, to: 0 }]);
        expect(unknownWindows(known, 0, 0, false)).toEqual([]);
    });
});
