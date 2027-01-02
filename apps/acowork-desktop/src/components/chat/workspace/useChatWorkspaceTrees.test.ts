import { describe, expect, it } from "vitest";
import {
  buildAgentTree,
  buildGroupTree,
  execIdsUnderChat,
  lastChatMessagePreview,
  memberHostChatsFromGroupRows,
  sessionLive,
} from "./useChatWorkspaceTrees";
import type { ChatMessageRow } from "../../../stores/chatSessionStore";
import type { ChatWorkspaceEntry } from "./useChatWorkspaceEntries";

function row(partial: Partial<ChatMessageRow> & { body: string }): ChatMessageRow {
  return {
    seq: 1,
    ts: 0,
    from: "u",
    kind: "user_message",
    to: "a",
    ...partial,
  };
}

const thinking = { status: "thinking" as const };

describe("lastChatMessagePreview", () => {
  it("returns the newest non-empty body", () => {
    expect(
      lastChatMessagePreview([
        row({ seq: 1, body: "old" }),
        row({ seq: 2, body: "  " }),
        row({ seq: 3, body: "latest" }),
      ]),
    ).toBe("latest");
  });

  it("falls back to round_name when body is empty", () => {
    expect(
      lastChatMessagePreview([
        row({
          seq: 1,
          body: "",
          kind: "execution_round",
          meta: { round_name: "代码审查" },
        }),
      ]),
    ).toBe("代码审查");
  });

  it("returns undefined for an empty window", () => {
    expect(lastChatMessagePreview([])).toBeUndefined();
    expect(lastChatMessagePreview(undefined)).toBeUndefined();
  });
});

describe("memberHostChatsFromGroupRows", () => {
  it("picks each bot's cited chat host, not the group transcript id", () => {
    const hosts = memberHostChatsFromGroupRows("group-1", [
      row({
        seq: 1,
        from: "bot-a",
        body: "from A host",
        meta: { chat_session_id: "host-a", chat_seq: 3 },
      }),
      row({
        seq: 2,
        from: "bot-b",
        body: "from B host",
        meta: { chat_session_id: "host-b", chat_seq: 1 },
      }),
      row({
        seq: 3,
        from: "human",
        body: "已把话题交给 SSE (第 1 轮)...",
      }),
    ]);
    expect(hosts["bot-a"]).toEqual({
      hostSessionId: "host-a",
      preview: "from A host",
      citeSeq: 3,
    });
    expect(hosts["bot-b"]).toEqual({
      hostSessionId: "host-b",
      preview: "from B host",
      citeSeq: 1,
    });
    expect(hosts["human"]).toBeUndefined();
  });
});

describe("execIdsUnderChat — one rule for pair and group", () => {
  it("sessionLive follows isProcessing", () => {
    expect(sessionLive("s1", { s1: { sessionStatus: thinking } })).toBe(true);
    expect(sessionLive("s1", { s1: { sessionStatus: { status: "idle" } } })).toBe(false);
  });

  it("pair: open/active belonging + mid-turn; group-bound stays off", () => {
    const ids = execIdsUnderChat({
      chatSessionId: "chat-1",
      openSessionIds: [],
      sessions: [
        { session_id: "exec-g", title: "from group", chat_session_id: "group-1" },
        { session_id: "exec-1", title: "from pair", chat_session_id: "chat-1" },
      ],
      sessionStates: {
        "exec-g": { sessionStatus: thinking },
        "exec-1": { sessionStatus: thinking },
      },
      allowUnbound: true,
    });
    expect(ids).toEqual(["exec-1"]);
  });

  it("group: same open/active/mid-turn rule; does not dump idle history", () => {
    const ids = execIdsUnderChat({
      chatSessionId: "group-1",
      openSessionIds: ["tab-1"],
      sessions: [
        { session_id: "tab-1", title: "tab", chat_session_id: "group-1" },
        { session_id: "dispatch-1", title: "handed", chat_session_id: "group-1" },
        { session_id: "old", title: "history", chat_session_id: "group-1", is_active: false },
      ],
      sessionStates: {
        "dispatch-1": { sessionStatus: thinking },
      },
      allowUnbound: false,
    });
    expect(ids).toEqual(["tab-1", "dispatch-1"]);
  });

  it("never treats the chat-host UUID as an Exec leaf (bound or unbound)", () => {
    const pairIds = execIdsUnderChat({
      chatSessionId: "chat-1",
      openSessionIds: ["pair-host", "exec-1"],
      sessions: [
        { session_id: "pair-host", title: "host", chat_session_id: "chat-1" },
        { session_id: "exec-1", title: "work", chat_session_id: "chat-1" },
      ],
      sessionStates: {
        "pair-host": { sessionStatus: thinking },
      },
      allowUnbound: true,
      excludeSessionIds: new Set(["pair-host"]),
    });
    expect(pairIds).toEqual(["exec-1"]);

    const groupIds = execIdsUnderChat({
      chatSessionId: "group-1",
      openSessionIds: [],
      sessions: [
        { session_id: "host-a", title: "host", chat_session_id: "group-1" },
        { session_id: "dispatch-1", title: "work", chat_session_id: "group-1" },
      ],
      sessionStates: {
        "host-a": { sessionStatus: thinking },
        "dispatch-1": { sessionStatus: thinking },
      },
      allowUnbound: false,
      excludeSessionIds: new Set(["host-a"]),
    });
    expect(groupIds).toEqual(["dispatch-1"]);
  });
});

describe("buildAgentTree live cues", () => {
  const entry: ChatWorkspaceEntry = {
    kind: "agent",
    id: "bot-a",
    name: "SSE.TB.Dev",
    role: "Senior Software Engineer",
    avatar: null,
    version: null,
    builtinAvatar: null,
    chatSessionId: "chat-1",
  };

  it("is Bot → Chat → Exec with live bubbling", () => {
    const tree = buildAgentTree(entry, {
      openSessionIds: ["exec-1"],
      sessions: [
        { session_id: "exec-1", title: "收集差异", chat_session_id: "chat-1" },
      ],
      sessionStates: { "exec-1": { sessionStatus: thinking, title: "收集差异" } },
      chatPreview: "hi",
      chatTypeLabel: "Chat session",
      execTypeLabel: "Exec session",
      emptyChatLabel: "Empty",
      untitledExecLabel: "Untitled",
    });
    const bot = tree.nodes.find((n) => n.kind === "agent")!;
    const chat = tree.nodes.find((n) => n.kind === "chat")!;
    const exec = tree.nodes.find((n) => n.kind === "exec")!;
    expect(chat.parentId).toBe(bot.id);
    expect(exec.parentId).toBe(chat.id);
    expect(chat.live).toBe(true);
    expect(exec.live).toBe(true);
  });

  it("does not hang the pair chat host under Chat as an Exec leaf", () => {
    const tree = buildAgentTree(entry, {
      openSessionIds: ["pair-host", "exec-1"],
      sessions: [
        { session_id: "pair-host", title: "host", chat_session_id: "chat-1" },
        { session_id: "exec-1", title: "work", chat_session_id: "chat-1" },
      ],
      sessionStates: {
        "pair-host": { sessionStatus: thinking },
        "exec-1": { sessionStatus: thinking, title: "work" },
      },
      chatPreview: "hi",
      chatTypeLabel: "Chat session",
      execTypeLabel: "Exec session",
      emptyChatLabel: "Empty",
      untitledExecLabel: "Untitled",
      pairHostSessionId: "pair-host",
    });
    const execs = tree.nodes.filter((n) => n.kind === "exec");
    expect(execs.map((n) => n.sessionId)).toEqual(["exec-1"]);
    expect(tree.nodes.find((n) => n.kind === "chat")!.sessionId).toBe(
      "pair-host",
    );
  });

  it("puts unread on the exec leaf that finished, not the chat leaf", () => {
    const tree = buildAgentTree(entry, {
      openSessionIds: ["exec-1"],
      sessions: [
        { session_id: "exec-1", title: "done", chat_session_id: "chat-1" },
      ],
      sessionStates: {},
      chatPreview: "hi",
      chatTypeLabel: "Chat session",
      execTypeLabel: "Exec session",
      emptyChatLabel: "Empty",
      untitledExecLabel: "Untitled",
      unreadBySession: { "bot-a": { "exec-1": true } },
    });
    expect(tree.nodes.find((n) => n.kind === "exec")!.unread).toBe(true);
    expect(tree.nodes.find((n) => n.kind === "chat")!.unread).toBeUndefined();
  });

  it("puts unread on the chat leaf when the pair chat session finished", () => {
    const tree = buildAgentTree(entry, {
      openSessionIds: [],
      sessions: [],
      sessionStates: {},
      chatPreview: "hi",
      chatTypeLabel: "Chat session",
      execTypeLabel: "Exec session",
      emptyChatLabel: "Empty",
      untitledExecLabel: "Untitled",
      unreadBySession: { "bot-a": { "chat-1": true } },
    });
    expect(tree.nodes.find((n) => n.kind === "chat")!.unread).toBe(true);
  });

  it("puts unread on the chat leaf when the pair host UUID finished", () => {
    const tree = buildAgentTree(entry, {
      openSessionIds: [],
      sessions: [],
      sessionStates: {},
      chatPreview: "hi",
      chatTypeLabel: "Chat session",
      execTypeLabel: "Exec session",
      emptyChatLabel: "Empty",
      untitledExecLabel: "Untitled",
      pairHostSessionId: "pair-host",
      unreadBySession: { "bot-a": { "pair-host": true } },
    });
    const chat = tree.nodes.find((n) => n.kind === "chat")!;
    expect(chat.unread).toBe(true);
    expect(chat.sessionId).toBe("pair-host");
  });
});

describe("buildGroupTree live cues", () => {
  const entry: ChatWorkspaceEntry = {
    kind: "group",
    id: "group-1",
    name: "ACowork",
    role: undefined,
    avatar: null,
    version: null,
    builtinAvatar: null,
    chatSessionId: "group-1",
  };

  const agentStorage = (id: string, name: string, sessions: Array<{
    session_id: string;
    title: string;
    chat_session_id?: string;
  }>) => ({
    meta: {
      agent_id: id,
      instance_id: id,
      node_id: "n1",
      name,
      role: "Senior Software Engineer",
      running: true,
      installed: true,
    },
    profile: {},
    sessions,
    sessionTitle: null,
    pagination: { currentPage: 1, totalPages: 1, totalCount: sessions.length, pageSize: 20 },
    isLoading: false,
    accessDenied: false,
  });

  it("is Group → Bot → Chat(host) → Exec, distinct from the 1:1 pair", () => {
    const tree = buildGroupTree(entry, {
      participants: [{ id: "bot-a", identity: "agent" }],
      agents: {
        "bot-a": agentStorage("bot-a", "SSE.TB.Dev", [
          {
            session_id: "host-a",
            title: "host title",
            chat_session_id: "group-1",
          },
          {
            session_id: "dispatch-1",
            title: "第 1 轮",
            chat_session_id: "group-1",
          },
        ]),
      },
      groupTabs: [],
      sessionStates: {
        "bot-a": {
          sessionStates: {
            "dispatch-1": { sessionStatus: thinking, title: "第 1 轮" },
            "host-a": { sessionStatus: thinking, title: "host title" },
          },
        },
      },
      sessionTitles: {
        "bot-a": { "dispatch-1": "第 1 轮", "host-a": "host title" },
      },
      memberHostChats: {
        "bot-a": {
          hostSessionId: "host-a",
          preview: "from A host chat",
          citeSeq: 4,
        },
      },
      groupLabel: "Group",
      chatTypeLabel: "Chat session",
      execTypeLabel: "Exec session",
      emptyChatLabel: "Empty",
      untitledExecLabel: "Untitled",
    });

    const group = tree.nodes.find((n) => n.kind === "group")!;
    const member = tree.nodes.find((n) => n.kind === "member")!;
    const chat = tree.nodes.find((n) => n.kind === "chat")!;
    const execs = tree.nodes.filter((n) => n.kind === "exec");
    expect(member.parentId).toBe(group.id);
    expect(chat.parentId).toBe(member.id);
    expect(execs).toHaveLength(1);
    expect(execs[0]!.parentId).toBe(chat.id);
    expect(chat.sessionId).toBe("host-a");
    expect(chat.title).toBe("from A host chat");
    expect(chat.citeSeq).toBe(4);
    expect(execs[0]!.sessionId).toBe("dispatch-1");
    expect(chat.live).toBe(true);
    expect(group.live).toBe(true);
  });

  it("gives each member its own host preview", () => {
    const tree = buildGroupTree(entry, {
      participants: [
        { id: "bot-a", identity: "agent" },
        { id: "bot-b", identity: "agent" },
      ],
      agents: {
        "bot-a": agentStorage("bot-a", "A", []),
        "bot-b": agentStorage("bot-b", "B", []),
      },
      groupTabs: [],
      sessionStates: {},
      sessionTitles: {},
      memberHostChats: {
        "bot-a": { hostSessionId: "host-a", preview: "from A" },
        "bot-b": { hostSessionId: "host-b", preview: "from B" },
      },
      groupLabel: "Group",
      chatTypeLabel: "Chat session",
      execTypeLabel: "Exec session",
      emptyChatLabel: "Empty",
      untitledExecLabel: "Untitled",
    });
    const chats = tree.nodes.filter((n) => n.kind === "chat");
    expect(chats.map((c) => c.title).sort()).toEqual(["from A", "from B"]);
    expect(chats.map((c) => c.sessionId).sort()).toEqual(["host-a", "host-b"]);
  });

  it("puts unread on the group-bound chat host leaf", () => {
    const tree = buildGroupTree(entry, {
      participants: [{ id: "bot-a", identity: "agent" }],
      agents: { "bot-a": agentStorage("bot-a", "A", []) },
      groupTabs: [],
      sessionStates: {},
      sessionTitles: {},
      memberHostChats: {
        "bot-a": { hostSessionId: "host-a", preview: "from A" },
      },
      groupLabel: "Group",
      chatTypeLabel: "Chat session",
      execTypeLabel: "Exec session",
      emptyChatLabel: "Empty",
      untitledExecLabel: "Untitled",
      unreadBySession: { "bot-a": { "host-a": true } },
    });
    expect(tree.nodes.find((n) => n.kind === "chat")!.unread).toBe(true);
  });
});
