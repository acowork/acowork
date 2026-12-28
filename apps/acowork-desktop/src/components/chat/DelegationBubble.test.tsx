import { describe, expect, it, vi } from "vitest";
import { render, fireEvent } from "@testing-library/react";
import { DelegationBubble } from "./DelegationBubble";

describe("DelegationBubble (ADR-135 D25)", () => {
  it("draws the callee, its state and the latest reply in one bubble", () => {
    const { getByTestId, getByText } = render(
      <DelegationBubble callee="subagent:explorer" state="running" summary="looking into it" />,
    );
    expect(getByText("subagent:explorer")).toBeTruthy();
    expect(getByTestId("subagent-job-card").getAttribute("data-status")).toBe("running");
    expect(getByText("looking into it")).toBeTruthy();
  });

  it("prefers the bot name and role over a hard-coded callee label", () => {
    const { getByText, queryByText } = render(
      <DelegationBubble
        callee="execute"
        state="idle"
        summary="done"
        avatar={{
          agentId: "bot-1",
          displayName: "DeepSeek Harness",
          role: "coding assistant",
        }}
      />,
    );
    expect(getByText("DeepSeek Harness")).toBeTruthy();
    expect(getByText("coding assistant")).toBeTruthy();
    expect(queryByText("execute")).toBeNull();
  });

  it("opens the child transcript only when the caller offers one", () => {
    const onOpen = vi.fn();
    const { getByTestId, rerender } = render(
      <DelegationBubble callee="execute" state="idle" summary="done" onOpen={onOpen} />,
    );
    fireEvent.click(getByTestId("subagent-light-bubble"));
    expect(onOpen).toHaveBeenCalledTimes(1);

    rerender(<DelegationBubble callee="execute" state="idle" summary="done" />);
    expect((getByTestId("subagent-light-bubble") as HTMLButtonElement).disabled).toBe(true);
  });

  it("wears the attention dot while it waits on the human", () => {
    const { getByTestId } = render(
      <DelegationBubble callee="subagent:reviewer" state="waiting_approval" />,
    );
    expect(getByTestId("subagent-bubble-attention-dot")).toBeTruthy();
    expect(getByTestId("subagent-job-card").getAttribute("data-attention")).toBe("true");
  });

  it("marks a human stop as interrupted, not failed", () => {
    const { getByTestId, getAllByText } = render(
      <DelegationBubble callee="execute" state="interrupted" onOpen={() => {}} />,
    );
    expect(getByTestId("subagent-job-card").getAttribute("data-status")).toBe("interrupted");
    expect(getAllByText(/interrupted/i).length).toBeGreaterThan(0);
  });

  it("parks the status as an arrow tag inside the bubble, not in the header", () => {
    const { getByTestId, getByText } = render(
      <DelegationBubble
        callee="execute"
        state="idle"
        summary="commit done"
        avatar={{ agentId: "bot-1", displayName: "Ponytail", role: "engineer" }}
      />,
    );
    const note = getByTestId("subagent-status-note");
    const bubble = getByTestId("subagent-light-bubble");
    expect(bubble.contains(note)).toBe(true);
    expect(note.style.clipPath).toMatch(/polygon/);
    // Themeable solid pill + white ink, never a bare palette class (CSS red line).
    expect(note.className).toMatch(/bg-pill-green/);
    expect(note.className).toMatch(/\btext-white\b/);
    // Float so later lines wrap under the tag (not a flex column indent).
    expect(note.className).toMatch(/\bfloat-left\b/);
    expect(bubble.className).not.toMatch(/\bflex\b/);
    expect(getByText("commit done")).toBeTruthy();
    // Name/role stay in the header; the status word does not.
    expect(getByText("Ponytail").closest("[data-testid='subagent-job-card']")).toBeTruthy();
  });

  it("draws a peer bubble shape, not a bordered capsule card", () => {
    const { getByTestId } = render(
      <DelegationBubble callee="execute" state="idle" summary="done" />,
    );
    const body = getByTestId("subagent-light-bubble");
    expect(body.className).toMatch(/rounded-\[14px\]/);
    expect(body.className).toMatch(/rounded-tl-none/);
    // Opt out of `:root.radius-pill button { 9999px }` — otherwise the
    // bubbleShape corners are wiped into a capsule.
    expect(body.className).toMatch(/\bfixed-radius\b/);
    expect(body.className).not.toMatch(/border-border-outer/);
    // Content column — bubble indented by the avatar gutter, not the whole card.
    expect(body.style.marginLeft).toBe("calc(var(--avatar-size) + var(--avatar-gap))");
  });
});
