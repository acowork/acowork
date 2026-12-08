// @vitest-environment jsdom
/**
 * `BranchEvidence` — the inside of a branch card (ADR-129 §7).
 *
 * The check that matters is the one a bug already slipped through: when the
 * caller hands in `evidence` (an archive card reads it off the tool call's own
 * arguments), the component must **not** fire a detail request and must **not**
 * sit on its loading skeleton forever. Both failures look like "the card is
 * still loading", which no type checks.
 */
import { render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const fetchBranchDetail = vi.fn();
const fetchBranchRaw = vi.fn();

vi.mock("../../lib/branchCards", async () => {
  const actual = await vi.importActual<typeof import("../../lib/branchCards")>(
    "../../lib/branchCards",
  );
  return {
    ...actual,
    fetchBranchDetail: (...args: unknown[]) => fetchBranchDetail(...args),
    fetchBranchRaw: (...args: unknown[]) => fetchBranchRaw(...args),
  };
});

import { BranchEvidence, __resetBranchCaches } from "./BranchEvidence";

const COORDS = { agentInstanceId: "inst-1", sessionId: "sess-1" };

const DETAIL = {
  id: "B-00007",
  kind: "archive" as const,
  quality: "structured" as const,
  brief: "g → c",
  messages: 12,
  tokens: 0,
  at: "",
  goal: "g",
  conclusion: "c",
  evidence: ["a.rs:1 — x"],
};

beforeEach(() => {
  __resetBranchCaches();
  fetchBranchDetail.mockReset();
  fetchBranchRaw.mockReset();
});

describe("BranchEvidence", () => {
  it("draws the evidence it was given instead of requesting and skeleton-ing", async () => {
    render(
      <BranchEvidence
        branchId="B-00007"
        coords={COORDS}
        showBubbles={false}
        evidence={["a.rs:1 — x", "b.rs:2 — y"]}
      />,
    );
    expect(screen.getByText("a.rs:1 — x")).toBeTruthy();
    expect(screen.queryByText("b.rs:2 — y")).toBeTruthy();
    // No request: the arguments already held the answer.
    expect(fetchBranchDetail).not.toHaveBeenCalled();
    // And no skeleton left pulsing underneath the list we just drew.
    expect(document.querySelector("[data-branch-skeleton]")).toBeNull();
  });

  it("loads on open when nothing was handed in, and trades the skeleton for the list", async () => {
    fetchBranchDetail.mockResolvedValue(DETAIL);
    render(<BranchEvidence branchId="B-00007" coords={COORDS} showBubbles={false} />);
    expect(document.querySelector("[data-branch-skeleton]")).toBeTruthy();
    await waitFor(() => expect(screen.getByText("a.rs:1 — x")).toBeTruthy());
    expect(document.querySelector("[data-branch-skeleton]")).toBeNull();
    expect(fetchBranchDetail).toHaveBeenCalledTimes(1);
  });

  it("keeps a failure on the card and offers one retry", async () => {
    fetchBranchDetail.mockRejectedValueOnce(new Error("500"));
    render(<BranchEvidence branchId="B-00008" coords={COORDS} showBubbles={false} />);
    await waitFor(() =>
      expect(document.querySelector("[data-branch-retry]")).toBeTruthy(),
    );
    const retry = document.querySelector("[data-branch-retry]") as HTMLElement;
    fetchBranchDetail.mockResolvedValueOnce({ ...DETAIL, evidence: ["z.rs:9 — q"] });
    retry.click();
    await waitFor(() => expect(screen.getByText("z.rs:9 — q")).toBeTruthy());
    expect(fetchBranchDetail).toHaveBeenCalledTimes(2);
  });
});