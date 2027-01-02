/**
 * The bot inbox dot: a turn that ends out of view is unread, one that ends on
 * screen is not, and a parked turn belongs to `sessionAttention` instead.
 * Unread is per-session so canvas leaves and strip routing know which surface.
 */
import { beforeEach, describe, expect, it } from "vitest";
import { rememberChatHostSessionId } from "../lib/chatHostSession";
import type { SessionStatus } from "../lib/types";
import { useChatStore } from "./chatStore";
import { useChatSessionStore } from "./chatSessionStore";
import { useAgentInboxStore } from "./agentInboxStore";

const status = (s: SessionStatus["status"]): SessionStatus =>
  ({ status: s }) as SessionStatus;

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
  useChatSessionStore.setState({ byAgent: {} } as never);
  useAgentInboxStore.setState({
    unread: {},
    unreadBySession: {},
    visibleAgentId: null,
    visibleSessions: {},
    pairVisibility: null,
  });
});

describe("agentInboxStore", () => {
  it("marks a bot unread when its turn ends while it is not on screen", () => {
    setStatus("b1", "s1", status("thinking"));
    setStatus("b1", "s1", status("idle"));
    expect(useAgentInboxStore.getState().unread.b1).toBe(true);
    expect(useAgentInboxStore.getState().unreadBySession.b1?.s1).toBe(true);
  });

  it("records which session finished (exec vs chat)", () => {
    setStatus("b1", "exec-1", status("thinking"));
    setStatus("b1", "chat-host", status("thinking"));
    setStatus("b1", "exec-1", status("idle"));
    expect(useAgentInboxStore.getState().unreadBySession.b1?.["exec-1"]).toBe(
      true,
    );
    expect(
      useAgentInboxStore.getState().unreadBySession.b1?.["chat-host"],
    ).toBeUndefined();
    setStatus("b1", "chat-host", status("idle"));
    expect(
      useAgentInboxStore.getState().unreadBySession.b1?.["chat-host"],
    ).toBe(true);
  });

  it("keeps group-host unread while the 1:1 page is open", () => {
    useChatSessionStore.setState({
      byAgent: {
        b1: { chatSessionId: "pair-chat", resolved: true, mode: "chat" },
      },
    } as never);
    rememberChatHostSessionId("b1", "pair-chat", "pair-host");
    useAgentInboxStore.getState().setVisibleAgent("b1");

    setStatus("b1", "pair-host", status("thinking"));
    setStatus("b1", "pair-host", status("idle"));
    expect(
      useAgentInboxStore.getState().unreadBySession.b1?.["pair-host"],
    ).toBeUndefined();

    setStatus("b1", "group-host", status("thinking"));
    setStatus("b1", "group-host", status("idle"));
    expect(useAgentInboxStore.getState().unreadBySession.b1?.["group-host"]).toBe(
      true,
    );
    expect(useAgentInboxStore.getState().unread.b1).toBe(true);
  });

  it("setVisibleAgent clears only pair sessions, not group unread", () => {
    useChatSessionStore.setState({
      byAgent: {
        b1: { chatSessionId: "pair-chat", resolved: true, mode: "chat" },
      },
    } as never);
    rememberChatHostSessionId("b1", "pair-chat", "pair-host");
    setStatus("b1", "pair-host", status("thinking"));
    setStatus("b1", "pair-host", status("idle"));
    setStatus("b1", "group-host", status("thinking"));
    setStatus("b1", "group-host", status("idle"));

    useAgentInboxStore.getState().setVisibleAgent("b1");
    expect(
      useAgentInboxStore.getState().unreadBySession.b1?.["pair-host"],
    ).toBeUndefined();
    expect(useAgentInboxStore.getState().unreadBySession.b1?.["group-host"]).toBe(
      true,
    );
    expect(useAgentInboxStore.getState().unread.b1).toBe(true);
  });

  it("does not mark unread when the group session capsule is visible", () => {
    useAgentInboxStore.getState().setSessionVisible("b1", "host-1", true);
    setStatus("b1", "host-1", status("thinking"));
    setStatus("b1", "host-1", status("idle"));
    expect(useAgentInboxStore.getState().unread.b1).toBeUndefined();
    expect(
      useAgentInboxStore.getState().unreadBySession.b1?.["host-1"],
    ).toBeUndefined();
  });

  it("markSessionRead clears one session and the aggregate when empty", () => {
    setStatus("b1", "s1", status("thinking"));
    setStatus("b1", "s2", status("thinking"));
    setStatus("b1", "s1", status("idle"));
    setStatus("b1", "s2", status("idle"));
    useAgentInboxStore.getState().markSessionRead("b1", "s1");
    expect(useAgentInboxStore.getState().unreadBySession.b1?.s1).toBeUndefined();
    expect(useAgentInboxStore.getState().unreadBySession.b1?.s2).toBe(true);
    expect(useAgentInboxStore.getState().unread.b1).toBe(true);
    useAgentInboxStore.getState().markSessionRead("b1", "s2");
    expect(useAgentInboxStore.getState().unread.b1).toBeUndefined();
  });

  it("does not treat a turn parked on a human as unread", () => {
    setStatus("b1", "s1", status("thinking"));
    setStatus("b1", "s1", status("waiting_approval"));
    expect(useAgentInboxStore.getState().unread.b1).toBeUndefined();
  });
});
