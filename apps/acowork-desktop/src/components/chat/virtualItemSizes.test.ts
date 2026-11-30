import { describe, expect, it } from "vitest";
import { zeroSizedItems } from "./virtualItemSizes";

/**
 * The rule that decides when the transcript re-measures a row.
 *
 * It exists because a size of 0 is not a small item — it is an unusable one,
 * and `@tanstack/virtual-core` treats a cached size as authoritative.  The
 * row it belongs to renders at its real height while everything below it is
 * positioned as if the row were absent, which on screen is the deliverables
 * row sitting on top of the assistant bubble.
 */
describe("zeroSizedItems", () => {
  it("returns nothing for a healthy list", () => {
    const items = [
      { index: 0, size: 188 },
      { index: 1, size: 83 },
      { index: 2, size: 26 },
    ];
    expect(zeroSizedItems(items)).toEqual([]);
  });

  it("picks out the rows frozen at 0", () => {
    const items = [
      { index: 0, size: 188 },
      { index: 1, size: 0 },
      { index: 2, size: 90 },
    ];
    expect(zeroSizedItems(items)).toEqual([{ index: 1, size: 0 }]);
  });

  it("treats a negative or NaN size as unusable too", () => {
    const items = [
      { index: 0, size: -1 },
      { index: 1, size: Number.NaN },
    ];
    expect(zeroSizedItems(items).map((i) => i.index)).toEqual([0, 1]);
  });

  it("passes the whole item through, so the caller has key and index", () => {
    const items = [{ index: 4, size: 0, key: "block-b", extra: true }];
    expect(zeroSizedItems(items)[0]).toBe(items[0]);
  });

  it("does not mutate the input", () => {
    const items = [{ index: 0, size: 0 }];
    zeroSizedItems(items);
    expect(items).toEqual([{ index: 0, size: 0 }]);
  });
});