/**
 * "This bot finished a turn while you were not looking" — the bot analogue of a
 * chat session's unread count. Groups and DMs get theirs from the user service
 * (`ChatSessionInfo.unread`, design 27 §4.6); bot sessions have no such column,
 * and the only meaningful "read" is "its chat was on screen". So this is a
 * client-local inbox, and it is deliberately thin: one dot per bot, cleared by
 * looking at it — not a message-count cursor nobody can reproduce across
 * devices.
 *
 * Why a zustand subscription and not a React effect on `agentStates`: THREE
 * code paths write `sessionStatus` (`updateSessionStatus`, the batch Pull
 * repair, and the MQTT `session_state` reducer). A subscriber sees every `set`
 * synchronously, so a turn that starts and finishes inside one render window
 * still reports its finish; an effect diffing against the previous render
 * would silently miss it, and the dot would be a lie of omission.
 *
 * A turn "finishes" when its status leaves the processing phases
 * (`isProcessing`) for idle. A turn that ends parked on a human
 * (`waiting_approval` / no-retry pause) is NOT finished — that is
 * `sessionAttention`'s red dot, a different obligation with its own badge.
 */
import { create } from "zustand";
import { isProcessing } from "../lib/types";
import { useChatStore } from "./chatStore";

interface AgentInboxStore {
  /** Agent instance ids whose last turn ended out of view. */
  unread: Record<string, true>;
  /** The agent whose chat is on screen right now (`null` = none). */
  visibleAgentId: string | null;
  /** Published by the sidebar when the visible chat changes; clears its dot. */
  setVisibleAgent: (agentId: string | null) => void;
  /** Drop one bot's dot (e.g. after opening it from the avatar strip). */
  markRead: (agentId: string) => void;
}

export const useAgentInboxStore = create<AgentInboxStore>((set) => ({
  unread: {},
  visibleAgentId: null,
  setVisibleAgent: (agentId) =>
    set((s) => ({
      visibleAgentId: agentId,
      unread: agentId && s.unread[agentId] ? without(s.unread, agentId) : s.unread,
    })),
  markRead: (agentId) =>
    set((s) => (s.unread[agentId] ? { unread: without(s.unread, agentId) } : s)),
}));

function without(map: Record<string, true>, id: string): Record<string, true> {
  const next = { ...map };
  delete next[id];
  return next;
}

/** Bots whose turn ended while they were not the visible chat. */
useChatStore.subscribe((state, prev) => {
  const visible = useAgentInboxStore.getState().visibleAgentId;
  const finished: string[] = [];
  for (const [agentId, agent] of Object.entries(state.agentStates)) {
    if (agentId === visible) continue;
    const sessions = agent.sessionStates ?? {};
    const before = prev.agentStates[agentId]?.sessionStates ?? {};
    for (const [sessionId, session] of Object.entries(sessions)) {
      if (isProcessing(before[sessionId]?.sessionStatus)) {
        if (!isProcessing(session.sessionStatus)) {
          finished.push(agentId);
          break;
        }
      }
    }
  }
  if (finished.length === 0) return;
  useAgentInboxStore.setState((s) => {
    const unread = { ...s.unread };
    for (const id of finished) unread[id] = true;
    return { unread };
  });
});