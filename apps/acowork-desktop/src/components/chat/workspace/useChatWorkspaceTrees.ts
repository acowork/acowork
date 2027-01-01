/**
 * Build vertical flow trees from the Chat inbox entries.
 *
 * Pair (1:1) tree — 3 levels:
 *   Bot → Chat session → Exec session(s)
 *
 * Group tree — 4 levels:
 *   Group → Bot → Chat session → Exec session(s)
 *
 * Under a group, each Bot's Chat leaf is that bot's own pair Chat session
 * (title = latest message in THAT window) — never the group's transcript
 * line, or every member would show the same "已把话题交给…" preview.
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
 * group. On the group tree the Chat leaf is the pair session, while Exec
 * belonging is still keyed by the group id.
 */
import { useMemo } from "react";
import { useTranslation } from "../../../i18n/useTranslation";
import { isProcessing, type SessionStatus } from "../../../lib/types";
import { useAgentStore } from "../../../stores/agentStore";
import { useChatStore } from "../../../stores/chatStore";
import {
  useChatSessionStore,
  type ChatMessageRow,
} from "../../../stores/chatSessionStore";
import { useProjectGroupStore } from "../../../stores/projectGroupStore";
import type { ChatWorkspaceEntry } from "./useChatWorkspaceEntries";
import type { FlowNode, FlowTree } from "./flowTypes";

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

function belongsUnderChat(
  sessionId: string,
  row: SessionSnap | undefined,
  chatSessionId: string | null,
  allowUnbound: boolean,
): boolean {
  if (chatSessionId && sessionId === chatSessionId) return false;
  const bound = row?.chat_session_id ?? null;
  if (bound) return bound === chatSessionId;
  return allowUnbound;
}

/**
 * Exec session ids under one Chat leaf — pair and group share this.
 *
 * `openSessionIds` is the surface's open set (pair tab strip / group-exec
 * tabs for that member). `allowUnbound` is true only for pair trees.
 */
export function execIdsUnderChat(opts: {
  chatSessionId: string | null;
  openSessionIds: string[];
  sessions: SessionSnap[];
  sessionStates: SessionStates;
  allowUnbound: boolean;
}): string[] {
  const byId = new Map(opts.sessions.map((s) => [s.session_id, s]));
  const belong = (sid: string) =>
    belongsUnderChat(
      sid,
      byId.get(sid),
      opts.chatSessionId,
      opts.allowUnbound,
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
  let chatNodeId: string | null = null;
  const execIds = execIdsUnderChat({
    chatSessionId: chatId,
    openSessionIds: opts.openSessionIds,
    sessions: opts.sessions,
    sessionStates: opts.sessionStates,
    allowUnbound: true,
  });

  let anyExecLive = false;
  for (const sid of execIds) {
    if (sessionLive(sid, opts.sessionStates)) {
      anyExecLive = true;
      break;
    }
  }
  const chatLive =
    (chatId ? sessionLive(chatId, opts.sessionStates) : false) || anyExecLive;

  if (chatId) {
    chatNodeId = `chat:${entry.id}:${chatId}`;
    nodes.push({
      id: chatNodeId,
      kind: "chat",
      parentId: rootId,
      title: opts.chatPreview?.trim() || opts.emptyChatLabel,
      subtitle: opts.chatTypeLabel,
      live: chatLive || undefined,
      agentId: entry.id,
      entry,
      sessionId: chatId,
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
    /** Per-member pair Chat session id + latest-message preview. */
    memberChats: Record<
      string,
      { chatSessionId: string | null; preview: string | undefined }
    >;
    groupLabel: string;
    chatTypeLabel: string;
    execTypeLabel: string;
    emptyChatLabel: string;
    untitledExecLabel: string;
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
    if (
      execIdsUnderChat({
        chatSessionId: groupId,
        openSessionIds: openForMember,
        sessions: storage.sessions ?? [],
        sessionStates: opts.sessionStates[agentId]?.sessionStates,
        allowUnbound: false,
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
    const execIds = execIdsUnderChat({
      chatSessionId: groupId,
      openSessionIds: openForMember,
      sessions: agent?.sessions ?? [],
      sessionStates: opts.sessionStates[agentId]?.sessionStates,
      allowUnbound: false,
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
        agentId,
        entry,
        sessionId: sid,
        ownerAgentId: agentId,
      });
    }

    const memberChat = opts.memberChats[agentId];
    const memberChatId = memberChat?.chatSessionId ?? null;
    // Live on the Chat leaf: the member's own pair host mid-turn, or any
    // group-bound exec under it.
    const pairChatLive = memberChatId
      ? sessionLive(
          memberChatId,
          opts.sessionStates[agentId]?.sessionStates,
        )
      : false;
    const branchLive = chatLive || pairChatLive;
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
      // Each member's Chat is that bot's own pair session — not the group's
      // transcript. Reusing the group preview made every leaf show the same
      // line ("已把话题交给…").
      title: memberChat?.preview?.trim() || opts.emptyChatLabel,
      subtitle: opts.chatTypeLabel,
      live: branchLive || undefined,
      agentId,
      entry,
      sessionId: memberChatId ?? undefined,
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
  const groupTabs = useChatSessionStore((s) => s.groupTabs);
  const windows = useChatSessionStore((s) => s.windows);
  const byAgent = useChatSessionStore((s) => s.byAgent);
  const groups = useProjectGroupStore((s) => s.groups);
  const dms = useProjectGroupStore((s) => s.dms);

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

    const memberChats: Record<
      string,
      { chatSessionId: string | null; preview: string | undefined }
    > = {};
    for (const agentId of Object.keys(agents)) {
      const chatSessionId = byAgent[agentId]?.chatSessionId ?? null;
      const win = chatSessionId ? windows[chatSessionId] : undefined;
      const chatRows = win ? [...win.older, ...win.tail] : undefined;
      memberChats[agentId] = {
        chatSessionId,
        preview: lastChatMessagePreview(chatRows),
      };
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
        return buildAgentTree(entry, {
          openSessionIds: st?.openSessionIds ?? [],
          sessions: storage?.sessions ?? [],
          sessionStates: st?.sessionStates,
          chatPreview: lastChatMessagePreview(chatRows),
          chatTypeLabel,
          execTypeLabel,
          emptyChatLabel,
          untitledExecLabel,
        });
      }

      const session = groupById.get(entry.id);
      const tabs = groupTabs[entry.id]?.tabs ?? [];
      return buildGroupTree(entry, {
        participants: session?.participants ?? [],
        agents,
        groupTabs: tabs,
        sessionStates: agentStates,
        sessionTitles,
        memberChats,
        groupLabel: t("chatWorkspace.group"),
        chatTypeLabel,
        execTypeLabel,
        emptyChatLabel,
        untitledExecLabel,
      });
    });
  }, [entries, agents, agentStates, groupTabs, windows, byAgent, groups, dms, t]);
}
