/**
 * The turn ledger — what the client KNOWS about a session's turns.
 *
 * `turnIndex.ts` answers "how do I navigate by turns"; this module answers
 * "which turns exist and where are they". The distinction is the whole point of
 * `GET /sessions/{sid}/turns`:
 *
 *   - The turn sequence is a property of the session log, so the SERVER owns it.
 *     Deriving it from the loaded block window (`turnsOf`) made every window
 *     boundary produce a truncated turn — the "a fresh session shows only a few
 *     ticks, scroll a bit and more appear" defect, and the reason a rail could
 *     not show an index of the whole session.
 *   - How many marks fit, which one slides the window, how many turns make a
 *     page: those are display decisions, so the CLIENT owns them.
 *
 * The ledger is the meeting point: the client appends whatever pages the server
 * returned (`applyTurnsPage`) and asks it questions (which turn contains this
 * row, which marks to draw, how many turns to fetch next). It is a pure data
 * model — no fetch, no DOM, no React — so every rule below is testable in
 * isolation.
 *
 * Two coordinate systems meet here and must not be confused:
 *
 *   - `turnIndex` — position in the session's turn sequence. Cheap to page by,
 *     but it SHIFTS when older history is appended or compacted.
 *   - `turnKey` — the `id` of the turn's first visible row. Content-derived, so
 *     it survives a reload; navigation and position restoration key on THIS.
 */

import { RAIL_MAX_MARKS } from "./railWindow";

/** One turn as the server describes it. */
export interface TurnMeta {
    /** Position in the session's turn sequence (0 = oldest). */
    turnIndex: number;
    /** `id` of the turn's first visible row — the navigation key. Empty when
     *  the turn's rows were never fetched (a totals-only probe). */
    turnKey: string;
    /** First raw row coordinate of the turn (inclusive). */
    start: number;
    /** One past the turn's last raw row coordinate (exclusive). */
    end: number;
    /** Raw rows in the turn (an explore run counts at its stored length). */
    messageCount: number;
    /** `false` when the server cut the turn's rows at the transport ceiling. */
    complete: boolean;
    /**
     * The turn in words, when the server was asked for it (`previews=true`).
     *
     * Kept on the META rather than derived from the block window because the
     * rail hovers marks whose rows this client never loaded: a bubble that only
     * worked for the loaded window was reported as "the earlier turns show no
     * preview card at all".
     */
    preview?: TurnPreviewText;
}

/** A turn's text, as `GET /turns?previews=true` reports it (already clipped). */
export interface TurnPreviewText {
    /** The turn's opening human message (empty when it has none). */
    user: string;
}

/** A `GET /turns` response, reduced to what the ledger stores. */
export interface TurnsPageLike {
    turnTotal: number;
    messageTotal: number;
    turns: readonly TurnMeta[];
}

/**
 * What the client knows: the session's turn count plus the turns it has
 * actually seen. A session typically knows only the window it loaded, and that
 * is fine — the rail draws `turnTotal` marks and marks the unknown ones as
 * "not loaded yet", which is what makes a click on them a load.
 */
export interface TurnLedger {
    /** Turns in the WHOLE session (before any paging). */
    turnTotal: number;
    /** Raw rows in the whole session. */
    messageTotal: number;
    /** Turns whose span and key are known, by index. */
    known: ReadonlyMap<number, TurnMeta>;
}

export const EMPTY_LEDGER: TurnLedger = {
    turnTotal: 0,
    messageTotal: 0,
    known: new Map(),
};

/** A ledger with no knowledge at all, but the right identity semantics. */
export function emptyLedger(): TurnLedger {
    return EMPTY_LEDGER;
}

/**
 * Merge one `/turns` page into the ledger.
 *
 * Totals are taken from the response verbatim (the server reports them for the
 * whole session, independent of `offset`/`limit`) — a client must never derive
 * them from what it has loaded, which is exactly the bug this replaces. Known
 * turns accumulate; a later page never erases an earlier one, so scrolling back
 * and forth does not empty the rail.
 */
export function applyTurnsPage(ledger: TurnLedger, page: TurnsPageLike): TurnLedger {
    const turnTotal = Math.max(0, page.turnTotal);
    const messageTotal = Math.max(0, page.messageTotal);
    if (page.turns.length === 0) {
        // A totals-only probe that changed nothing: keep the identity so
        // subscribers do not re-render (identity-preserving store updates).
        if (turnTotal === ledger.turnTotal && messageTotal === ledger.messageTotal) {
            return ledger;
        }
        // Totals moved but this page carries no turns: `known` is untouched,
        // and so is its identity — only the two counters are new facts.
        return { turnTotal, messageTotal, known: ledger.known };
    }
    // ── A page that CARRIES turns must be a fixpoint when it teaches nothing ──
    // The ledger is a cache of the server's index, and a cache has to be
    // idempotent under a re-read of the same bytes: probing `/turns` again while
    // a sent turn has not reached the log yet returns exactly what we already
    // hold, and answering that with a new ledger identity is a STORE WRITE that
    // no fact justifies. It used to answer with one every time (the empty-page
    // guard above never fires for a tail probe, which asks for 30 turns), and a
    // subscriber that reacted to "the ledger changed" by probing again — the turn
    // rail — fed itself at the speed of an HTTP round trip (measured: ~30
    // requests/s for the 2.6 s between a send and its first answer, each one
    // rebuilding the whole transcript snapshot).
    //
    // `max(0, …)` keeps a degenerate server answer from erasing knowledge, so
    // the comparison is against what this call would STORE, not the raw wire.
    if (
        turnTotal === ledger.turnTotal &&
        messageTotal === ledger.messageTotal &&
        page.turns.every((turn) => turnMetaEquals(ledger.known.get(turn.turnIndex), turn))
    ) {
        return ledger;
    }
    // A page that does teach something still hands back every unchanged turn by
    // identity, so a re-read of a page whose newest turn grew repaints that one
    // mark instead of all thirty.
    const known = new Map(ledger.known);
    for (const turn of page.turns) {
        const prev = ledger.known.get(turn.turnIndex);
        known.set(turn.turnIndex, turnMetaEquals(prev, turn) ? prev! : turn);
    }
    return { turnTotal, messageTotal, known };
}

/** Is `a` the same turn as `b`, field for field? `undefined` (never fetched) is
 *  never equal to a turn. The preview is compared too: it is a fact the server
 *  sends (`previews=true`) and the rail draws. */
export function turnMetaEquals(a: TurnMeta | undefined, b: TurnMeta): boolean {
    return (
        !!a &&
        a.turnIndex === b.turnIndex &&
        a.turnKey === b.turnKey &&
        a.start === b.start &&
        a.end === b.end &&
        a.messageCount === b.messageCount &&
        a.complete === b.complete &&
        (a.preview?.user ?? "") === (b.preview?.user ?? "")
    );
}

/**
 * The wire shape a `/turns` response has to satisfy, described structurally on
 * purpose: the model module defines what it consumes and the transport module
 * satisfies it, so neither has to import the other's types (and a field rename
 * on the wire breaks the compile here, not at runtime in the rail).
 */
export interface TurnsWireLike {
    turn_total: number;
    message_total: number;
    turns: readonly {
        turn_index: number;
        turn_key: string;
        start: number;
        end: number;
        message_count: number;
        complete: boolean;
        preview?: TurnPreviewText;
    }[];
}

/** Convert a `/turns` response into the model's shape (wire names → model names). */
export function turnsPageOf(page: TurnsWireLike): TurnsPageLike {
    return {
        turnTotal: page.turn_total,
        messageTotal: page.message_total,
        turns: page.turns.map((turn) => ({
            turnIndex: turn.turn_index,
            turnKey: turn.turn_key,
            start: turn.start,
            end: turn.end,
            messageCount: turn.message_count,
            complete: turn.complete,
            ...(turn.preview
                ? { preview: { user: turn.preview.user } }
                : {}),
        })),
    };
}

/** A session switch resets the ledger — turn indices belong to one log. */
export function resetLedger(page?: TurnsPageLike): TurnLedger {
    return page ? applyTurnsPage(EMPTY_LEDGER, page) : EMPTY_LEDGER;
}

/** The known turn at `turnIndex`, or `null` when it was never fetched. */
export function knownTurn(ledger: TurnLedger, turnIndex: number): TurnMeta | null {
    return ledger.known.get(turnIndex) ?? null;
}

/**
 * The turn index that CONTAINS the given raw row coordinate, or `null` when the
 * row lies outside every known turn.
 *
 * This is how the rail's highlight is chosen: the viewport reports the absolute
 * message index of the row being read, and the ledger — not the block window —
 * says which turn that is. `null` is a real answer: with a windowed ledger, rows
 * from a page the client has since forgotten have no turn, and the caller keeps
 * its previous marker instead of guessing.
 */
export function turnIndexAtRow(ledger: TurnLedger, row: number): number | null {
    for (const turn of ledger.known.values()) {
        if (row >= turn.start && row < turn.end) return turn.turnIndex;
    }
    return null;
}

/** The navigation key of the turn containing `row`, when it is known. */
export function turnKeyAtRow(ledger: TurnLedger, row: number): string | null {
    const index = turnIndexAtRow(ledger, row);
    if (index === null) return null;
    const key = ledger.known.get(index)?.turnKey;
    return key ? key : null;
}

/**
 * Where the reader is in the TURN SEQUENCE, as a fractional index
 * (`12.4` = turn 12, four tenths of the way to turn 13), or `null` when the row
 * lies outside every known turn.
 *
 * This is the rail's ONE positional answer, and it is fractional on purpose. The
 * mark is `Math.floor` of it and the strip's displacement is the fraction, so the
 * two can never disagree: the mark changes at exactly the moment the strip has
 * finished travelling one row, which is what makes the column flow with the
 * scroll instead of stepping. A discrete "which turn is at the top" answer cannot
 * do that — it can only jump, and an animation on top of the jump is a different
 * gesture, not a smoother version of this one.
 */
export function turnPositionAtRow(ledger: TurnLedger, row: number): number | null {
    for (const turn of ledger.known.values()) {
        if (row < turn.start || row >= turn.end) continue;
        const span = turn.end - turn.start;
        const within = span > 0 ? Math.min(0.999, Math.max(0, (row - turn.start) / span)) : 0;
        return Math.min(turn.turnIndex + within, Math.max(0, ledger.turnTotal - 1));
    }
    return null;
}

/**
 * The text a hover bubble shows for `turnIndex`, or `null` when the client holds
 * none — the caller then shows no bubble rather than an empty box.
 */
export function previewOf(ledger: TurnLedger, turnIndex: number): TurnPreviewText | null {
    const preview = ledger.known.get(turnIndex)?.preview;
    if (!preview) return null;
    if (!preview.user) return null;
    return preview;
}

/**
 * The parts of `[first, last]` the ledger cannot answer yet, as contiguous
 * ranges — the read plan for covering a range of the turn sequence.
 *
 * The rail indexes the WHOLE session, so the caller passes `0..turnTotal-1` and
 * fills what comes back until the list is empty (`syncTurnIndex`). Contiguous
 * ranges are what keeps that cheap: one request instead of one per turn, and a
 * turn already known is never asked for twice.
 *
 * `requirePreview = false` asks for SPANS only — the caller learned that this
 * Runtime does not project previews (version skew), so a missing `preview` is not
 * a gap but the shape of every answer, and insisting on it would re-issue the
 * same request forever.
 */
export function unknownWindows(
    ledger: TurnLedger,
    first: number,
    last: number,
    requirePreview = true,
): { from: number; to: number }[] {
    const out: { from: number; to: number }[] = [];
    let open: number | null = null;
    // Never ask for turns the session does not have: the range comes from the
    // rail's window, whose far edge can exceed the turn count after the sequence
    // shrinks, and a turn that does not exist can never become known — asking
    // again is an unbounded loop of identical requests.
    const end = ledger.turnTotal > 0 ? Math.min(last, ledger.turnTotal - 1) : last;
    for (let i = Math.max(0, first); i <= end; i++) {
        const meta = ledger.known.get(i);
        const missing = meta === undefined || (requirePreview && meta.preview === undefined);
        if (missing && open === null) open = i;
        if (!missing && open !== null) {
            out.push({ from: open, to: i - 1 });
            open = null;
        }
    }
    if (open !== null) out.push({ from: open, to: end });
    return out;
}

/** One mark on the rail. */
export interface RailMark {
    /** Position in the session's turn sequence — the load address. */
    turnIndex: number;
    /** Navigation key, or `null` when this turn's rows were never fetched. */
    turnKey: string | null;
    /** Whether the client already holds this turn's span. */
    loaded: boolean;
}

/**
 * The rail's marks: one per turn of the SESSION, which is the only list the rail
 * can draw a moving window from.
 *
 * It deliberately takes no window. It used to — `(ledger, anchor, {start, shown})`
 * — and the caller sliced before handing the list over, so the rail's own
 * `railWindow(length, …)` saw `length === max` on every render and answered
 * `start = 0` for every anchor: the window never moved, a click's half-window
 * re-layout never happened, and the rail's travel-after-click code could not fire
 * once. Cheap to hand over (one small object per turn), and the window has
 * exactly one owner: `railWindow` in ./railWindow.ts, called by the rail.
 */
export function railMarks(ledger: TurnLedger): RailMark[] {
    const marks: RailMark[] = [];
    for (let i = 0; i < ledger.turnTotal; i++) {
        const meta = ledger.known.get(i);
        marks.push({
            turnIndex: i,
            turnKey: meta && meta.turnKey ? meta.turnKey : null,
            loaded: meta !== undefined,
        });
    }
    return marks;
}

/**
 * How many of the newest turns a session-open probe asks the spans of.
 *
 * It must be EXACTLY the number of marks the rail draws. A narrower probe looks
 * harmless — the tail turn is highlightable and its neighbours load on click —
 * but the ledger is the only thing that can answer "which turn is this row in",
 * so every mark whose span is unknown makes the highlight unanswerable: the
 * measured turn goes `null` and the marker FREEZES wherever it last was. That was
 * the reported "scrolling the transcript does not move the focus line" and "the
 * earlier turns show no preview card". A full index scan per open is what the
 * number must avoid at the other end, and `RAIL_MAX_MARKS` is the size of the
 * window this rail will ever draw.
 */
export const TURN_PROBE_TAIL_TURNS = RAIL_MAX_MARKS;

/** How many rendered rows a page should hold — the client's display policy. */
export const PAGE_TARGET_ROWS = 30;

/** Turn width assumed for a session with no known turn yet (raw rows). */
export const DEFAULT_TURN_ROWS = 6;

/**
 * How many consecutive turns to request for one page, starting at `fromIndex`.
 *
 * This is the decision the user explicitly kept on the client: the server
 * answers "give me n turns from k" and knows nothing about viewport heights,
 * fold state or the 30-row target. Two numbers come from the client's own
 * observation instead of the wire:
 *
 *   - `renderedRatio` — rendered rows per raw row, measured on the last page
 *     (`rows.length / rawWidth`). Collapsing explore runs is what makes it fall
 *     below 1, and using it stops a turn of 400 tool rows from being counted as
 *     400 screen rows and fetching a page of one.
 *   - turn widths — known turns report `messageCount`; unknown ones are assumed
 *     to be the average of what has been seen.
 *
 * The result is clamped to `[1, maxTurns]`: always fetch at least one turn (that
 * is the "jump to this turn" case) and never exceed the server's span ceiling.
 */
export function pageTurnCount(
    ledger: TurnLedger,
    fromIndex: number,
    options: {
        targetRows?: number;
        renderedRatio?: number;
        maxTurns?: number;
    } = {},
): number {
    const targetRows = Math.max(1, options.targetRows ?? PAGE_TARGET_ROWS);
    const ratio = options.renderedRatio && options.renderedRatio > 0
        ? Math.min(1, options.renderedRatio)
        : 1;
    const maxTurns = Math.max(1, options.maxTurns ?? 50);

    // Nothing known at all: ask for exactly one turn. That request is also the
    // probe that returns `turn_total`, so guessing a wide page here would only
    // download rows the client cannot size yet.
    if (ledger.turnTotal === 0 && ledger.known.size === 0) return 1;

    let average = DEFAULT_TURN_ROWS;
    if (ledger.known.size > 0) {
        let sum = 0;
        for (const turn of ledger.known.values()) sum += turn.messageCount;
        average = Math.max(1, Math.round(sum / ledger.known.size));
    }

    // Never request turns that the session does not have: `turn_total` bounds
    // the page from above, so a click on the last mark cannot ask for three
    // turns that are all past the end.
    const remaining = ledger.turnTotal > 0
        ? Math.max(1, ledger.turnTotal - fromIndex)
        : maxTurns;
    const ceiling = Math.min(maxTurns, remaining);

    let rows = 0;
    let count = 0;
    while (rows < targetRows && count < ceiling) {
        const meta = ledger.known.get(fromIndex + count);
        const width = meta ? Math.max(1, meta.messageCount) : average;
        rows += width * ratio;
        count++;
        if (meta && meta.end >= ledger.messageTotal) break; // reached the tail
    }
    return Math.max(1, Math.min(count, ceiling));
}