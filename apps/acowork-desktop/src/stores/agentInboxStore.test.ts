/**
 * The bot inbox dot: a turn that ends out of view is unread, one that ends on
 * screen is not, and a parked turn belongs to `sessionAttention` instead.
 */
import { beforeEach, describe, expect, it } from "vitest";
import type { SessionStatus } from "../lib/types";
import { useChatStore } from "./chatStore";
import { useAgentInboxStore } from "./agentInboxStore";

const status = (s: SessionStatus["status"]): SessionStatus => ({ status: s }) as SessionStatus;

/** Write one session's status through the store (the watcher listens to `set`). */
function setStatus(agentId: string, sessionId: string, s: SessionStatus) {
  const state = useChatStore.getState();
  const agent = state.agentStates[agentId];
  useChatStore.setState({
    agentStates: {
      ...state.agentStates,
      [agentId]: {
        ...agent,
        sessionStates: {
          ...agent?.sessionStates,
          [sessionId]: { ...agent?.sessionStates?.[sessionId], sessionStatus: s },
        },
      },
    },
  } as never);
}

beforeEach(() => {
  useChatStore.setState({ agentStates: {} } as never);
  useAgentInboxStore.setState({ unread: {}, visibleAgentId: null });
});

describe("agentInboxStore", () => {
  it("marks a bot unread when its turn ends while it is not on screen", () => {
    setStatus("b1", "s1", status("thinking"));
    setStatus("b1", "s1", status("idle"));
    expect(useAgentInboxStore.getState().unread.b1).toBe(true);
  });

  it("leaves the bot the user is looking at alone", () => {
    useAgentInboxStore.getState().setVisibleAgent("b1");
    setStatus("b1", "s1", status("thinking"));
    setStatus("b1", "s1", status("idle"));
    expect(useAgentInboxStore.getState().unread.b1).toBeUndefined();
  });

  it("clears the dot once that chat becomes visible", () => {
    setStatus("b1", "s1", status("thinking"));
    setStatus("b1", "s1", status("idle"));
    useAgentInboxStore.getState().setVisibleAgent("b1");
    expect(useAgentInboxStore.getState().unread.b1).toBeUndefined();
  });

  it("does not treat a turn parked on a human as unread", () => {
    setStatus("b1", "s1", status("thinking"));
    setStatus("b1", "s1", status("waiting_approval"));
    expect(useAgentInboxStore.getState().unread.b1).toBeUndefined();
  });
});