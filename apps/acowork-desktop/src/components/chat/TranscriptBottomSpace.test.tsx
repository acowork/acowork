// @vitest-environment jsdom
/**
 * The transcript's bottom blank — the rendered block.
 *
 * The component is deliberately dumb: one empty box whose height is a share
 * of the chat area. What matters is that it renders INSIDE the scroll
 * container (it is content, not decoration) and that its height follows the
 * ratio. The scroll maths it feeds is covered by the shell's own tests.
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

  it("honours a custom ratio", () => {
    const { getByTestId } = render(<TranscriptBottomSpace ratio={0.25} />);
    expect(getByTestId("transcript-bottom-space").style.height).toBe("25%");
  });

  it("never renders a blank as tall as the chat area", () => {
    const { getByTestId } = render(<TranscriptBottomSpace ratio={1} />);
    const height = getByTestId("transcript-bottom-space").style.height;
    expect(parseFloat(height)).toBeLessThan(100);
  });
});
