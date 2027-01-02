/**
 * "This bot finished a turn while you were not looking" — the bot analogue of a
 * chat session's unread count. Groups and DMs get theirs from the user service
 * (`ChatSessionInfo.unread`, design 27 §4.6); bot sessions have no such column,
 * and the only meaningful "read" is "its surface was on screen". So this is a
 * client-local inbox.
 *
 * Unread is tracked **per session** (`unreadBySession`) so the canvas can put
 * the red dot on the Chat leaf vs the Exec leaf that actually finished, and so
 * the Chat-strip click can open the group-bound host instead of the 1:1 pair.
 * The strip avatar still uses the agent aggregate `unread[agentId]`.
 *
 * Visibility is also per session (`visibleSessions`). Opening a bot's 1:1 page
 * only marks that pair's chat-host (and the user-service chat id) visible —
 * it must NOT swallow unread for a group-bound host/exec that finished in the
 * background.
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
import { peekChatHostSessionId } from "../lib/chatHostSession";
import { isProcessing } from "../lib/types";
import { useChatStore } from "./chatStore";
import { useChatSessionStore } from "./chatSessionStore";

interface AgentInboxStore {
  /** Agent aggregate: true when any of its sessions is unread (strip avatar). */
  unread: Record<string, true>;
  /** Per-session unread — canvas Chat/Exec leaves and strip open routing. */
  unreadBySession: Record<string, Record<string, true>>;
  /** The agent whose 1:1 chat is on screen right now (`null` = none). */
  visibleAgentId: string | null;
  /**
   * Sessions treated as on-screen (1:1 pair host/chat id, group Chat Source
   * capsule, group Exec tab). A finish on a visible session does not mark
   * unread. Keyed agentId → sessionId.
   */
  visibleSessions: Record<string, Record<string, true>>;
  /**
   * Session ids `setVisibleAgent` last marked for the 1:1 page, so leaving
   * that page can drop them without touching group-capsule visibility.
   */
  pairVisibility: { agentId: string; sessionIds: string[] } | null;
  /** Published by the sidebar when the visible 1:1 chat changes. */
  setVisibleAgent: (agentId: string | null) => void;
  /** Mark one session on-screen (group capsule / exec tab / resolved host). */
  setSessionVisible: (
    agentId: string,
    sessionId: string,
    visible: boolean,
  ) => void;
  /** Drop every unread for one bot. */
  markRead: (agentId: string) => void;
  /** Drop one session's unread; clears the agent aggregate when none remain. */
  markSessionRead: (agentId: string, sessionId: string) => void;
}

function withoutAgent(
  map: Record<string, true>,
  id: string,
): Record<string, true> {
  if (!map[id]) return map;
  const next = { ...map };
  delete next[id];
  return next;
}

function withoutSession(
  bySession: Record<string, Record<string, true>>,
  agentId: string,
  sessionId: string,
): Record<string, Record<string, true>> {
  const agentMap = bySession[agentId];
  if (!agentMap?.[sessionId]) return bySession;
  const nextAgent = { ...agentMap };
  delete nextAgent[sessionId];
  const next = { ...bySession };
  if (Object.keys(nextAgent).length === 0) delete next[agentId];
  else next[agentId] = nextAgent;
  return next;
}

function clearAgentSessions(
  bySession: Record<string, Record<string, true>>,
  agentId: string,
): Record<string, Record<string, true>> {
  if (!bySession[agentId]) return bySession;
  const next = { ...bySession };
  delete next[agentId];
  return next;
}

function recomputeAggregate(
  bySession: Record<string, Record<string, true>>,
): Record<string, true> {
  const unread: Record<string, true> = {};
  for (const agentId of Object.keys(bySession)) {
    if (Object.keys(bySession[agentId] ?? {}).length > 0) unread[agentId] = true;
  }
  return unread;
}

function dropVisibleSessions(
  visibleSessions: Record<string, Record<string, true>>,
  agentId: string,
  sessionIds: readonly string[],
): Record<string, Record<string, true>> {
  let next = visibleSessions;
  for (const sid of sessionIds) {
    next = withoutSession(next, agentId, sid);
  }
  return next;
}

function addVisibleSessions(
  visibleSessions: Record<string, Record<string, true>>,
  agentId: string,
  sessionIds: readonly string[],
): Record<string, Record<string, true>> {
  if (sessionIds.length === 0) return visibleSessions;
  const prev = visibleSessions[agentId] ?? {};
  const merged = { ...prev };
  let changed = false;
  for (const sid of sessionIds) {
    if (!sid || merged[sid]) continue;
    merged[sid] = true;
    changed = true;
  }
  if (!changed) return visibleSessions;
  return { ...visibleSessions, [agentId]: merged };
}

/** Pair chat id + resolved host UUID for the 1:1 page (when known). */
function pairSessionIdsFor(agentId: string): string[] {
  const pairChatId =
    useChatSessionStore.getState().byAgent[agentId]?.chatSessionId ?? null;
  const out: string[] = [];
  if (pairChatId) out.push(pairChatId);
  const host = pairChatId
    ? peekChatHostSessionId(agentId, pairChatId)
    : null;
  if (host && host !== pairChatId) out.push(host);
  return out;
}

export const useAgentInboxStore = create<AgentInboxStore>((set) => ({
  unread: {},
  unreadBySession: {},
  visibleAgentId: null,
  visibleSessions: {},
  pairVisibility: null,
  setVisibleAgent: (agentId) =>
    set((s) => {
      let visibleSessions = s.visibleSessions;
      let unreadBySession = s.unreadBySession;
      if (s.pairVisibility) {
        visibleSessions = dropVisibleSessions(
          visibleSessions,
          s.pairVisibility.agentId,
          s.pairVisibility.sessionIds,
        );
      }
      if (!agentId) {
        return {
          visibleAgentId: null,
          pairVisibility: null,
          visibleSessions,
        };
      }
      const sessionIds = pairSessionIdsFor(agentId);
      visibleSessions = addVisibleSessions(
        visibleSessions,
        agentId,
        sessionIds,
      );
      for (const sid of sessionIds) {
        unreadBySession = withoutSession(unreadBySession, agentId, sid);
      }
      return {
        visibleAgentId: agentId,
        pairVisibility: { agentId, sessionIds },
        visibleSessions,
        unreadBySession,
        unread: recomputeAggregate(unreadBySession),
      };
    }),
  setSessionVisible: (agentId, sessionId, visible) =>
    set((s) => {
      const prev = s.visibleSessions[agentId] ?? {};
      let visibleSessions: Record<string, Record<string, true>>;
      if (visible) {
        if (prev[sessionId]) {
          visibleSessions = s.visibleSessions;
        } else {
          visibleSessions = {
            ...s.visibleSessions,
            [agentId]: { ...prev, [sessionId]: true },
          };
        }
      } else if (!prev[sessionId]) {
        visibleSessions = s.visibleSessions;
      } else {
        const nextAgent = { ...prev };
        delete nextAgent[sessionId];
        visibleSessions = { ...s.visibleSessions };
        if (Object.keys(nextAgent).length === 0) delete visibleSessions[agentId];
        else visibleSessions[agentId] = nextAgent;
      }
      if (!visible) {
        return { visibleSessions };
      }
      const unreadBySession = withoutSession(
        s.unreadBySession,
        agentId,
        sessionId,
      );
      return {
        visibleSessions,
        unreadBySession,
        unread: recomputeAggregate(unreadBySession),
      };
    }),
  markRead: (agentId) =>
    set((s) => {
      if (!s.unread[agentId] && !s.unreadBySession[agentId]) return s;
      return {
        unread: withoutAgent(s.unread, agentId),
        unreadBySession: clearAgentSessions(s.unreadBySession, agentId),
      };
    }),
  markSessionRead: (agentId, sessionId) =>
    set((s) => {
      if (!s.unreadBySession[agentId]?.[sessionId]) return s;
      const unreadBySession = withoutSession(
        s.unreadBySession,
        agentId,
        sessionId,
      );
      return {
        unreadBySession,
        unread: recomputeAggregate(unreadBySession),
      };
    }),
}));

/** Sessions whose turn ended while they were not on screen. */
useChatStore.subscribe((state, prev) => {
  const inbox = useAgentInboxStore.getState();
  const visibleSessions = inbox.visibleSessions;
  const finished: Array<{ agentId: string; sessionId: string }> = [];
  for (const [agentId, agent] of Object.entries(state.agentStates)) {
    const sessions = agent.sessionStates ?? {};
    const before = prev.agentStates[agentId]?.sessionStates ?? {};
    for (const [sessionId, session] of Object.entries(sessions)) {
      // Per-session only — a 1:1 page must not hide group-host finishes.
      if (visibleSessions[agentId]?.[sessionId]) continue;
      if (isProcessing(before[sessionId]?.sessionStatus)) {
        if (!isProcessing(session.sessionStatus)) {
          finished.push({ agentId, sessionId });
        }
      }
    }
  }
  if (finished.length === 0) return;
  useAgentInboxStore.setState((s) => {
    const unreadBySession = { ...s.unreadBySession };
    const unread = { ...s.unread };
    for (const { agentId, sessionId } of finished) {
      unreadBySession[agentId] = {
        ...(unreadBySession[agentId] ?? {}),
        [sessionId]: true,
      };
      unread[agentId] = true;
    }
    return { unreadBySession, unread };
  });
});
