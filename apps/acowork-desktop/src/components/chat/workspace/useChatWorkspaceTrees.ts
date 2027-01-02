/**
 * Build vertical flow trees from the Chat inbox entries.
 *
 * Pair (1:1) tree — 3 levels:
 *   Bot → Chat session → Exec session(s)
 *
 * Group tree — 4 levels:
 *   Group → Bot → Chat session → Exec session(s)
 *
 * Under a group, each Bot's Chat leaf is that bot's **group-bound chat host**
 * (ADR-135 D22 / §9.10 R2 #7) — independent from the bot's 1:1 pair Chat.
 * Title comes from the latest group answer that cites that host (or the
 * host's live session title); click opens the group and pins the existing
 * Source capsule (`ChildSessionView`), not the 1:1 surface.
 *
 * Title rule (same for Chat and Exec leaves):
 *   main     = content  (last chat message / exec session title)
 *   subtitle = type     ("Chat session" / "Exec session")
 *
 * Exec leaves under a Chat use ONE rule for both trees (`execIdsUnderChat`):
 *   1. open tabs that belong to this Chat host, else `is_active` that belong;
 *   2. plus mid-turn sessions that belong even if not opened yet.
 * Belonging is `chat_session_id === chatId` (ADR-100). Pair trees also claim
 * unbound execs; group trees require the group stamp — a group dispatch must
 * not appear under the bot's 1:1 Chat, and idle history must not flood the
 * group. On the group tree Exec belonging is keyed by the group id; the Chat
 * leaf session id is the chat-host UUID. The chat-host UUID itself (and the
 * user-service chat id) must never appear as an Exec leaf — both bind to the
 * same `chat_session_id` and pair mid-turn hosts can look unbound.
 */
import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "../../../i18n/useTranslation";
import {
  peekChatHostSessionId,
  rememberChatHostSessionId,
  resolveChatHostSessionId,
} from "../../../lib/chatHostSession";
import { isProcessing, type SessionStatus } from "../../../lib/types";
import { useAgentInboxStore } from "../../../stores/agentInboxStore";
import { useAgentStore } from "../../../stores/agentStore";
import { useChatStore } from "../../../stores/chatStore";
import {
  useChatSessionStore,
  type ChatMessageRow,
} from "../../../stores/chatSessionStore";
import { useProjectGroupStore } from "../../../stores/projectGroupStore";
import type { ChatWorkspaceEntry } from "./useChatWorkspaceEntries";
import type { FlowNode, FlowTree } from "./flowTypes";

type UnreadBySession = Record<string, Record<string, true> | undefined>;

function sessionUnread(
  unreadBySession: UnreadBySession | undefined,
  agentId: string,
  sessionId: string | null | undefined,
): boolean {
  if (!sessionId) return false;
  return unreadBySession?.[agentId]?.[sessionId] === true;
}

type SessionSnap = {
  session_id: string;
  title: string | null;
  chat_session_id?: string | null;
  is_active?: boolean;
};

type SessionStateSnap = {
  sessionStatus?: SessionStatus | null;
  title?: string | null;
};

type SessionStates = Record<string, SessionStateSnap | undefined> | undefined;

export function sessionLive(
  sessionId: string,
  sessionStates: SessionStates,
): boolean {
  return isProcessing(sessionStates?.[sessionId]?.sessionStatus ?? null);
}

/** Newest non-empty line from a loaded chat window — body, else round_name. */
export function lastChatMessagePreview(
  rows: ReadonlyArray<ChatMessageRow> | undefined,
): string | undefined {
  if (!rows || rows.length === 0) return undefined;
  for (let i = rows.length - 1; i >= 0; i--) {
    const row = rows[i]!;
    const body = row.body?.trim();
    if (body) return body;
    const name =
      row.meta?.round_name?.trim() || row.meta?.assignment_brief?.trim();
    if (name) return name;
  }
  return undefined;
}

export type MemberHostChat = {
  /** Chat-host session UUID for (agent, group). */
  hostSessionId: string | null;
  preview: string | undefined;
  citeSeq?: number;
};

/**
 * Per-member chat-host id + preview from a loaded group window.
 * Newest citation (`meta.chat_session_id`) per `from` agent wins — same
 * stamp `GroupChatPanel` feeds into Source capsules.
 */
export function memberHostChatsFromGroupRows(
  groupId: string,
  rows: ReadonlyArray<ChatMessageRow> | undefined,
): Record<string, MemberHostChat> {
  const out: Record<string, MemberHostChat> = {};
  if (!rows || rows.length === 0) return out;
  for (let i = rows.length - 1; i >= 0; i--) {
    const row = rows[i]!;
    const host = row.meta?.chat_session_id?.trim();
    const agentId = row.from?.trim();
    if (!host || !agentId) continue;
    rememberChatHostSessionId(agentId, groupId, host);
    const cur = out[agentId];
    if (!cur?.hostSessionId) {
      out[agentId] = {
        hostSessionId: host,
        preview: undefined,
        citeSeq:
          typeof row.meta?.chat_seq === "number" ? row.meta.chat_seq : undefined,
      };
    }
    // Preview: newest non-empty body (or round name) from this agent that
    // cites the host — the group-visible face of that chat session.
    if (out[agentId]!.hostSessionId === host && !out[agentId]!.preview) {
      const body = row.body?.trim();
      const name =
        row.meta?.round_name?.trim() || row.meta?.assignment_brief?.trim();
      if (body || name) out[agentId] = { ...out[agentId]!, preview: body || name };
    }
  }
  return out;
}

function belongsUnderChat(
  sessionId: string,
  row: SessionSnap | undefined,
  chatSessionId: string | null,
  allowUnbound: boolean,
  excludeSessionIds: ReadonlySet<string> | undefined,
): boolean {
  if (chatSessionId && sessionId === chatSessionId) return false;
  if (excludeSessionIds?.has(sessionId)) return false;
  const bound = row?.chat_session_id ?? null;
  if (bound) return bound === chatSessionId;
  return allowUnbound;
}

/**
 * Exec session ids under one Chat leaf — pair and group share this.
 *
 * `openSessionIds` is the surface's open set (pair tab strip / group-exec
 * tabs for that member). `allowUnbound` is true only for pair trees.
 * `excludeSessionIds` is the chat-host UUID (and any other non-exec ids)
 * that share the chat binding and must stay off the Exec tier.
 */
export function execIdsUnderChat(opts: {
  chatSessionId: string | null;
  openSessionIds: string[];
  sessions: SessionSnap[];
  sessionStates: SessionStates;
  allowUnbound: boolean;
  excludeSessionIds?: ReadonlySet<string>;
}): string[] {
  const byId = new Map(opts.sessions.map((s) => [s.session_id, s]));
  const belong = (sid: string) =>
    belongsUnderChat(
      sid,
      byId.get(sid),
      opts.chatSessionId,
      opts.allowUnbound,
      opts.excludeSessionIds,
    );

  const openBelonging = opts.openSessionIds.filter(belong);
  const ordered =
    openBelonging.length > 0
      ? openBelonging
      : opts.sessions
          .filter((s) => s.is_active && belong(s.session_id))
          .map((s) => s.session_id);

  const out: string[] = [];
  const seen = new Set<string>();
  const push = (sid: string) => {
    if (seen.has(sid)) return;
    seen.add(sid);
    out.push(sid);
  };
  for (const sid of ordered) push(sid);

  for (const [sid, state] of Object.entries(opts.sessionStates ?? {})) {
    if (!isProcessing(state?.sessionStatus ?? null)) continue;
    if (!belong(sid)) continue;
    push(sid);
  }
  return out;
}

export function buildAgentTree(
  entry: ChatWorkspaceEntry,
  opts: {
    openSessionIds: string[];
    sessions: SessionSnap[];
    sessionStates: SessionStates;
    chatPreview: string | undefined;
    chatTypeLabel: string;
    execTypeLabel: string;
    emptyChatLabel: string;
    untitledExecLabel: string;
    unreadBySession?: UnreadBySession;
    /** Runtime chat-host UUID for the pair Chat (ADR-135); inbox keys this. */
    pairHostSessionId?: string | null;
  },
): FlowTree {
  const rootId = `agent:${entry.id}`;
  const nodes: FlowNode[] = [
    {
      id: rootId,
      kind: "agent",
      parentId: null,
      title: entry.name,
      subtitle: entry.role,
      agentId: entry.id,
      avatar: entry.avatar,
      version: entry.version,
      builtinAvatar: entry.builtinAvatar,
      entry,
    },
  ];

  const chatId = entry.chatSessionId;
  const pairHostId = opts.pairHostSessionId ?? null;
  let chatNodeId: string | null = null;
  const excludeHosts = new Set<string>();
  if (pairHostId) excludeHosts.add(pairHostId);
  const execIds = execIdsUnderChat({
    chatSessionId: chatId,
    openSessionIds: opts.openSessionIds,
    sessions: opts.sessions,
    sessionStates: opts.sessionStates,
    allowUnbound: true,
    excludeSessionIds: excludeHosts.size > 0 ? excludeHosts : undefined,
  });

  let anyExecLive = false;
  for (const sid of execIds) {
    if (sessionLive(sid, opts.sessionStates)) {
      anyExecLive = true;
      break;
    }
  }
  const hostLive = pairHostId
    ? sessionLive(pairHostId, opts.sessionStates)
    : false;
  const chatLive =
    (chatId ? sessionLive(chatId, opts.sessionStates) : false) ||
    hostLive ||
    anyExecLive;

  if (chatId) {
    chatNodeId = `chat:${entry.id}:${chatId}`;
    nodes.push({
      id: chatNodeId,
      kind: "chat",
      parentId: rootId,
      title: opts.chatPreview?.trim() || opts.emptyChatLabel,
      subtitle: opts.chatTypeLabel,
      live: chatLive || undefined,
      unread:
        sessionUnread(opts.unreadBySession, entry.id, chatId) ||
        sessionUnread(opts.unreadBySession, entry.id, pairHostId) ||
        undefined,
      agentId: entry.id,
      entry,
      // Prefer the host UUID when known — matches inbox / session_state keys.
      sessionId: pairHostId ?? chatId,
    });
  }

  const byId = new Map(opts.sessions.map((s) => [s.session_id, s]));
  const execParent = chatNodeId ?? rootId;
  for (const sid of execIds) {
    const row = byId.get(sid);
    const liveTitle = opts.sessionStates?.[sid]?.title?.trim();
    const snapTitle = row?.title?.trim();
    const title = liveTitle || snapTitle || opts.untitledExecLabel;
    const live = sessionLive(sid, opts.sessionStates);
    nodes.push({
      id: `exec:${entry.id}:${sid}`,
      kind: "exec",
      parentId: execParent,
      title,
      subtitle: opts.execTypeLabel,
      live: live || undefined,
      unread:
        sessionUnread(opts.unreadBySession, entry.id, sid) || undefined,
      agentId: entry.id,
      entry,
      sessionId: sid,
      ownerAgentId: entry.id,
    });
  }

  // Bot avatar matches the sidebar strip: any mid-turn session of this agent.
  let agentLive = chatLive || anyExecLive;
  if (!agentLive) {
    for (const state of Object.values(opts.sessionStates ?? {})) {
      if (isProcessing(state?.sessionStatus ?? null)) {
        agentLive = true;
        break;
      }
    }
  }
  nodes[0] = { ...nodes[0], live: agentLive || undefined };
  return { rootId, nodes };
}

export function buildGroupTree(
  entry: ChatWorkspaceEntry,
  opts: {
    participants: Array<{ id: string; identity?: string }>;
    agents: ReturnType<typeof useAgentStore.getState>["agents"];
    groupTabs: Array<{ agentId: string; sessionId: string }>;
    sessionStates: ReturnType<typeof useChatStore.getState>["agentStates"];
    sessionTitles: Record<string, Record<string, string | undefined>>;
    /** Per-member group-bound chat host + preview (not the 1:1 pair). */
    memberHostChats: Record<string, MemberHostChat>;
    groupLabel: string;
    chatTypeLabel: string;
    execTypeLabel: string;
    emptyChatLabel: string;
    untitledExecLabel: string;
    unreadBySession?: UnreadBySession;
  },
): FlowTree {
  const rootId = `group:${entry.id}`;
  const groupId = entry.id;

  const memberIds = new Set<string>();
  for (const p of opts.participants) {
    if (p.identity === "agent" || (!p.identity && opts.agents[p.id])) {
      memberIds.add(p.id);
    }
  }
  for (const tab of opts.groupTabs) memberIds.add(tab.agentId);
  for (const agentId of Object.keys(opts.memberHostChats)) {
    if (opts.memberHostChats[agentId]?.hostSessionId) memberIds.add(agentId);
  }

  const nodes: FlowNode[] = [
    {
      id: rootId,
      kind: "group",
      parentId: null,
      title: entry.name,
      subtitle: opts.groupLabel,
      groupSessionId: groupId,
      entry,
    },
  ];

  // Members that only appear via a bound open/active/live exec (roster lag).
  for (const [agentId, storage] of Object.entries(opts.agents)) {
    if (memberIds.has(agentId)) continue;
    const openForMember = opts.groupTabs
      .filter((t) => t.agentId === agentId)
      .map((t) => t.sessionId);
    const excludeHost = opts.memberHostChats[agentId]?.hostSessionId;
    if (
      execIdsUnderChat({
        chatSessionId: groupId,
        openSessionIds: openForMember,
        sessions: storage.sessions ?? [],
        sessionStates: opts.sessionStates[agentId]?.sessionStates,
        allowUnbound: false,
        excludeSessionIds: excludeHost
          ? new Set([excludeHost])
          : undefined,
      }).length > 0
    ) {
      memberIds.add(agentId);
    }
  }

  let groupLive = false;
  for (const agentId of memberIds) {
    const agent = opts.agents[agentId];
    const memberNodeId = `member:${groupId}:${agentId}`;
    const chatNodeId = `gchat:${groupId}:${agentId}`;
    const openForMember = opts.groupTabs
      .filter((t) => t.agentId === agentId)
      .map((t) => t.sessionId);
    const hostChat = opts.memberHostChats[agentId];
    const hostId = hostChat?.hostSessionId ?? null;
    const execIds = execIdsUnderChat({
      chatSessionId: groupId,
      openSessionIds: openForMember,
      sessions: agent?.sessions ?? [],
      sessionStates: opts.sessionStates[agentId]?.sessionStates,
      allowUnbound: false,
      excludeSessionIds: hostId ? new Set([hostId]) : undefined,
    });

    let chatLive = false;
    const execNodes: FlowNode[] = [];
    for (const sid of execIds) {
      const live = sessionLive(
        sid,
        opts.sessionStates[agentId]?.sessionStates,
      );
      chatLive = chatLive || live;
      const title =
        opts.sessionTitles[agentId]?.[sid]?.trim() ||
        opts.untitledExecLabel;
      execNodes.push({
        id: `gexec:${groupId}:${agentId}:${sid}`,
        kind: "exec",
        parentId: chatNodeId,
        title,
        subtitle: opts.execTypeLabel,
        live: live || undefined,
        unread:
          sessionUnread(opts.unreadBySession, agentId, sid) || undefined,
        agentId,
        entry,
        sessionId: sid,
        ownerAgentId: agentId,
      });
    }

    const hostLive = hostId
      ? sessionLive(hostId, opts.sessionStates[agentId]?.sessionStates)
      : false;
    const branchLive = chatLive || hostLive;
    const hostTitle =
      hostChat?.preview?.trim() ||
      (hostId
        ? opts.sessionTitles[agentId]?.[hostId]?.trim()
        : undefined) ||
      opts.emptyChatLabel;
    groupLive = groupLive || branchLive;
    nodes.push({
      id: memberNodeId,
      kind: "member",
      parentId: rootId,
      title: agent?.meta.name ?? agentId.slice(0, 8),
      subtitle: agent?.meta.role || undefined,
      agentId,
      avatar: agent?.meta.avatar,
      version: agent?.meta.version,
      builtinAvatar: agent?.meta.builtin_avatar,
      entry,
      live: branchLive || undefined,
    });
    nodes.push({
      id: chatNodeId,
      kind: "chat",
      parentId: memberNodeId,
      // Group-bound chat host for this bot — never the 1:1 pair preview.
      title: hostTitle,
      subtitle: opts.chatTypeLabel,
      live: branchLive || undefined,
      unread:
        sessionUnread(opts.unreadBySession, agentId, hostId) || undefined,
      agentId,
      entry,
      sessionId: hostId ?? undefined,
      citeSeq: hostChat?.citeSeq,
    });
    nodes.push(...execNodes);
  }

  nodes[0] = { ...nodes[0], live: groupLive || undefined };
  return { rootId, nodes };
}

export function useChatWorkspaceTrees(entries: ChatWorkspaceEntry[]): FlowTree[] {
  const { t } = useTranslation();
  const agents = useAgentStore((s) => s.agents);
  const agentStates = useChatStore((s) => s.agentStates);
  const unreadBySession = useAgentInboxStore((s) => s.unreadBySession);
  const groupTabs = useChatSessionStore((s) => s.groupTabs);
  const windows = useChatSessionStore((s) => s.windows);
  const groups = useProjectGroupStore((s) => s.groups);
  const dms = useProjectGroupStore((s) => s.dms);
  // Resolved hosts that citations have not stamped yet (cold canvas).
  // Keys: `groupId|agentId` for group members, `pair|agentId` for 1:1.
  const [resolvedHosts, setResolvedHosts] = useState<Record<string, string>>(
    {},
  );

  useEffect(() => {
    let cancelled = false;
    const jobs: Array<Promise<void>> = [];
    for (const entry of entries) {
      if (entry.kind === "agent") {
        const chatId = entry.chatSessionId;
        if (!chatId) continue;
        const key = `pair|${entry.id}`;
        if (resolvedHosts[key] || peekChatHostSessionId(entry.id, chatId)) {
          continue;
        }
        jobs.push(
          resolveChatHostSessionId(entry.id, chatId).then((host) => {
            if (cancelled || !host) return;
            setResolvedHosts((prev) =>
              prev[key] === host ? prev : { ...prev, [key]: host },
            );
          }),
        );
        continue;
      }
      if (entry.kind !== "group") continue;
      const session =
        groups.find((g) => g.session_id === entry.id) ??
        dms.find((g) => g.session_id === entry.id);
      for (const p of session?.participants ?? []) {
        if (!(p.identity === "agent" || (!p.identity && agents[p.id]))) continue;
        const key = `${entry.id}|${p.id}`;
        if (resolvedHosts[key] || peekChatHostSessionId(p.id, entry.id)) continue;
        jobs.push(
          resolveChatHostSessionId(p.id, entry.id).then((host) => {
            if (cancelled || !host) return;
            setResolvedHosts((prev) =>
              prev[key] === host ? prev : { ...prev, [key]: host },
            );
          }),
        );
      }
    }
    void Promise.all(jobs);
    return () => {
      cancelled = true;
    };
  }, [entries, groups, dms, agents, resolvedHosts]);

  return useMemo(() => {
    const groupById = new Map(
      [...groups, ...dms].map((g) => [g.session_id, g] as const),
    );

    const sessionTitles: Record<string, Record<string, string | undefined>> = {};
    for (const [agentId, state] of Object.entries(agentStates)) {
      const titles: Record<string, string | undefined> = {};
      for (const [sid, ss] of Object.entries(state.sessionStates ?? {})) {
        titles[sid] = ss.title ?? undefined;
      }
      for (const row of agents[agentId]?.sessions ?? []) {
        if (!titles[row.session_id]) titles[row.session_id] = row.title ?? undefined;
      }
      sessionTitles[agentId] = titles;
    }

    const chatTypeLabel = t("chatWorkspace.pairChat");
    const execTypeLabel = t("chatWorkspace.exec");
    const emptyChatLabel = t("chatWorkspace.emptyChat");
    const untitledExecLabel = t("chatWorkspace.untitledExec");

    return entries.map((entry) => {
      if (entry.kind === "agent") {
        const st = agentStates[entry.id];
        const storage = agents[entry.id];
        const chatId = entry.chatSessionId;
        const win = chatId ? windows[chatId] : undefined;
        const chatRows = win ? [...win.older, ...win.tail] : undefined;
        const pairHost =
          (chatId
            ? peekChatHostSessionId(entry.id, chatId) ??
              resolvedHosts[`pair|${entry.id}`]
            : null) ?? null;
        return buildAgentTree(entry, {
          openSessionIds: st?.openSessionIds ?? [],
          sessions: storage?.sessions ?? [],
          sessionStates: st?.sessionStates,
          chatPreview: lastChatMessagePreview(chatRows),
          chatTypeLabel,
          execTypeLabel,
          emptyChatLabel,
          untitledExecLabel,
          unreadBySession,
          pairHostSessionId: pairHost,
        });
      }

      const session = groupById.get(entry.id);
      const tabs = groupTabs[entry.id]?.tabs ?? [];
      const win = windows[entry.id];
      const groupRows = win ? [...win.older, ...win.tail] : undefined;
      const fromRows = memberHostChatsFromGroupRows(entry.id, groupRows);
      const memberHostChats: Record<string, MemberHostChat> = { ...fromRows };
      for (const p of session?.participants ?? []) {
        if (!(p.identity === "agent" || (!p.identity && agents[p.id]))) continue;
        if (memberHostChats[p.id]?.hostSessionId) continue;
        const peeked = peekChatHostSessionId(p.id, entry.id);
        const resolved = resolvedHosts[`${entry.id}|${p.id}`];
        const host = peeked ?? resolved ?? null;
        if (host) {
          memberHostChats[p.id] = {
            hostSessionId: host,
            preview: memberHostChats[p.id]?.preview,
            citeSeq: memberHostChats[p.id]?.citeSeq,
          };
        }
      }
      return buildGroupTree(entry, {
        participants: session?.participants ?? [],
        agents,
        groupTabs: tabs,
        sessionStates: agentStates,
        sessionTitles,
        memberHostChats,
        groupLabel: t("chatWorkspace.group"),
        chatTypeLabel,
        execTypeLabel,
        emptyChatLabel,
        untitledExecLabel,
        unreadBySession,
      });
    });
  }, [
    entries,
    agents,
    agentStates,
    unreadBySession,
    groupTabs,
    windows,
    groups,
    dms,
    resolvedHosts,
    t,
  ]);
}
