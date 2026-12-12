/**
 * `TurnRail.tsx` — the transcript's turn index, as a component.
 *
 * The rail is presentation only: it draws marks for the window it is handed and
 * reports the clicked TURN INDEX. Which turns exist (and which of them have
 * their rows loaded) is the ledger's answer — so these cases feed it marks
 * directly instead of deriving them from a block window, which is exactly the
 * coupling the rail used to have and that made a fresh session show only a few
 * marks.
 *
 * Pinned here:
 *   - one mark per turn, the active one distinguishable, a mark with no rows
 *     still a target;
 *   - the whole row is the hit area (a 2px dash is unhittable at speed);
 *   - the marks are drawn at the caller-measured displacement (no animation of
 *     its own), and a clicked hump rides its own mark;
 *   - a fixed-size hover bubble that never steals the click it describes.
 */
import { act, fireEvent, render } from "@testing-library/react";
import { createRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { RAIL_MAX_MARKS } from "./railWindow";
import {
    RAIL_ROW_PITCH_PX,
    RAIL_TRAVEL_MS,
    TurnRail,
    type TurnRailHandle,
} from "./TurnRail";
import type { RailMark } from "./turnLedger";

/** Marks for `count` turns; `unloaded` names the indices with no rows yet. */
const marksFor = (count: number, unloaded: number[] = []): RailMark[] =>
    Array.from({ length: count }, (_, i) => ({
        turnIndex: i,
        turnKey: unloaded.includes(i) ? null : `turn-u${i}`,
        loaded: !unloaded.includes(i),
    }));

/** The window the strip declares it is showing (its start row). */
const windowStart = (container: HTMLElement): string | undefined =>
    container
        .querySelector('[data-testid="turn-rail-viewport"]')!
        .getAttribute("data-window-start") ?? undefined;

describe("TurnRail", () => {
    afterEach(() => {
        vi.restoreAllMocks();
    });

    it("renders one mark per turn and marks the active one", () => {
        const { container } = render(
            <TurnRail marks={marksFor(3)} activeIndex={1} onSelectTurn={() => {}} />,
        );
        const marks = container.querySelectorAll('[data-testid="turn-rail-marks"] button');
        expect(marks).toHaveLength(3);
        expect(marks[1]!.getAttribute("aria-current")).toBe("true");
        expect(marks[0]!.getAttribute("aria-current")).toBeNull();
    });

    it("puts a match head on the ACTIVE mark only", () => {
        // Focus is a shape, not only a contrast step: the active dash grows a
        // dot on its left. A plain colour difference was easy to lose in a
        // column of thirty 2px dashes.
        const { container } = render(
            <TurnRail marks={marksFor(3)} activeIndex={1} onSelectTurn={() => {}} />,
        );
        const heads = container.querySelectorAll('[data-testid="turn-rail-head"]');
        expect(heads).toHaveLength(1);
        const row = container.querySelector('[data-turn-index="1"]') as HTMLElement;
        // The head is the row's FIRST child, i.e. left of the dash.
        expect(row.firstElementChild).toBe(heads[0]);
    });

    it("reports the clicked TURN INDEX, which is a real address even when unloaded", () => {
        const onSelectTurn = vi.fn();
        const { container } = render(
            <TurnRail marks={marksFor(3, [0])} activeIndex={null} onSelectTurn={onSelectTurn} />,
        );
        fireEvent.click(container.querySelectorAll('[data-testid="turn-rail-marks"] button')[0]!);
        expect(onSelectTurn).toHaveBeenCalledWith(0);
        // A mark the client has no rows for is still clickable — that click is
        // what fetches the turn. Marked on the row so the dash can read dimmer.
        expect(
            container.querySelector('[data-turn-index="0"]')!.getAttribute("data-turn-loaded"),
        ).toBe("false");
        expect(
            container.querySelector('[data-turn-index="1"]')!.getAttribute("data-turn-loaded"),
        ).toBe("true");
    });

    it("makes the WHOLE row the hit area, with the dash as its child", () => {
        // A 2px dash is unhittable at speed and leaves the gaps between dashes
        // dead — a click there fell through to the transcript underneath.
        const { container } = render(
            <TurnRail marks={marksFor(2)} activeIndex={null} onSelectTurn={() => {}} />,
        );
        const strip = container.firstElementChild as HTMLElement;
        // Marks live inside the sliding wrapper (window-move animation).
        const marks = strip.querySelector('[data-testid="turn-rail-marks"]') as HTMLElement;
        const rows = Array.from(marks.children) as HTMLElement[];
        expect(rows).toHaveLength(2);
        for (const row of rows) {
            expect(row.tagName).toBe("BUTTON");
            // One full-pitch row: a fixed row height and no gap between rows, so
            // the rows tile the strip and every pixel belongs to one turn.
            expect(row.style.height).toBe(`${RAIL_ROW_PITCH_PX}px`);
            expect(row.className).toContain("w-full");
            const dash = row.firstElementChild as HTMLElement;
            expect(dash.tagName).toBe("SPAN");
            expect(dash.className).toContain("h-[2px]");
        }
        expect(strip.className).not.toMatch(/gap-/);
        expect(marks.className).not.toMatch(/gap-/);
    });

    it("draws the marks at the displacement the caller measured", () => {
        // The rail does not animate anything: the caller measures how far the
        // reader has travelled into the current turn and hands it in, every
        // scroll frame. That is what makes the motion pixel-level instead of a
        // step with a tween on it.
        const rail = createRef<TurnRailHandle>();
        const { container } = render(
            <TurnRail ref={rail} marks={marksFor(60)} activeIndex={40} onSelectTurn={() => {}} />,
        );
        const marks = container.querySelector('[data-testid="turn-rail-marks"]') as HTMLElement;
        expect(marks.style.transform).toBe("");
        act(() => rail.current!.setOffsetPx(-4.5));
        expect(marks.style.transform).toBe("translateY(-4.5px)");
        // Back to rest leaves no inline style behind, so the element keeps its
        // natural position (a `translateY(0px)` would create a containing block
        // and quiet-fix layout for free — not a trade worth taking).
        act(() => rail.current!.setOffsetPx(0));
        expect(marks.style.transform).toBe("");
    });

    it("keeps the displacement across a re-render", () => {
        // The transcript re-renders on every measured scroll; a re-render must
        // not undo what the caller just wrote.
        const rail = createRef<TurnRailHandle>();
        const { rerender } = render(
            <TurnRail ref={rail} marks={marksFor(60)} activeIndex={40} onSelectTurn={() => {}} />,
        );
        act(() => rail.current!.setOffsetPx(-6));
        const marks = () =>
            document.querySelector('[data-testid="turn-rail-marks"]') as HTMLElement;
        rerender(<TurnRail ref={rail} marks={marksFor(60)} activeIndex={40} onSelectTurn={() => {}} />);
        expect(marks().style.transform).toBe("translateY(-6px)");
    });

    it("keeps a clicked hump on its own mark while the window slides", () => {
        // The gesture the reader expects: the wave bulges WHERE they clicked,
        // then the bulge travels with the mark to the centre — it must not be
        // recomputed from the pointer's pixel position, which the sliding marks
        // would sweep past.
        const { container, rerender } = render(
            <TurnRail marks={marksFor(60)} activeIndex={null} onSelectTurn={() => {}} />,
        );
        const dashOf = (turnIndex: number) =>
            (container.querySelector(`[data-turn-index="${turnIndex}"] span:last-child`) as HTMLElement).style.transform;
        // A mark inside the parked window (the tail half of the history).
        const clickedIndex = 60 - RAIL_MAX_MARKS + 4;
        fireEvent.click(container.querySelector(`[data-turn-index="${clickedIndex}"]`) as HTMLElement);
        rerender(<TurnRail marks={marksFor(60)} activeIndex={clickedIndex} onSelectTurn={() => {}} />);
        expect(dashOf(clickedIndex)).toBe("scaleX(3.000)");
        // Its neighbour is smaller, the far marks are untouched: a hump, not a flash.
        expect(dashOf(clickedIndex + 1)).toMatch(/scaleX\([12]\./);
        expect(dashOf(clickedIndex + 8)).toBe("scaleX(1.000)");
        // The caller echoes the click back as the active turn, which re-centres
        // the window …
        expect(windowStart(container)).toBe(String(clickedIndex - Math.floor(RAIL_MAX_MARKS / 2)));
        // … and the hump is STILL on the clicked mark, at its new offset.
        expect(dashOf(clickedIndex)).toBe("scaleX(3.000)");
    });

    it("centres on whatever the caller reports as active (the pin lives there)", () => {
        // The rail holds no anchor of its own: only the caller sees the wheel
        // and the pointer-down that mean "the reader took over", so only the
        // caller can release a click pin. The rail just follows `activeIndex`.
        const { container, rerender } = render(
            <TurnRail marks={marksFor(60)} activeIndex={null} onSelectTurn={() => {}} />,
        );
        // No active turn → parked at the tail.
        expect(windowStart(container)).toBe(String(60 - RAIL_MAX_MARKS));
        rerender(<TurnRail marks={marksFor(60)} activeIndex={4} onSelectTurn={() => {}} />);
        const current = container.querySelector('[aria-current="true"]');
        expect(current).not.toBeNull();
        expect((current as HTMLElement).dataset.turnIndex).toBe("4");
        // The window followed: turn 4 is centred, so the window starts at 0.
        expect(windowStart(container)).toBe("0");
    });

    it("shows a FIXED-SIZE bubble with the hovered turn's opening message", async () => {
        const preview = { user: "我点了这个位置" };
        const previewOf = vi.fn(() => preview);
        const { container } = render(
            <TurnRail marks={marksFor(2)} activeIndex={null} onSelectTurn={() => {}} previewOf={previewOf} />,
        );
        const strip = container.firstElementChild as HTMLElement;
        const rows = Array.from(strip.querySelectorAll<HTMLElement>("[data-turn-index]"));
        rows.forEach((row, i) => {
            const top = i * RAIL_ROW_PITCH_PX;
            row.getBoundingClientRect = () =>
                ({ top, height: RAIL_ROW_PITCH_PX, bottom: top + RAIL_ROW_PITCH_PX, left: 0, right: 28, width: 28, x: 0, y: top, toJSON: () => ({}) }) as DOMRect;
        });
        expect(container.querySelector('[data-testid="turn-rail-preview"]')).toBeNull();
        // jsdom has no PointerEvent, so `fireEvent.pointerMove` drops clientY;
        // a MouseEvent under the pointermove name carries the coordinates React
        // reads. (Same trick for any test that drives pointer geometry.)
        fireEvent(strip, new MouseEvent("pointermove", { clientY: RAIL_ROW_PITCH_PX + 1, clientX: 10, bubbles: true }));
        // The hover pass rides the commit budget (lib/frameBudget), so it lands
        // on the next FRAME rather than inside the event handler. One frame of
        // latency is the price of not re-measuring on every one of a 1000 Hz
        // mouse's moves; advance past it.
        await act(async () => {
            await new Promise((resolve) => setTimeout(resolve, 50));
        });
        const bubble = container.querySelector('[data-testid="turn-rail-preview"]') as HTMLElement;
        expect(bubble).not.toBeNull();
        // The bubble names a TURN INDEX — the rail does not know keys for turns
        // it has not loaded, and does not need to.
        expect(previewOf).toHaveBeenCalledWith(1);
        expect(bubble.textContent).toContain("我点了这个位置");
        // USER-ONLY on purpose: the reply has no reliable "last row", and a
        // wrong second line is worse than none (see ./turnPreview.ts).
        expect(bubble.textContent).not.toContain("已按你说的重写。");
        // Fixed size, never in the way of the click it describes.
        expect(bubble.className).toContain("h-[104px]");
        expect(bubble.className).toContain("w-[320px]");
        expect(bubble.className).toContain("pointer-events-none");
        // Leaving the rail takes it away again.
        // React derives `pointerleave` from a bubbling `pointerout` whose
        // relatedTarget is outside the strip.
        fireEvent.pointerOut(strip, { relatedTarget: document.body });
        expect(container.querySelector('[data-testid="turn-rail-preview"]')).toBeNull();
    });

    it("resolves a click that lands between two marks to the nearest one", () => {
        // At a 9px pitch the gaps belong to the strip, not to a row: a click there
        // used to do nothing at all, which reads as "the rail ignored me".
        const onSelectTurn = vi.fn();
        const { container } = render(
            <TurnRail marks={marksFor(2)} activeIndex={null} onSelectTurn={onSelectTurn} />,
        );
        const strip = container.firstElementChild as HTMLElement;
        const rows = Array.from(strip.querySelectorAll<HTMLElement>("[data-turn-index]"));
        const HEIGHT = 9;
        rows.forEach((row, i) => {
            const top = i * HEIGHT;
            row.getBoundingClientRect = () =>
                ({ top, height: HEIGHT, bottom: top + HEIGHT, left: 0, right: 28, width: 28, x: 0, y: top, toJSON: () => ({}) }) as DOMRect;
        });
        // A point in the gap below the second row's centre, closer to it than to the first.
        fireEvent.click(strip, { clientY: 12 });
        expect(onSelectTurn).toHaveBeenCalledWith(1);
    });

    it("TRAVELS to the clicked turn instead of jumping there", () => {
        // A click re-centres the window: the marks are re-laid out on the other
        // side of the move, which is a jump of up to half a window and cannot be
        // expressed by the caller's continuous offset. It is compensated for one
        // travel, so the column appears to stay put and then move.
        const frames: Array<(now: number) => void> = [];
        vi.spyOn(globalThis, "requestAnimationFrame").mockImplementation((cb) => {
            frames.push(cb as (now: number) => void);
            return frames.length;
        });
        vi.spyOn(globalThis, "cancelAnimationFrame").mockImplementation(() => {});
        const frame = (now: number) =>
            act(() => {
                for (const cb of frames.splice(0)) cb(now);
            });
        const rail = createRef<TurnRailHandle>();
        const marks = () =>
            document.querySelector('[data-testid="turn-rail-marks"]') as HTMLElement;
        const prop = () => {
            const match = /translateY\((-?[\d.]+)px\)/.exec(marks().style.transform);
            return match === null ? 0 : Number(match[1]);
        };
        const { rerender } = render(
            <TurnRail ref={rail} marks={marksFor(60)} activeIndex={null} onSelectTurn={() => {}} />,
        );
        // Mid-turn, part way into the last turn of the parked window.
        act(() => rail.current!.setOffsetPx(-4.5));
        expect(prop()).toBe(-4.5);
        // The window re-centres on turn 40, which moves its start from row 30 to
        // row 25: five rows, each shift re-laying the marks five pitches away.
        rerender(<TurnRail ref={rail} marks={marksFor(60)} activeIndex={40} onSelectTurn={() => {}} />);
        const shiftPx = -5 * RAIL_ROW_PITCH_PX;
        // First frame: still drawn where it was, so nothing has jumped.
        frame(0);
        expect(prop()).toBeCloseTo(-4.5 + shiftPx, 3);
        // Half way: between the two ends, i.e. it is moving rather than cutting.
        frame(RAIL_TRAVEL_MS / 2);
        expect(prop()).toBeGreaterThan(-4.5 + shiftPx);
        expect(prop()).toBeLessThan(-4.5);
        // Landed, with the caller's own offset intact underneath.
        frame(RAIL_TRAVEL_MS);
        expect(prop()).toBe(-4.5);
    });

    it("treats a ONE-ROW window shift as scrolling, and adds no travel", () => {
        // Scrolling crosses turns constantly, one row at a time. The caller's
        // continuous offset already carries that move — travelling it again here
        // would lag a pixel-level gesture behind the mouse.
        vi.spyOn(globalThis, "requestAnimationFrame").mockImplementation(() => 1);
        const rail = createRef<TurnRailHandle>();
        const { rerender } = render(
            <TurnRail ref={rail} marks={marksFor(60)} activeIndex={30} onSelectTurn={() => {}} />,
        );
        act(() => rail.current!.setOffsetPx(-6));
        rerender(<TurnRail ref={rail} marks={marksFor(60)} activeIndex={31} onSelectTurn={() => {}} />);
        const marks = document.querySelector('[data-testid="turn-rail-marks"]') as HTMLElement;
        expect(marks.style.transform).toBe("translateY(-6px)");
        expect(globalThis.requestAnimationFrame).not.toHaveBeenCalled();
    });

    it("keeps the rows on BOTH sides of the window, clipped to a window-sized box", () => {
        // The regression this pins: with only the window's own rows in the DOM, a
        // move left a hole at the leading edge (nothing to draw there) and dashes
        // hanging out of the pane (nothing to clip them) — "the marks move out of
        // the window".
        const { container } = render(
            <TurnRail marks={marksFor(60)} activeIndex={30} onSelectTurn={() => {}} />,
        );
        const viewport = container.querySelector('[data-testid="turn-rail-viewport"]') as HTMLElement;
        const start = Number(viewport.dataset.windowStart);
        const shown = Number(viewport.dataset.windowShown);
        expect(start).toBe(30 - Math.floor(RAIL_MAX_MARKS / 2));
        expect(shown).toBe(RAIL_MAX_MARKS);
        // The viewport is exactly the window: rows taller than that are clipped.
        expect(viewport.style.height).toBe(`${shown * RAIL_ROW_PITCH_PX}px`);
        expect(viewport.className).toContain("overflow-hidden");
        // Slack on both sides, so a half-window move has rows to bring in.
        const indices = Array.from(
            container.querySelectorAll<HTMLElement>("[data-turn-index]"),
            (row) => Number(row.dataset.turnIndex),
        );
        expect(indices[0]).toBe(start - Math.ceil(shown / 2));
        expect(indices[indices.length - 1]).toBe(start + shown + Math.ceil(shown / 2) - 1);
        // A row is placed by its distance from the window start — which is what a
        // move translates, and negative tops are how a leaving row is drawn.
        const rowAt = (turnIndex: number) =>
            container.querySelector(`[data-turn-index="${turnIndex}"]`) as HTMLElement;
        expect(rowAt(start).style.top).toBe("0px");
        expect(rowAt(start + 3).style.top).toBe(`${3 * RAIL_ROW_PITCH_PX}px`);
        expect(rowAt(start - 2).style.top).toBe(`${-2 * RAIL_ROW_PITCH_PX}px`);
    });

    it("renders nothing for a session with no turns", () => {
        const { container } = render(
            <TurnRail marks={[]} activeIndex={null} onSelectTurn={() => {}} />,
        );
        expect(container.firstChild).toBeNull();
    });
});