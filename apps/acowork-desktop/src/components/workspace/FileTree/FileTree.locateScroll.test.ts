/**
 * The locate-in-tree scroll rule.
 *
 * The tree's scroll effect re-runs whenever the flattened tree changes —
 * which includes every folder the READER expands. Scrolling again then
 * would yank the tree back to the located file each time they opened
 * anything, so a request scrolls once. It still waits for the target: while
 * the located node has not arrived (its ancestors are still lazy-loading),
 * nothing is remembered and the effect keeps polling.
 */

import { describe, it, expect } from "vitest";

import { nextLocateScroll } from "./FileTree";

describe("nextLocateScroll", () => {
  it("scrolls to the located node when it arrives", () => {
    expect(nextLocateScroll(-1, 7, true)).toEqual({ scrolledSeq: 7, scroll: true });
  });

  it("keeps polling while the located node is not in the tree yet", () => {
    expect(nextLocateScroll(-1, 7, false)).toEqual({ scrolledSeq: -1, scroll: false });
  });

  it("does not scroll again when the reader expands a folder", () => {
    // The tree changed, but this request already scrolled.
    expect(nextLocateScroll(7, 7, true)).toEqual({ scrolledSeq: 7, scroll: false });
  });

  it("scrolls again for the next locate request", () => {
    expect(nextLocateScroll(7, 8, true)).toEqual({ scrolledSeq: 8, scroll: true });
  });
});
