/**
 * Chat host resolve — the subagent host wins; a Chat bound to a PRIMARY
 * execution session (ADR-100 `chat_session_id` on the session list row)
 * falls back to that session and cold-loads it like any other host.
 */
import { describe, expect, it, vi, beforeEach } from "vitest";
import { act, renderHook, waitFor } from "@testing-library/react";

const { resolveHost, fetchSessionState, fetchSessions, agentState } = vi.hoisted(() => ({
  resolveHost: vi.fn(),
  fetchSessionState: vi.fn(),
  fetchSessions: vi.fn(),
  agentState: { agents: {} as Record<string, { sessions: unknown[] }> },
}));

vi.mock("../lib/chatHostSession", () => ({
  peekChatHostSessionId: vi.fn(() => ""),
  rememberChatHostSessionId: vi.fn(),
  resolveChatHostSessionId: (agentId: string, chat: string) =>
    resolveHost(agentId, chat),
}));

vi.mock("../stores/agentStore", () => ({
  useAgentStore: Object.assign(
    (selector: (s: unknown) => unknown) => selector({ agents: agentState.agents }),
    { getState: () => ({ agents: agentState.agents, fetchSessions }) },
  ),
}));

vi.mock("../stores/gatewayStore", () => ({
  useGatewayStore: (selector: (s: unknown) => unknown) =>
    selector({ status: "connected" }),
}));

vi.mock("../stores/chatStore", () => ({
  useChatStore: { getState: () => ({ fetchSessionState }) },
}));

import { useChatHostSession } from "./useChatHostSessionId";

const AGENT = "bd68e6a7-7dd4-4ca7-82a2-e65745c4d198";
const CHAT = "f4e46820-5f49-4b13-9fa9-00da60a58d67";

beforeEach(() => {
  resolveHost.mockReset().mockResolvedValue(null);
  fetchSessionState.mockReset();
  fetchSessions.mockReset();
  agentState.agents = {};
});

describe("useChatHostSession", () => {
  it("returns the subagent host when chat/resolve finds one", async () => {
    resolveHost.mockResolvedValue("host-sub");
    agentState.agents[AGENT] = {
      sessions: [{ session_id: "primary-1", chat_session_id: CHAT }],
    };
    const { result } = renderHook(() => useChatHostSession(AGENT, CHAT));
    await waitFor(() =>
      expect(result.current.hostSessionId).toBe("host-sub"),
    );
    expect(result.current.subagentHostId).toBe("host-sub");
  });

  it("falls back to the bound primary session and cold-loads it", async () => {
    // The real-world 1:1 case: chat/resolve 404s because the rounds run in
    // a primary session the subagent manager never opened.
    agentState.agents[AGENT] = {
      sessions: [
        { session_id: "primary-old", chat_session_id: "other-chat" },
        { session_id: "primary-1", chat_session_id: CHAT },
      ],
    };
    const { result } = renderHook(() => useChatHostSession(AGENT, CHAT));
    await waitFor(() =>
      expect(result.current.hostSessionId).toBe("primary-1"),
    );
    // Capsule readers must NOT ride the bound id: its transcript lives on
    // the primary path, not under …/subagents/chat/sessions/….
    expect(result.current.subagentHostId).toBeNull();
    expect(fetchSessionState).toHaveBeenCalledWith(AGENT, "primary-1");
  });

  it("stays null while no host exists for the chat", async () => {
    agentState.agents[AGENT] = {
      sessions: [{ session_id: "primary-1", chat_session_id: null }],
    };
    const { result } = renderHook(() => useChatHostSession(AGENT, CHAT));
    await act(async () => {
      await Promise.resolve();
    });
    expect(result.current.hostSessionId).toBeNull();
    expect(fetchSessionState).not.toHaveBeenCalled();
  });

  it("re-runs the resolve pass when the agent reaches sessions_ready", async () => {
    // Started-after-mount: the mount-time resolve hits a stopped Runtime
    // and fails; the ADR-085 flip must re-arm it without a remount.
    agentState.agents[AGENT] = {
      meta: { lifecycle: "offline" },
      sessions: [],
    };
    const { result, rerender } = renderHook(() => useChatHostSession(AGENT, CHAT));
    await waitFor(() => expect(resolveHost).toHaveBeenCalledTimes(1));
    expect(result.current.hostSessionId).toBeNull();
    resolveHost.mockResolvedValue("host-sub");
    agentState.agents[AGENT] = {
      meta: { lifecycle: "sessions_ready" },
      sessions: [],
    };
    rerender();
    await waitFor(() => expect(resolveHost).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(result.current.hostSessionId).toBe("host-sub"));
  });

  it("re-fetches the session list until the bound row lands", async () => {
    // Manual-start gap: the sessions_ready flip arms the fetch inside the
    // Runtime's registration window — the read answers 200 with an empty
    // list (or fails non-503), so a one-shot fetch strands the host until
    // remount. The loop must retry until the binding row is visible.
    vi.useFakeTimers();
    try {
      agentState.agents[AGENT] = {
        meta: { lifecycle: "sessions_ready" },
        sessions: [],
      };
      fetchSessions.mockImplementation(async () => {
        if (fetchSessions.mock.calls.length >= 2) {
          agentState.agents[AGENT] = {
            meta: { lifecycle: "sessions_ready" },
            sessions: [{ session_id: "primary-1", chat_session_id: CHAT }],
          };
        }
      });
      const { result, rerender } = renderHook(() =>
        useChatHostSession(AGENT, CHAT),
      );
      await vi.advanceTimersByTimeAsync(0);
      expect(fetchSessions).toHaveBeenCalledTimes(1);
      await vi.advanceTimersByTimeAsync(2000);
      expect(fetchSessions).toHaveBeenCalledTimes(2);
      rerender();
      await vi.advanceTimersByTimeAsync(0);
      expect(result.current.hostSessionId).toBe("primary-1");
      // Settled — no further retries.
      await vi.advanceTimersByTimeAsync(20_000);
      expect(fetchSessions).toHaveBeenCalledTimes(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("picks the first bound row (most recently active first)", async () => {
    agentState.agents[AGENT] = {
      sessions: [
        { session_id: "primary-new", chat_session_id: CHAT },
        { session_id: "primary-old", chat_session_id: CHAT },
      ],
    };
    const { result } = renderHook(() => useChatHostSession(AGENT, CHAT));
    await waitFor(() =>
      expect(result.current.hostSessionId).toBe("primary-new"),
    );
  });
});
