/**
 * ADR-135 D12 U6: the in-flight `intent_send` poll (1 Hz) must be BOUNDED.
 *
 * The defect this locks: `inFlightSubagentName` is "the last intent_send
 * tool_call with no matching tool_result". A stopped, crashed or reloaded turn
 * never writes that tool_result, so the desktop polled
 * `GET …/subagents/in-flight` once a second for the life of the session view.
 *
 * Covered here: the poll starts, releases its interval on unmount, stops on a
 * non-200, stops on an empty answer while the parent is not executing, and
 * stops at the attempt cap.
 */
import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

const { SubagentCapsuleBar } = await import("./SubagentCapsuleBar");
const { useChatStore } = await import("../../stores/chatStore");
const { useSubagentCapsuleStore, IN_FLIGHT_POLL_MAX_ATTEMPTS } = await import(
  "../../stores/subagentCapsuleStore"
);

const AGENT = "agent-poll";
const SESSION = "parent-poll";

/** One dangling intent_send: tool_call with no tool_result. */
const IN_FLIGHT_MESSAGES = [
  {
    id: "m1",
    type: "tool_call",
    toolName: "intent_send",
    toolCallId: "call-1",
    content: JSON.stringify({ target: "subagent:explorer", action: "look" }),
  },
];

function seed(status: string | null) {
  useChatStore.setState({
    agentStates: {
      [AGENT]: {
        activeSessionId: SESSION,
        sessionStates: {
          [SESSION]: {
            messages: IN_FLIGHT_MESSAGES,
            exploreDetails: {},
            sessionStatus: status ? { status } : undefined,
            pendingApproval: {},
          },
        },
      },
    },
  } as never);
}

/** fetch calls that hit the in-flight route (capsule open/close excluded). */
function inFlightCalls(spy: ReturnType<typeof vi.spyOn>): number {
  return spy.mock.calls.filter((c) => String(c[0]).includes("/subagents/in-flight"))
    .length;
}

let fetchSpy: ReturnType<typeof vi.spyOn>;

function mockInFlight(response: { ok: boolean; rows: unknown[] }) {
  fetchSpy.mockImplementation(async (input: unknown) => {
    const url = String(input);
    if (url.includes("/subagents/in-flight")) {
      return {
        ok: response.ok,
        json: async () => ({ in_flight: response.rows }),
      } as unknown as Response;
    }
    return { ok: true, json: async () => ({}) } as unknown as Response;
  });
}

const ROW = [{ name: "explorer", session_id: "child-1", live_status: "running" }];

beforeEach(() => {
  vi.useFakeTimers();
  useSubagentCapsuleStore.setState({ agents: {} });
  fetchSpy = vi
    .spyOn(globalThis, "fetch")
    .mockResolvedValue({ ok: true, json: async () => ({}) } as unknown as Response);
});

afterEach(() => {
  fetchSpy.mockRestore();
  vi.useRealTimers();
});

describe("SubagentCapsuleBar in-flight poll", () => {
  it("pins the child mid-turn and stops polling on unmount", async () => {
    seed("tool_executing");
    mockInFlight({ ok: true, rows: ROW });
    const { unmount } = render(<SubagentCapsuleBar agentId={AGENT} />);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(1000);
    });
    expect(inFlightCalls(fetchSpy)).toBe(2); // opening tick + one interval tick
    expect(screen.getByTestId("subagent-capsule-bar")).toBeTruthy();

    unmount();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5000);
    });
    expect(inFlightCalls(fetchSpy)).toBe(2);
  });

  it("treats a non-200 as terminal", async () => {
    seed("tool_executing");
    mockInFlight({ ok: false, rows: [] });
    render(<SubagentCapsuleBar agentId={AGENT} />);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(5000);
    });
    expect(inFlightCalls(fetchSpy)).toBe(1);
  });

  it("stops on an empty answer once the parent is not executing", async () => {
    seed("idle");
    mockInFlight({ ok: true, rows: [] });
    render(<SubagentCapsuleBar agentId={AGENT} />);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(5000);
    });
    expect(inFlightCalls(fetchSpy)).toBe(1);
  });

  it("stops at the attempt cap even when rows keep coming back", async () => {
    seed("tool_executing");
    mockInFlight({ ok: true, rows: ROW });
    render(<SubagentCapsuleBar agentId={AGENT} />);

    // Enough simulated seconds for well past the cap; the interval is a 1 Hz
    // clock, so the cap — not the clock — decides.
    await act(async () => {
      await vi.advanceTimersByTimeAsync((IN_FLIGHT_POLL_MAX_ATTEMPTS + 10) * 1000);
    });
    expect(inFlightCalls(fetchSpy)).toBe(IN_FLIGHT_POLL_MAX_ATTEMPTS);
  });
});
