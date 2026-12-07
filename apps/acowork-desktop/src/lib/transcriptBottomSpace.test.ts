/**
 * The transcript's bottom blank — the geometry contract.
 *
 * The blank is content: it lives at the end of the scroll container, so
 * every bottom anchor (`scrollTop = scrollHeight - clientHeight`) lands on
 * the bottom of the blank. These tests pin the two facts the contract
 * rests on:
 *
 *  1. the default blank is a THIRD of the chat area (the mainstream AI chats);
 *  2. the ratio can never reach the viewport height — that would push the
 *     last row out of the virtualizer's window and the transcript would
 *     scroll to an empty screen.
 */
import { describe, expect, it } from "vitest";
import {
  MAX_TRANSCRIPT_BOTTOM_SPACE_RATIO,
  TRANSCRIPT_BOTTOM_SPACE_RATIO,
  bottomSpaceCssLength,
  clampBottomSpaceRatio,
  contentBottomGap,
  tailBlankPx,
} from "./transcriptBottomSpace";

describe("transcript bottom space", () => {
  it("keeps a third of the chat area blank by default", () => {
    expect(TRANSCRIPT_BOTTOM_SPACE_RATIO).toBeCloseTo(1 / 3, 10);
    expect(parseFloat(bottomSpaceCssLength())).toBeCloseTo(33.3333, 3);
  });

  it("expresses the blank as a share of the viewport (a percentage, not pixels)", () => {
    expect(bottomSpaceCssLength(0.25)).toBe("25%");
    expect(parseFloat(bottomSpaceCssLength(1 / 3))).toBeCloseTo(33.3333, 3);
  });

  it("never lets the blank reach the viewport height", () => {
    // The virtualizer renders only the rows intersecting the visible
    // window; a blank of a full viewport would start that window past the
    // last row and the last message would vanish.
    expect(clampBottomSpaceRatio(1)).toBe(MAX_TRANSCRIPT_BOTTOM_SPACE_RATIO);
    expect(clampBottomSpaceRatio(5)).toBe(MAX_TRANSCRIPT_BOTTOM_SPACE_RATIO);
    expect(bottomSpaceCssLength(2)).toBe(
      `${MAX_TRANSCRIPT_BOTTOM_SPACE_RATIO * 100}%`,
    );
    expect(clampBottomSpaceRatio(1)).toBeLessThan(1);
  });

  it("reads a non-positive or broken request as no blank at all", () => {
    expect(clampBottomSpaceRatio(0)).toBe(0);
    expect(clampBottomSpaceRatio(-1)).toBe(0);
    expect(clampBottomSpaceRatio(Number.NaN)).toBe(0);
    expect(bottomSpaceCssLength(0)).toBe("0%");
  });
});

/**
 * The measurement every scroll judgement reads: distance to the LAST ROW, not
 * to the bottom of the container. Getting this wrong is what made a reader
 * sitting on the newest message count as "scrolled away".
 */
describe("distance to the last row", () => {
  const el = (scrollTop: number, clientHeight = 300, scrollHeight = 1000) => ({
    scrollHeight,
    scrollTop,
    clientHeight,
  });

  it("subtracts the blank from the distance to the container's bottom", () => {
    // 300px viewport, a third blank: the last row bottoms out 100px above max.
    expect(tailBlankPx({ clientHeight: 300 })).toBeCloseTo(100, 10);
    expect(contentBottomGap(el(600))).toBe(0);
    // Inside the blank the reader is still past the last row, never negative.
    expect(contentBottomGap(el(700))).toBe(0);
    expect(contentBottomGap(el(520))).toBe(80);
  });

  it("reads a container that does not overflow as no gap at all", () => {
    expect(contentBottomGap(el(0, 300, 200))).toBe(0);
  });
});
