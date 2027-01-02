/**
 * Where a Chat-strip bot avatar should land.
 *
 * The strip shows one circle per bot. That bot may be mid-turn (or unread)
 * on a **group-bound chat host** or a group exec — opening the 1:1 pair then
 * hides the work. Classify the responsible session and open the matching
 * surface (group + capsule, or pair chat/exec).
 */
import {
  findChatSessionIdForHost,
  peekChatHostSessionId,
  resolveChatHostSessionId,
} from "./chatHostSession";
import { isProcessing, type SessionStatus } from "./types";
import { useAgentInboxStore } from "../stores/agentInboxStore";
import { useAgentStore } from "../stores/agentStore";
import { useChatStore } from "../stores/chatStore";
import { useChatSessionStore } from "../stores/chatSessionStore";
import { useProjectGroupStore } from "../stores/projectGroupStore";

export type BotOpenTarget =
  | { kind: "pair-chat"; agentId: string }
  | { kind: "pair-exec"; agentId: string; sessionId: string }
  | {
      kind: "group-chat";
      groupId: string;
      agentId: string;
      sessionId: string;
    }
  | {
      kind: "group-exec";
      groupId: string;
      agentId: string;
      sessionId: string;
    };

type SessionSnap = {
  session_id: string;
  chat_session_id?: string | null;
};

type SessionStateSnap = {
  sessionStatus?: SessionStatus | null;
  lastAccessed?: number;
};

export interface BotOpenTargetInput {
  agentId: string;
  /** Pair Chat session id from `chatSessionStore.byAgent`, when known. */
  pairChatSessionId: string | null;
  /** Runtime session rows (carry `chat_session_id` binding). */
  sessions: SessionSnap[];
  sessionStates: Record<string, SessionStateSnap | undefined> | undefined;
  /** Group + DM user-service chat ids. */
  groupChatIds: ReadonlySet<string>;
  /** Sessions marked unread for this agent. */
  unreadSessionIds: ReadonlySet<string>;
}

function midTurnSessionIds(
  sessionStates: BotOpenTargetInput["sessionStates"],
): string[] {
  if (!sessionStates) return [];
  const out: Array<{ id: string; last: number }> = [];
  for (const [id, state] of Object.entries(sessionStates)) {
    if (!isProcessing(state?.sessionStatus ?? null)) continue;
    out.push({ id, last: state?.lastAccessed ?? 0 });
  }
  out.sort((a, b) => b.last - a.last);
  return out.map((x) => x.id);
}

function unreadSessionIdsSorted(
  unread: ReadonlySet<string>,
  sessionStates: BotOpenTargetInput["sessionStates"],
): string[] {
  const out = [...unread];
  out.sort(
    (a, b) =>
      (sessionStates?.[b]?.lastAccessed ?? 0) -
      (sessionStates?.[a]?.lastAccessed ?? 0),
  );
  return out;
}

function isPairHost(
  agentId: string,
  sessionId: string,
  pairChatSessionId: string | null,
): boolean {
  if (!pairChatSessionId) return false;
  if (sessionId === pairChatSessionId) return true;
  if (peekChatHostSessionId(agentId, pairChatSessionId) === sessionId) {
    return true;
  }
  return findChatSessionIdForHost(agentId, sessionId) === pairChatSessionId;
}

/**
 * Classify one session for an agent.
 */
export function classifyBotSession(
  agentId: string,
  sessionId: string,
  input: Pick<
    BotOpenTargetInput,
    "pairChatSessionId" | "sessions" | "groupChatIds"
  >,
): BotOpenTarget {
  const bound =
    input.sessions.find((s) => s.session_id === sessionId)?.chat_session_id ??
    null;
  const hostOfGroup = findChatSessionIdForHost(agentId, sessionId);
  if (hostOfGroup && input.groupChatIds.has(hostOfGroup)) {
    return {
      kind: "group-chat",
      groupId: hostOfGroup,
      agentId,
      sessionId,
    };
  }
  for (const groupId of input.groupChatIds) {
    if (peekChatHostSessionId(agentId, groupId) === sessionId) {
      return { kind: "group-chat", groupId, agentId, sessionId };
    }
  }
  if (isPairHost(agentId, sessionId, input.pairChatSessionId)) {
    return { kind: "pair-chat", agentId };
  }
  if (bound && input.groupChatIds.has(bound)) {
    // Host and group-bound exec both carry `chat_session_id === groupId`.
    // Prefer the resolved host identity when known; otherwise this is an exec.
    const host = peekChatHostSessionId(agentId, bound);
    if (host === sessionId) {
      return {
        kind: "group-chat",
        groupId: bound,
        agentId,
        sessionId,
      };
    }
    return {
      kind: "group-exec",
      groupId: bound,
      agentId,
      sessionId,
    };
  }
  if (bound && bound === input.pairChatSessionId) {
    return { kind: "pair-exec", agentId, sessionId };
  }
  // Unbound / unknown binding: treat as pair exec when it is a live session
  // id distinct from the pair chat.
  if (sessionId && sessionId !== input.pairChatSessionId) {
    return { kind: "pair-exec", agentId, sessionId };
  }
  return { kind: "pair-chat", agentId };
}

/**
 * Prefer mid-turn sessions (what the spin means), else unread sessions.
 * Among candidates, prefer a group-bound target over the pair so the strip
 * never hides group work behind 1:1.
 */
export function resolveBotOpenTarget(input: BotOpenTargetInput): BotOpenTarget {
  const { agentId } = input;
  const candidates = [
    ...midTurnSessionIds(input.sessionStates),
    ...unreadSessionIdsSorted(input.unreadSessionIds, input.sessionStates),
  ];
  const seen = new Set<string>();
  const ordered: string[] = [];
  for (const id of candidates) {
    if (seen.has(id)) continue;
    seen.add(id);
    ordered.push(id);
  }

  let fallback: BotOpenTarget = { kind: "pair-chat", agentId };
  for (const sessionId of ordered) {
    const target = classifyBotSession(agentId, sessionId, input);
    if (target.kind === "group-chat" || target.kind === "group-exec") {
      return target;
    }
    if (fallback.kind === "pair-chat" && target.kind !== "pair-chat") {
      fallback = target;
    } else if (fallback.kind === "pair-chat") {
      fallback = target;
    }
  }
  return fallback;
}

/** Build input from live stores for one strip click. */
export function botOpenTargetInputFor(agentId: string): BotOpenTargetInput {
  const pairChatSessionId =
    useChatSessionStore.getState().byAgent[agentId]?.chatSessionId ?? null;
  const sessions = useAgentStore.getState().agents[agentId]?.sessions ?? [];
  const sessionStates =
    useChatStore.getState().agentStates[agentId]?.sessionStates;
  const pg = useProjectGroupStore.getState();
  const groupChatIds = new Set<string>([
    ...pg.groups.map((g) => g.session_id),
    ...pg.dms.map((g) => g.session_id),
  ]);
  const unreadMap =
    useAgentInboxStore.getState().unreadBySession[agentId] ?? {};
  return {
    agentId,
    pairChatSessionId,
    sessions,
    sessionStates,
    groupChatIds,
    unreadSessionIds: new Set(Object.keys(unreadMap)),
  };
}

/**
 * Chat ids worth resolving to a host before classify — pair chat, plus
 * groups/DMs this bot participates in (or that bind a candidate session).
 */
export function chatIdsToWarmHosts(input: BotOpenTargetInput): string[] {
  const ids = new Set<string>();
  if (input.pairChatSessionId) ids.add(input.pairChatSessionId);

  const candidates = new Set<string>([
    ...midTurnSessionIds(input.sessionStates),
    ...input.unreadSessionIds,
  ]);
  for (const sid of candidates) {
    const bound =
      input.sessions.find((s) => s.session_id === sid)?.chat_session_id ?? null;
    if (bound && input.groupChatIds.has(bound)) ids.add(bound);
  }

  const pg = useProjectGroupStore.getState();
  for (const g of [...pg.groups, ...pg.dms]) {
    if (!input.groupChatIds.has(g.session_id)) continue;
    const member = (g.participants ?? []).some((p) => p.id === input.agentId);
    if (member) ids.add(g.session_id);
  }
  return [...ids];
}

/** Apply a resolved target: selection + capsule/tab + inbox clear. */
export function applyBotOpenTarget(target: BotOpenTarget): void {
  const inbox = useAgentInboxStore.getState();
  if (target.kind === "pair-chat") {
    useProjectGroupStore.getState().clearSelection();
    useAgentStore.getState().selectAgent(target.agentId);
    useChatSessionStore.getState().setMode(target.agentId, "chat");
    // `setVisibleAgent` (via selectAgent → AgentList) clears only pair sessions.
    return;
  }
  if (target.kind === "pair-exec") {
    useProjectGroupStore.getState().clearSelection();
    useAgentStore.getState().selectAgent(target.agentId);
    useChatSessionStore.getState().setMode(target.agentId, "exec");
    void useChatStore.getState().openSession(target.agentId, target.sessionId);
    inbox.markSessionRead(target.agentId, target.sessionId);
    inbox.setSessionVisible(target.agentId, target.sessionId, true);
    return;
  }
  // Group surfaces: leave the agent unselected so MiddleChatPane shows the
  // group panel, then open the matching capsule / exec tab.
  useAgentStore.getState().selectAgent(null);
  useProjectGroupStore.getState().selectGroup(target.groupId);
  if (target.kind === "group-chat") {
    // Hide any active exec tab so the Chat Source capsule is not buried.
    useChatSessionStore.getState().setGroupActiveTab(target.groupId, null);
    useChatSessionStore.getState().openGroupChatSource({
      groupId: target.groupId,
      agentId: target.agentId,
      sessionId: target.sessionId,
      seq: -1,
    });
    inbox.setSessionVisible(target.agentId, target.sessionId, true);
    inbox.markSessionRead(target.agentId, target.sessionId);
    return;
  }
  useChatSessionStore.getState().openGroupExecTab(target.groupId, {
    agentId: target.agentId,
    sessionId: target.sessionId,
  });
  inbox.setSessionVisible(target.agentId, target.sessionId, true);
  inbox.markSessionRead(target.agentId, target.sessionId);
}

/**
 * Strip / inbox entry: warm host cache for relevant chats only, then open.
 */
export async function openBotFromStrip(agentId: string): Promise<void> {
  const input = botOpenTargetInputFor(agentId);
  await Promise.all(
    chatIdsToWarmHosts(input).map((chatId) =>
      resolveChatHostSessionId(agentId, chatId),
    ),
  );
  applyBotOpenTarget(resolveBotOpenTarget(botOpenTargetInputFor(agentId)));
}
