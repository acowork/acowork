// @vitest-environment jsdom
/**
 * The transcript's bottom blank — the rendered block.
 *
 * The component is deliberately dumb AND deliberately sizeless: one empty box
 * a third of the chat area tall, fixed by the module's constant so that the
 * "distance to the last row" rule cannot disagree with the box it measures.
 * What matters is that it renders INSIDE the scroll container (it is content,
 * not decoration); the geometry and the clamp are pinned in
 * lib/transcriptBottomSpace.test.ts, the scroll maths in the shell's tests.
 */
import { render } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { TranscriptBottomSpace } from "./TranscriptBottomSpace";

describe("TranscriptBottomSpace", () => {
  it("renders an empty, decorative block sized to the ratio", () => {
    const { getByTestId } = render(<TranscriptBottomSpace />);
    const el = getByTestId("transcript-bottom-space");
    expect(parseFloat(el.style.height)).toBeCloseTo(33.3333, 3);
    expect(el.getAttribute("aria-hidden")).toBe("true");
    expect(el.textContent).toBe("");
  });

});
