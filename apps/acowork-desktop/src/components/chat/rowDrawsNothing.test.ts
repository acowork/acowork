import { describe, expect, it } from "vitest";
import { rowDrawsNothing } from "./messageParts";
import { DELIVERABLES_META_TYPE, REVOCATIONS_META_TYPE } from "../../lib/deliverableFiles";

/**
 * The row-hiding rule the transcript's estimator and renderer share.
 *
 * It is worth a test because the two used to disagree: the renderer returned
 * null for the mid-turn deliverables banner, the estimator still reserved a
 * deliverables row's height for it, and a row that draws nothing is 0px tall —
 * which `measureIfSized` deliberately never reports — so the reservation stayed
 * in the scroll content as a blank between the last visible row and the phase
 * line for as long as the turn ran.
 */
const row = (metaType: string) => ({ type: "system", metadata: { type: metaType } });

describe("rowDrawsNothing", () => {
  it("hides the deliverables banner only while it is the mid-turn tail", () => {
    const banner = row(DELIVERABLES_META_TYPE);
    expect(rowDrawsNothing(banner, true, true)).toBe(true);
    // Idle: the banner is the turn's settlement and has to be visible.
    expect(rowDrawsNothing(banner, true, false)).toBe(false);
    // A finished turn's banner is never the tail and is always visible.
    expect(rowDrawsNothing(banner, false, true)).toBe(false);
  });

  it("always hides a revocation row, streaming or idle", () => {
    const revocation = row(REVOCATIONS_META_TYPE);
    expect(rowDrawsNothing(revocation, true, true)).toBe(true);
    expect(rowDrawsNothing(revocation, false, false)).toBe(true);
  });

  it("draws ordinary rows and empty blocks", () => {
    expect(rowDrawsNothing({ type: "assistant" }, true, true)).toBe(false);
    expect(rowDrawsNothing(undefined, true, true)).toBe(false);
  });
});
