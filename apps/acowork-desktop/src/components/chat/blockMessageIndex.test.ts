/**
 * `blockMessageIndex.ts` — the block-index ↔ message-index translation.
 *
 * The regression this pins: a browsing position was saved as a BLOCK index and
 * restored by adding it to the page cursor, which is a MESSAGE index. Folds
 * compress messages into blocks, so the sum under-counts, the restore loaded a
 * page or two EARLIER, the saved block was not in that window, and the viewport
 * ended up at the edge of the older page — "switch away, switch back" landed
 * far up the history. Only sessions with pagination showed it, which is why it
 * looked like a paging bug: it is exactly that, in one addition.
 */
import { describe, expect, it } from "vitest";
import {
    absoluteMessageIndexAt,
    firstBlockIdOfTurn,
    fractionalRawRowAt,
    messagesBeforeBlock,
} from "./blockMessageIndex";
import { blockIndexOfRawMessage } from "./messageFolder";
import type { MessageBlock } from "./messageFolder";

/** A block whose `items` has `n` rows — only `items.length` is ever read here. */
const block = (n: number): MessageBlock =>
    ({ blockId: `block-${n}`, rawCount: n, items: new Array(n).fill({}) } as unknown as MessageBlock);

// A window shaped like a real one: a user row, an explore run of 12 rows, an
// assistant reply, another run of 30 rows, and the closing reply.
const BLOCKS = [block(1), block(12), block(1), block(30), block(1)];

describe("messagesBeforeBlock", () => {
    it("counts the messages the folds absorbed", () => {
        expect(messagesBeforeBlock(BLOCKS, 0)).toBe(0);
        expect(messagesBeforeBlock(BLOCKS, 1)).toBe(1);
        expect(messagesBeforeBlock(BLOCKS, 2)).toBe(13);
        expect(messagesBeforeBlock(BLOCKS, 3)).toBe(14);
        expect(messagesBeforeBlock(BLOCKS, 4)).toBe(44);
    });

    it("clamps an index past the window to the whole window", () => {
        expect(messagesBeforeBlock(BLOCKS, 99)).toBe(45);
    });

    it("survives an empty window and an empty block", () => {
        expect(messagesBeforeBlock([], 3)).toBe(0);
        expect(messagesBeforeBlock([block(0), block(2)], 1)).toBe(0);
    });

    it("reuses the cached prefix sums for an unchanged blocks array", () => {
        messagesBeforeBlock(BLOCKS, 4); // primes the cache
        const rebuilt = BLOCKS.map((b) => ({ ...b })); // new array, same content
        expect(messagesBeforeBlock(rebuilt, 4)).toBe(44);
    });
});

describe("absoluteMessageIndexAt", () => {
    it("adds the window's page offset", () => {
        expect(absoluteMessageIndexAt(BLOCKS, 0, 120)).toBe(120);
        expect(absoluteMessageIndexAt(BLOCKS, 3, 120)).toBe(134);
    });

    it("is never earlier than the block-index arithmetic, and strictly later after a fold", () => {
        // The old restore hint was `messageOffset + blockIndex`. A block that
        // follows a folded run sits at a later message, so the old arithmetic
        // could only point too early — never too late.
        for (let i = 0; i < BLOCKS.length; i++) {
            expect(absoluteMessageIndexAt(BLOCKS, i, 120)).toBeGreaterThanOrEqual(120 + i);
        }
        // Block 2 follows a 12-row explore run: 13 messages in, not 1.
        expect(absoluteMessageIndexAt(BLOCKS, 2, 120)).toBe(133);
    });

    it("never returns a negative index for a negative offset", () => {
        expect(absoluteMessageIndexAt(BLOCKS, 2, -50)).toBe(13);
    });
});

describe("firstBlockIdOfTurn", () => {
    it("maps a turn key (a message id) to the block that message lives in", () => {
        // A turn key is a MESSAGE id; a block id is `block-${first.id}`. Passing
        // the key to scrollToBlockId would never match, so the translation is
        // the contract this test pins.
        const id = firstBlockIdOfTurn(BLOCKS, 120, { start: 133, end: 140 });
        expect(id).toBe(BLOCKS[2].blockId);
        expect(id).not.toBe(`133`);
    });

    it("returns null when the turn's first row is outside the loaded window", () => {
        expect(firstBlockIdOfTurn(BLOCKS, 120, { start: 4, end: 8 })).toBeNull();
    });
});

describe("raw-row coordinates through a folded run", () => {
    // One block, one synthetic stub row, but 30 raw rows behind it.
    const stub = (rawCount: number): MessageBlock =>
        ({ blockId: `stub-${rawCount}`, rawCount, items: new Array(1).fill({}) } as unknown as MessageBlock);

    it("counts a folded run at its advertised width, not at its row count", () => {
        const blocks = [block(1), stub(30), block(1)];
        expect(messagesBeforeBlock(blocks, 1)).toBe(1);
        // The old arithmetic said 2 and every later block drifted 29 raw rows —
        // enough to land the rail's marker several exchanges above the exchange
        // actually on screen.
        expect(messagesBeforeBlock(blocks, 2)).toBe(31);
        expect(absoluteMessageIndexAt(blocks, 2, 0)).toBe(31);
    });

    it("agrees with blockIndexOfRawMessage in both directions", () => {
        const blocks = [block(1), stub(30), block(1)];
        const firstRowOfLast = absoluteMessageIndexAt(blocks, 2, 120);
        expect(firstRowOfLast).toBe(151);
        expect(blockIndexOfRawMessage(blocks, firstRowOfLast, 120)).toBe(2);
        expect(blockIndexOfRawMessage(blocks, firstRowOfLast - 1, 120)).toBe(1);
    });
});

describe("fractionalRawRowAt: the viewport top as a continuous row", () => {
    // BLOCKS: 1 row at 0, 12 rows at 1, 1 at 13, 30 at 14, 1 at 44.
    it("is the block's first row at its top edge and the next block's at its bottom", () => {
        expect(fractionalRawRowAt(BLOCKS, 3, 0, 0)).toBe(14);
        // Half way down the 30-row run is row 29 — the position the rail slides
        // on, which `absoluteMessageIndexAt` alone pins at 14 for 30 rows' worth
        // of scrolling.
        expect(fractionalRawRowAt(BLOCKS, 3, 0, 0.5)).toBeCloseTo(29, 5);
        expect(fractionalRawRowAt(BLOCKS, 3, 0, 1)).toBe(44);
    });

    it("clamps a nonsense fraction instead of leaving the block", () => {
        expect(fractionalRawRowAt(BLOCKS, 3, 0, -1)).toBe(14);
        expect(fractionalRawRowAt(BLOCKS, 3, 0, 4)).toBe(44);
    });

    it("stays in the same coordinate system as the window's base offset", () => {
        // `messageOffset` is the absolute row of blocks[0]; the fraction must not
        // lose it, or a paged window would report positions from row 0.
        // blocks[1] starts at row 1 of the window and is 12 rows wide: half way
        // down it is row 500 + 1 + 6.
        expect(fractionalRawRowAt(BLOCKS, 1, 500, 0.5)).toBeCloseTo(507, 5);
    });
});
