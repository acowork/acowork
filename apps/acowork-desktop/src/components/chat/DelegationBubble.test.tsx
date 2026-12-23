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
});
