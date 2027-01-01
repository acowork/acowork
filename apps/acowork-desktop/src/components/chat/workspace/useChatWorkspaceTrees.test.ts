import { describe, expect, it } from "vitest";
import {
  buildAgentTree,
  buildGroupTree,
  execIdsUnderChat,
  lastChatMessagePreview,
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
        { session_id: "exec-idle", title: "old", chat_session_id: "chat-1", is_active: false },
      ],
      sessionStates: {
        "exec-g": { sessionStatus: thinking },
        "exec-1": { sessionStatus: thinking },
      },
      allowUnbound: true,
    });
    expect(ids).toEqual(["exec-1"]);
  });

  it("pair: open tabs that belong win over the is_active fallback", () => {
    const ids = execIdsUnderChat({
      chatSessionId: "chat-1",
      openSessionIds: ["exec-open"],
      sessions: [
        { session_id: "exec-open", title: "open", chat_session_id: "chat-1" },
        { session_id: "exec-active", title: "active", chat_session_id: "chat-1", is_active: true },
      ],
      sessionStates: {},
      allowUnbound: true,
    });
    expect(ids).toEqual(["exec-open"]);
  });

  it("group: same open/active/mid-turn rule; does not dump idle history", () => {
    const ids = execIdsUnderChat({
      chatSessionId: "group-1",
      openSessionIds: ["tab-1"],
      sessions: [
        { session_id: "tab-1", title: "tab", chat_session_id: "group-1" },
        { session_id: "dispatch-1", title: "handed", chat_session_id: "group-1" },
        { session_id: "old", title: "history", chat_session_id: "group-1", is_active: false },
        { session_id: "other", title: "1:1", chat_session_id: "chat-x" },
      ],
      sessionStates: {
        "dispatch-1": { sessionStatus: thinking },
      },
      allowUnbound: false,
    });
    // open tab + mid-turn dispatch; idle history and foreign chat stay out.
    expect(ids).toEqual(["tab-1", "dispatch-1"]);
  });

  it("group: unbound mid-turn is not claimed without chat_session_id", () => {
    const ids = execIdsUnderChat({
      chatSessionId: "group-1",
      openSessionIds: [],
      sessions: [{ session_id: "loose", title: "x" }],
      sessionStates: { loose: { sessionStatus: thinking } },
      allowUnbound: false,
    });
    expect(ids).toEqual([]);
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

  it("marks the Chat leaf and bot live when the chat host itself is mid-turn", () => {
    const tree = buildAgentTree(entry, {
      openSessionIds: [],
      sessions: [],
      sessionStates: { "chat-1": { sessionStatus: thinking } },
      chatPreview: "聊天界面弹出卡片...",
      chatTypeLabel: "Chat session",
      execTypeLabel: "Exec session",
      emptyChatLabel: "Empty",
      untitledExecLabel: "Untitled",
    });
    expect(tree.nodes.find((n) => n.kind === "chat")?.live).toBe(true);
    expect(tree.nodes.find((n) => n.kind === "agent")?.live).toBe(true);
  });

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
    expect(bot.live).toBe(true);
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

  it("is Group → Bot → Chat → Exec, with live bubbling from a bound dispatch", () => {
    const tree = buildGroupTree(entry, {
      participants: [{ id: "bot-a", identity: "agent" }],
      agents: {
        "bot-a": {
          meta: {
            agent_id: "bot-a",
            instance_id: "bot-a",
            node_id: "n1",
            name: "SSE.TB.Dev",
            role: "Senior Software Engineer",
            running: true,
            installed: true,
          },
          profile: {},
          sessions: [
            {
              session_id: "dispatch-1",
              title: "第 1 轮",
              chat_session_id: "group-1",
            },
          ],
          sessionTitle: null,
          pagination: { currentPage: 1, totalPages: 1, totalCount: 1, pageSize: 20 },
          isLoading: false,
          accessDenied: false,
        },
      },
      groupTabs: [],
      sessionStates: {
        "bot-a": {
          sessionStates: {
            "dispatch-1": { sessionStatus: thinking, title: "第 1 轮" },
          },
        },
      },
      sessionTitles: { "bot-a": { "dispatch-1": "第 1 轮" } },
      memberChats: {
        "bot-a": {
          chatSessionId: "pair-chat-a",
          preview: "聊天界面弹出卡片...",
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
    const exec = tree.nodes.find((n) => n.kind === "exec")!;
    expect(member.parentId).toBe(group.id);
    expect(chat.parentId).toBe(member.id);
    expect(exec.parentId).toBe(chat.id);
    // Pair chat of the member — never the group transcript id / preview.
    expect(chat.sessionId).toBe("pair-chat-a");
    expect(chat.title).toBe("聊天界面弹出卡片...");
    expect(exec.sessionId).toBe("dispatch-1");
    expect(exec.live).toBe(true);
    expect(chat.live).toBe(true);
    expect(member.live).toBe(true);
    expect(group.live).toBe(true);
  });

  it("gives each member its own Chat preview, not the group latest line", () => {
    const tree = buildGroupTree(entry, {
      participants: [
        { id: "bot-a", identity: "agent" },
        { id: "bot-b", identity: "agent" },
      ],
      agents: {
        "bot-a": {
          meta: {
            agent_id: "bot-a",
            instance_id: "bot-a",
            node_id: "n1",
            name: "A",
            running: true,
            installed: true,
          },
          profile: {},
          sessions: [],
          sessionTitle: null,
          pagination: { currentPage: 1, totalPages: 1, totalCount: 0, pageSize: 20 },
          isLoading: false,
          accessDenied: false,
        },
        "bot-b": {
          meta: {
            agent_id: "bot-b",
            instance_id: "bot-b",
            node_id: "n1",
            name: "B",
            running: true,
            installed: true,
          },
          profile: {},
          sessions: [],
          sessionTitle: null,
          pagination: { currentPage: 1, totalPages: 1, totalCount: 0, pageSize: 20 },
          isLoading: false,
          accessDenied: false,
        },
      },
      groupTabs: [],
      sessionStates: {},
      sessionTitles: {},
      memberChats: {
        "bot-a": { chatSessionId: "c-a", preview: "from A" },
        "bot-b": { chatSessionId: "c-b", preview: "from B" },
      },
      groupLabel: "Group",
      chatTypeLabel: "Chat session",
      execTypeLabel: "Exec session",
      emptyChatLabel: "Empty",
      untitledExecLabel: "Untitled",
    });
    const titles = tree.nodes
      .filter((n) => n.kind === "chat")
      .map((n) => n.title)
      .sort();
    expect(titles).toEqual(["from A", "from B"]);
  });
});
