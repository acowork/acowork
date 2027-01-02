// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";
import { rememberChatHostSessionId } from "./chatHostSession";
import {
  applyBotOpenTarget,
  chatIdsToWarmHosts,
  classifyBotSession,
  resolveBotOpenTarget,
  type BotOpenTargetInput,
} from "./botOpenTarget";

const thinking = { status: "thinking" as const };

function baseInput(
  over: Partial<BotOpenTargetInput> = {},
): BotOpenTargetInput {
  return {
    agentId: "bot-a",
    pairChatSessionId: "pair-chat",
    sessions: [],
    sessionStates: {},
    groupChatIds: new Set(["group-1"]),
    unreadSessionIds: new Set(),
    ...over,
  };
}

describe("classifyBotSession", () => {
  it("maps a group chat host to group-chat", () => {
    rememberChatHostSessionId("bot-a", "group-1", "host-a");
    expect(
      classifyBotSession("bot-a", "host-a", baseInput()),
    ).toEqual({
      kind: "group-chat",
      groupId: "group-1",
      agentId: "bot-a",
      sessionId: "host-a",
    });
  });

  it("maps a group-bound exec to group-exec", () => {
    expect(
      classifyBotSession(
        "bot-a",
        "exec-g",
        baseInput({
          sessions: [
            { session_id: "exec-g", chat_session_id: "group-1" },
          ],
        }),
      ),
    ).toEqual({
      kind: "group-exec",
      groupId: "group-1",
      agentId: "bot-a",
      sessionId: "exec-g",
    });
  });

  it("maps the pair chat id to pair-chat", () => {
    expect(
      classifyBotSession("bot-a", "pair-chat", baseInput()),
    ).toEqual({ kind: "pair-chat", agentId: "bot-a" });
  });

  it("maps the pair chat host UUID to pair-chat (not pair-exec)", () => {
    rememberChatHostSessionId("bot-a", "pair-chat", "pair-host");
    expect(
      classifyBotSession("bot-a", "pair-host", baseInput()),
    ).toEqual({ kind: "pair-chat", agentId: "bot-a" });
  });
});

describe("resolveBotOpenTarget", () => {
  beforeEach(() => {
    rememberChatHostSessionId("bot-a", "group-1", "host-a");
  });

  it("prefers a mid-turn group host over the pair", () => {
    const target = resolveBotOpenTarget(
      baseInput({
        sessionStates: {
          "host-a": { sessionStatus: thinking, lastAccessed: 2 },
          "pair-chat": { sessionStatus: thinking, lastAccessed: 1 },
        },
      }),
    );
    expect(target).toEqual({
      kind: "group-chat",
      groupId: "group-1",
      agentId: "bot-a",
      sessionId: "host-a",
    });
  });

  it("uses unread group exec when nothing is mid-turn", () => {
    const target = resolveBotOpenTarget(
      baseInput({
        sessions: [
          { session_id: "exec-g", chat_session_id: "group-1" },
        ],
        unreadSessionIds: new Set(["exec-g"]),
        sessionStates: {
          "exec-g": { sessionStatus: { status: "idle" }, lastAccessed: 5 },
        },
      }),
    );
    expect(target).toEqual({
      kind: "group-exec",
      groupId: "group-1",
      agentId: "bot-a",
      sessionId: "exec-g",
    });
  });

  it("falls back to pair-chat with no busy or unread sessions", () => {
    expect(resolveBotOpenTarget(baseInput())).toEqual({
      kind: "pair-chat",
      agentId: "bot-a",
    });
  });

  it("warms the pair chat id plus bound candidate groups only", () => {
    const ids = chatIdsToWarmHosts(
      baseInput({
        sessions: [
          { session_id: "exec-g", chat_session_id: "group-1" },
        ],
        unreadSessionIds: new Set(["exec-g"]),
      }),
    );
    expect(ids).toContain("pair-chat");
    expect(ids).toContain("group-1");
  });
});

describe("applyBotOpenTarget", () => {
  it("opens group chat source instead of selecting the agent", async () => {
    const { useAgentStore } = await import("../stores/agentStore");
    const { useProjectGroupStore } = await import("../stores/projectGroupStore");
    const { useChatSessionStore } = await import("../stores/chatSessionStore");
    const { useAgentInboxStore } = await import("../stores/agentInboxStore");

    const selectAgent = vi.fn();
    const selectGroup = vi.fn();
    const openGroupChatSource = vi.fn();
    const setGroupActiveTab = vi.fn();
    const setMode = vi.fn();
    const markSessionRead = vi.fn();
    const setSessionVisible = vi.fn();

    const agentSpy = vi
      .spyOn(useAgentStore.getState(), "selectAgent")
      .mockImplementation(selectAgent);
    const groupSpy = vi
      .spyOn(useProjectGroupStore.getState(), "selectGroup")
      .mockImplementation(selectGroup);
    const sourceSpy = vi
      .spyOn(useChatSessionStore.getState(), "openGroupChatSource")
      .mockImplementation(openGroupChatSource);
    const tabSpy = vi
      .spyOn(useChatSessionStore.getState(), "setGroupActiveTab")
      .mockImplementation(setGroupActiveTab);
    const modeSpy = vi
      .spyOn(useChatSessionStore.getState(), "setMode")
      .mockImplementation(setMode);
    const readSpy = vi
      .spyOn(useAgentInboxStore.getState(), "markSessionRead")
      .mockImplementation(markSessionRead);
    const visSpy = vi
      .spyOn(useAgentInboxStore.getState(), "setSessionVisible")
      .mockImplementation(setSessionVisible);

    applyBotOpenTarget({
      kind: "group-chat",
      groupId: "group-1",
      agentId: "bot-a",
      sessionId: "host-a",
    });

    expect(selectAgent).toHaveBeenCalledWith(null);
    expect(selectGroup).toHaveBeenCalledWith("group-1");
    expect(setGroupActiveTab).toHaveBeenCalledWith("group-1", null);
    expect(openGroupChatSource).toHaveBeenCalledWith({
      groupId: "group-1",
      agentId: "bot-a",
      sessionId: "host-a",
      seq: -1,
    });
    expect(setMode).not.toHaveBeenCalled();
    expect(setSessionVisible).toHaveBeenCalledWith("bot-a", "host-a", true);
    expect(markSessionRead).toHaveBeenCalledWith("bot-a", "host-a");

    agentSpy.mockRestore();
    groupSpy.mockRestore();
    sourceSpy.mockRestore();
    tabSpy.mockRestore();
    modeSpy.mockRestore();
    readSpy.mockRestore();
    visSpy.mockRestore();
  });
});
