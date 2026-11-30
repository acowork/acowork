// @vitest-environment jsdom
/**
 * Regression: the ADR-119 deliverables row must be estimated at its real
 * height, not as a generic system notice.
 *
 * The reported symptom was the row drawn ON TOP of the assistant bubble.  Part
 * of that was the virtualizer freezing a row at 0px (pinned by
 * `virtualItemSizes.test.ts`); this file pins the other half.  `system` entries
 * without a matching branch fell through to `SYSTEM_BUBBLE_HEIGHT` (26px) —
 * a single line — while the deliverables row is a title line plus a WRAPPING
 * line of 56px thumbnails and 30px chips.  With 40 chips that is ~250px of
 * real height reserved as 26px, so every row below was placed inside it.
 *
 * The contract the estimator owes the virtualizer is one-sided: never smaller
 * than what renders.  An over-estimate self-corrects on `measureElement`; an
 * under-estimate is the overlap.
 */
import { describe, expect, it, vi } from "vitest";
import { estimateBlockHeight } from "./blockHeightEstimator";
import {
  SYSTEM_BUBBLE_HEIGHT,
  deliverablesRowHeight,
  DELIVERABLES_THUMB_SIZE,
} from "./blockLayout";
import type { MessageBlock } from "./messageFolder";
import type { DeliverableDoc, DeliverableFile } from "../../lib/deliverableFiles";
import type { ChatMessage } from "../../lib/types";

vi.mock("../../lib/logger", () => ({
  log: { warn: vi.fn(), debug: vi.fn(), info: vi.fn(), error: vi.fn() },
  setLevel: vi.fn(),
}));

/** Container width of the messages viewport in the reported session. */
const WIDTH = 900;

function file(n: number): DeliverableFile {
  return {
    workspaceId: "ws",
    relPath: `out/chart-${n}.png`,
    mime: "image/png",
    bytes: 1024,
  };
}

function doc(n: number): DeliverableDoc {
  return { docId: `doc-${n}`, path: `研发/报告-${n}.md`, name: `报告-${n}.md`, version: 1 };
}

function deliverablesBlock(files: DeliverableFile[], docs: DeliverableDoc[] = []): MessageBlock {
  const message = {
    id: "sys-1",
    type: "system",
    content: "",
    timestamp: 1_795_961_903_457,
    metadata: { type: "deliverables" },
    deliverables: { files, docs },
  } as unknown as ChatMessage;
  return {
    blockId: "block-sys-1",
    type: "system",
    items: [message],
    rawCount: 1,
    anchorToLatest: false,
    hasFollowUpReply: false,
    isLive: false,
  };
}

describe("estimateBlockHeight — deliverables row (ADR-119)", () => {
  it("no longer collapses the row into a 26px system notice", () => {
    const height = estimateBlockHeight(0, [deliverablesBlock([file(1)])], WIDTH);
    expect(height).toBeGreaterThan(SYSTEM_BUBBLE_HEIGHT * 3);
  });

  it("reserves the space a thumbnail row actually takes", () => {
    const height = estimateBlockHeight(0, [deliverablesBlock([file(1)])], WIDTH);
    // title line + chip line at thumbnail height, plus the row's own gaps
    expect(height).toBeGreaterThanOrEqual(DELIVERABLES_THUMB_SIZE + 18);
  });

  it("grows with the number of chips", () => {
    const one = estimateBlockHeight(0, [deliverablesBlock([file(1)])], WIDTH);
    const many = estimateBlockHeight(0, [deliverablesBlock([1, 2, 3, 4, 5, 6, 7, 8].map(file))], WIDTH);
    // Eight 56px tiles still fit on one line, so ask for a row that wraps.
    const lots = estimateBlockHeight(0, [deliverablesBlock(
      Array.from({ length: 40 }, (_, i) => file(i)),
    )], WIDTH);
    expect(many).toBeGreaterThanOrEqual(one);
    expect(lots).toBeGreaterThan(one);
  });

  it("counts online-document cards as chips too", () => {
    const filesOnly = estimateBlockHeight(0, [deliverablesBlock([file(1)])], WIDTH);
    const mixed = estimateBlockHeight(0, [deliverablesBlock([file(1)], [doc(1), doc(2)])], WIDTH);
    expect(mixed).toBeGreaterThanOrEqual(filesOnly);
  });

  it("wraps into more lines as the container narrows", () => {
    const chips = [1, 2, 3, 4, 5, 6, 7, 8].map(file);
    const wide = estimateBlockHeight(0, [deliverablesBlock(chips)], 1600);
    const narrow = estimateBlockHeight(0, [deliverablesBlock(chips)], 420);
    expect(narrow).toBeGreaterThan(wide);
  });

  it("falls back to a single line when the width is not measured yet", () => {
    const chips = [1, 2, 3].map(file);
    const zeroWidth = estimateBlockHeight(0, [deliverablesBlock(chips)], 0);
    expect(zeroWidth).toBe(deliverablesRowHeight({ images: 3, others: 0 }, 0));
    expect(zeroWidth).toBeGreaterThan(DELIVERABLES_THUMB_SIZE);
  });

  it("keeps the row's own chrome even with an empty payload", () => {
    const empty = estimateBlockHeight(0, [deliverablesBlock([], [])], WIDTH);
    expect(empty).toBe(deliverablesRowHeight({ images: 0, others: 0 }, WIDTH));
    expect(empty).toBeGreaterThan(0);
  });

  it("counts a text chip at its maximum width, so the estimate is never short", () => {
    // 900px holds exactly three 256px chips (`max-w-[16rem]` + `gap-2`), so
    // four of them must be reserved as two lines.
    const three = deliverablesRowHeight({ images: 0, others: 3 }, WIDTH);
    const four = deliverablesRowHeight({ images: 0, others: 4 }, WIDTH);
    expect(four).toBeGreaterThan(three);
  });

  it("fills a line with thumbnails at their real 56px, not at 256px", () => {
    // The reported session's row is thumbnails only: 40 of them at 996px fit
    // ~16 per line, i.e. three lines.  Counting each at a text chip's 256px
    // would reserve fourteen lines of empty space.
    const height = deliverablesRowHeight({ images: 40, others: 0 }, 996);
    expect(height).toBeLessThan(DELIVERABLES_THUMB_SIZE * 5);
    expect(height).toBeGreaterThan(DELIVERABLES_THUMB_SIZE * 2);
  });
});