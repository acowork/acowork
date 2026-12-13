/**
 * useComposerAutofocus — focus the composer when the open conversation changes.
 *
 * Pins the contract: a new sessionKey focuses the field; a null key or an
 * open aria-modal dialog does not steal the caret.
 */
import { describe, expect, it, vi, beforeEach, afterEach } from "vitest";
import { render, act } from "@testing-library/react";
import { useRef } from "react";
import { useComposerAutofocus } from "./useComposerAutofocus";

function Harness({ sessionKey }: { sessionKey: string | null }) {
  const ref = useRef<HTMLTextAreaElement | null>(null);
  useComposerAutofocus(ref, sessionKey);
  return <textarea ref={ref} data-testid="composer" />;
}

describe("useComposerAutofocus", () => {
  let raf: typeof requestAnimationFrame;
  let caf: typeof cancelAnimationFrame;

  beforeEach(() => {
    raf = globalThis.requestAnimationFrame;
    caf = globalThis.cancelAnimationFrame;
    // Flush the scheduled focus in the same tick so assertions stay sync.
    globalThis.requestAnimationFrame = (cb: FrameRequestCallback) => {
      cb(0);
      return 1;
    };
    globalThis.cancelAnimationFrame = vi.fn();
  });

  afterEach(() => {
    globalThis.requestAnimationFrame = raf;
    globalThis.cancelAnimationFrame = caf;
    document.querySelectorAll('[aria-modal="true"]').forEach((n) => n.remove());
  });

  it("focuses the textarea when a session key is present", () => {
    const { getByTestId } = render(<Harness sessionKey="agent:sess-1" />);
    expect(document.activeElement).toBe(getByTestId("composer"));
  });

  it("re-focuses when the session key changes", () => {
    const { getByTestId, rerender } = render(
      <Harness sessionKey="agent:sess-1" />,
    );
    const ta = getByTestId("composer");
    // Blur to simulate the human clicking the session list before the new
    // conversation mounts — the switch must reclaim the caret.
    act(() => {
      ta.blur();
    });
    expect(document.activeElement).not.toBe(ta);

    rerender(<Harness sessionKey="agent:sess-2" />);
    expect(document.activeElement).toBe(ta);
  });

  it("does nothing while sessionKey is null (spinner / empty pane)", () => {
    const { getByTestId } = render(<Harness sessionKey={null} />);
    expect(document.activeElement).not.toBe(getByTestId("composer"));
  });

  it("does not steal focus from an open aria-modal dialog", () => {
    const modal = document.createElement("div");
    modal.setAttribute("aria-modal", "true");
    document.body.appendChild(modal);

    const { getByTestId } = render(<Harness sessionKey="agent:sess-1" />);
    expect(document.activeElement).not.toBe(getByTestId("composer"));
  });
});
