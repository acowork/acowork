/**
 * ADR-135 D12 U3: the readonly child transcript renders through
 * `components/common/VirtualRowList` (AGENTS.md "chat transcript rendering
 * is windowed and memoized") and its live poll keeps the message identity.
 *
 * Smoke + contract: rows come out of the virtualized shell (a positioned row
 * wrapper per block, not a bare `.map`), and the 1.5 s poll tears down on
 * unmount.
 */
import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

const { SubagentReadonlyView } = await import("./SubagentReadonlyView");
const { useAgentStore } = await import("../../stores/agentStore");
const { useChatStore } = await import("../../stores/chatStore");
const { useSubagentCapsuleStore } = await import("../../stores/subagentCapsuleStore");

const AGENT = "agent-ro";
const PARENT = "parent-ro";
const CHILD = "child-ro";

const PAGE = {
  messages: [
    {
      id: "e1",
      role: "user",
      content: "look into the schema",
      timestamp: 1700000000000,
    },
    {
      id: "e2",
      role: "assistant",
      content: "the schema is fine",
      timestamp: 1700000001000,
    },
  ],
  readonly: true,
};

let fetchSpy: ReturnType<typeof vi.spyOn>;

beforeEach(() => {
  vi.useFakeTimers();
  useAgentStore.setState({ agents: {} } as never);
  useChatStore.setState({
    agentStates: {
      [AGENT]: { activeSessionId: PARENT, sessionStates: {} },
    },
  } as never);
  useSubagentCapsuleStore.setState({ agents: {} });
  useSubagentCapsuleStore.getState().openCapsule(
    AGENT,
    {
      name: "explorer",
      childSessionId: CHILD,
      summary: "",
      parentSessionId: PARENT,
      liveStatus: "running",
    },
    { activate: true, notify: false },
  );
  fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation(async (input: unknown) => {
    if (String(input).includes("/messages")) {
      return {
        ok: true,
        json: async () => PAGE,
      } as unknown as Response;
    }
    return { ok: true, json: async () => ({}) } as unknown as Response;
  });
});

afterEach(() => {
  fetchSpy.mockRestore();
  vi.useRealTimers();
});

describe("SubagentReadonlyView", () => {
  it("renders the child transcript through the windowed row shell", async () => {
    render(<SubagentReadonlyView agentId={AGENT} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByTestId("subagent-readonly-view")).toBeTruthy();
    expect(screen.getByText("look into the schema")).toBeTruthy();
    expect(screen.getByText("the schema is fine")).toBeTruthy();
    // VirtualRowList marks measured rows with data-index on the positioned
    // wrapper — a plain `.map` would have none.
    expect(document.querySelectorAll("[data-index]").length).toBeGreaterThan(0);
  });

  it("keeps polling while the child is live and stops on unmount", async () => {
    const { unmount } = render(<SubagentReadonlyView agentId={AGENT} />);
    const polls = () =>
      fetchSpy.mock.calls.filter((c) => String(c[0]).includes("/messages")).length;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1500);
    });
    expect(polls()).toBeGreaterThanOrEqual(2);
    const seen = polls();
    unmount();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5000);
    });
    expect(polls()).toBe(seen);
  });
});
