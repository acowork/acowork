/**
 * ADR-135 D12: child readonly must pass foldMessages' `block.stub` into
 * ExploreBlock — otherwise a groups=stub page shows "0 steps" with only the
 * user bubble visible.
 */
import { render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({
    t: (key: string, opts?: { count?: number }) =>
      key === "exploreBlock.step" && opts?.count != null
        ? `${opts.count} steps`
        : key,
  }),
}));

const { SubagentReadonlyView } = await import("./SubagentReadonlyView");
const { useAgentStore } = await import("../../stores/agentStore");
const { useChatStore } = await import("../../stores/chatStore");
const { useSubagentCapsuleStore } = await import("../../stores/subagentCapsuleStore");

const AGENT = "agent-stub";
const PARENT = "parent-stub";
const CHILD = "child-stub";

const STUB_PAGE = {
  messages: [
    {
      id: "u1",
      kind: "message",
      role: "user",
      content: "review the diff",
      ts: "2026-12-20T12:00:00.000Z",
    },
    {
      id: "s1",
      kind: "explore_stub",
      role: "assistant",
      content: "",
      ts: "2026-12-20T12:00:01.000Z",
      block_id: "s1",
      metadata: {
        start: 1,
        end: 40,
        raw_count: 39,
        steps: 26,
        tools: ["bash", "file_read"],
      },
    },
    {
      id: "a1",
      kind: "message",
      role: "assistant",
      content: "## Review done",
      ts: "2026-12-20T12:00:02.000Z",
    },
  ],
  readonly: true,
};

let fetchSpy: ReturnType<typeof vi.spyOn>;

beforeEach(() => {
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
      name: "reviewer",
      childSessionId: CHILD,
      summary: "",
      parentSessionId: PARENT,
      liveStatus: "idle",
    },
    { activate: true, notify: false },
  );
  fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation(async (input: unknown) => {
    const url = String(input);
    if (url.includes("/messages/detail")) {
      return {
        ok: true,
        json: async () => ({ messages: [] }),
      } as unknown as Response;
    }
    if (url.includes("/messages")) {
      return {
        ok: true,
        json: async () => STUB_PAGE,
      } as unknown as Response;
    }
    return { ok: true, json: async () => ({}) } as unknown as Response;
  });
});

afterEach(() => {
  fetchSpy.mockRestore();
});

describe("SubagentReadonlyView stub plumbing", () => {
  it("shows non-zero explore steps from block.stub metadata", async () => {
    render(<SubagentReadonlyView agentId={AGENT} />);
    await waitFor(() => {
      expect(screen.getByText(/26 steps/)).toBeTruthy();
    });
  });
});
