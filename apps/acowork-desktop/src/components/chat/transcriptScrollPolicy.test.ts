import { describe, it, expect } from "vitest";
import {
  TRANSCRIPT_SCROLL_END_THRESHOLD_PX,
  transcriptScrollPolicy,
} from "./transcriptScrollPolicy";

/**
 * The transcript scroll contract.  Three facts, and each one exists because of
 * a specific regression:
 *  - anchor is the END for both states (prepend/size-change stability),
 *  - following is EXECUTING-only (an idle restore must not be pulled to the
 *    tail by page loads / fold rebuilds / late measurements),
 *  - the "at end" threshold stays small but non-zero (bottom space makes the
 *    resting offset the DOM end; a few px must not read as "scrolled away").
 */
describe("transcriptScrollPolicy", () => {
  it("anchors on the end whether or not the session is executing", () => {
    expect(transcriptScrollPolicy(true).anchorTo).toBe("end");
    expect(transcriptScrollPolicy(false).anchorTo).toBe("end");
  });

  it("follows appends only while the session is executing", () => {
    expect(transcriptScrollPolicy(true).followOnAppend).toBe(true);
    expect(transcriptScrollPolicy(false).followOnAppend).toBe(false);
  });

  it("keeps the at-end threshold small but non-zero", () => {
    expect(TRANSCRIPT_SCROLL_END_THRESHOLD_PX).toBeGreaterThan(0);
    // Above a measurement wobble (4px observed on a restored turn), far below
    // a deliberate scroll (a single wheel notch).
    expect(TRANSCRIPT_SCROLL_END_THRESHOLD_PX).toBeLessThanOrEqual(16);
    expect(transcriptScrollPolicy(true).scrollEndThreshold).toBe(
      TRANSCRIPT_SCROLL_END_THRESHOLD_PX,
    );
  });
});
