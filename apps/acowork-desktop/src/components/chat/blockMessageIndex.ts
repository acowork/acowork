/**
 * Where a `MessageBlock` sits in the session's MESSAGE list.
 *
 * A block index is not a message index, and the two are not even close: the
 * folder in ./messageFolder.ts collapses many messages into one block (an
 * explore run is a single block holding dozens of tool rows), so counting
 * blocks under-counts messages by however much the fold compresses.
 *
 * This matters because two different cursors coexist:
 *   - the virtualizer indexes BLOCKS (`getVirtualItems()[0].index`);
 *   - pagination indexes MESSAGES (`messageOffset`, `loadPageForMessage`).
 * A restore that saves a block index and later feeds it to the message cursor
 * lands a page or two EARLIER than the reader was — the wrong page is loaded,
 * the saved block is not in it, and the fallback positions the viewport at the
 * edge of that older page, which reads as "it jumped way up the history".
 *
 * The translation is exact because the blocks partition the loaded messages in
 * order (§ "every virtualRow.index maps directly to a MessageBlock"), so the
 * messages before block `i` are the sum of `items.length` over `i` preceding
 * blocks. The prefix sums are cached per blocks array — the pane asks for this
 * on every scroll event, and the array identity is stable until the month of
 * blocks changes.
 */
import { blockIndexOfRawMessage, type MessageBlock } from "./messageFolder";

/** `starts[i]` = number of RAW rows before block `i`; `starts[n]` = total. */
const prefixCache = new WeakMap<readonly MessageBlock[], number[]>();

/**
 * The width a block occupies in the session's RAW row coordinates.
 *
 * `rawCount`, NOT `items.length`. A folded explore run is ONE block holding one
 * synthetic stub row, but it addresses dozens of raw rows (`stub.rawCount`), and
 * every cursor in this module — `messageOffset`, a turn's `[start, end)` — is in
 * raw coordinates. Summing `items.length` therefore under-counted by the width of
 * every run in the window, and the drift grew with each one: the rail then named
 * a turn several exchanges above the one on screen ("scroll up one notch and the
 * focus jumps five marks"). `blockIndexOfRawMessage` has always used `rawCount`
 * for the same reason; this is the same arithmetic, read the other way.
 */
function rawWidth(block: MessageBlock | undefined): number {
    if (!block) return 0;
    return block.rawCount ?? block.items.length;
}

function messageStarts(blocks: readonly MessageBlock[]): number[] {
    const cached = prefixCache.get(blocks);
    if (cached !== undefined && cached.length === blocks.length + 1) return cached;
    const starts = new Array<number>(blocks.length + 1);
    starts[0] = 0;
    for (let i = 0; i < blocks.length; i++) {
        starts[i + 1] = starts[i] + rawWidth(blocks[i]);
    }
    prefixCache.set(blocks, starts);
    return starts;
}

/**
 * Number of messages that precede `blockIndex` (0 when the block is the first,
 * the whole window when the index is at or past the end).
 */
export function messagesBeforeBlock(
    blocks: readonly MessageBlock[],
    blockIndex: number,
): number {
    if (blocks.length === 0 || blockIndex <= 0) return 0;
    const starts = messageStarts(blocks);
    return blockIndex >= blocks.length ? starts[blocks.length] : starts[blockIndex] ?? 0;
}

/**
 * The block a turn starts on — the id to hand to `scrollToBlockId`.
 *
 * A turn's navigation key (`turnKey`) is the ID OF ITS FIRST MESSAGE, and a
 * block id is NOT a message id: the folder names blocks `block-${first.id}`. So
 * the key identifies the turn, and this function turns it into a scroll target.
 * Passing a `turnKey` straight to `scrollToBlockId` never matches — it silently
 * does nothing, which is why the translation lives here, in the module whose
 * whole job is block ↔ message coordinates.
 *
 * `null` when the turn's first row is not in the loaded window.
 */
export function firstBlockIdOfTurn(
    blocks: readonly MessageBlock[],
    rawBase: number,
    span: { start: number; end: number },
): string | null {
    const index = blockIndexOfRawMessage(blocks, span.start, rawBase);
    if (index < 0) return null;
    return blocks[index]?.blockId ?? null;
}

/**
 * The viewport top as a FRACTIONAL raw row.
 *
 * `absoluteMessageIndexAt` answers "which row does this block start on", which is
 * a step function: it is the same number for the whole height of the block. A
 * caller that has to move something CONTINUOUSLY with the scroll (the turn rail's
 * strip) needs the position inside the block too, or it can only move in steps.
 * `progress` is that pixel fraction (0 at the block's top edge, 1 at its bottom),
 * scaled to the block's raw width so the answer stays in raw coordinates.
 */
export function fractionalRawRowAt(
    blocks: readonly MessageBlock[],
    blockIndex: number,
    messageOffset: number,
    progress: number,
): number {
    const base = absoluteMessageIndexAt(blocks, blockIndex, messageOffset);
    const width = rawWidth(blocks[blockIndex]);
    const p = progress <= 0 ? 0 : progress >= 1 ? 1 : progress;
    return base + p * width;
}

/**
 * Absolute index of the block's first message inside the session, given the
 * adapter's `messageOffset` (the absolute index of `blocks[0]`'s first message).
 */
export function absoluteMessageIndexAt(
    blocks: readonly MessageBlock[],
    blockIndex: number,
    messageOffset: number,
): number {
    return Math.max(0, messageOffset) + messagesBeforeBlock(blocks, blockIndex);
}