/**
 * `taskExecSessionIn` — "这个任务的执行 session 是哪一个" 的唯一判据。
 *
 * 这条规则住在客户端（群聊转录里找引用行），所以它得有一个能跑的检查：
 * 认错任务 / 认错行，用户就会被送到别人的执行现场。
 *
 * 另一半是 `openTaskExecSession` 的副作用：它把主区换到执行面，所以必须顺手
 * 收起 Setup 弹框 —— 弹框盖着，用户看到的是"点了没反应"。
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { taskExecSessionIn, openTaskExecSession } from "./pmTaskExecSession";
import { useLayoutStore } from "../stores/layoutStore";

const h = vi.hoisted(() => ({
  fetch: vi.fn(),
  sessionExists: vi.fn(),
  openSession: vi.fn(),
  selectAgent: vi.fn(),
  setMode: vi.fn(),
}));

vi.mock("./config", () => ({ getGatewayUrl: () => "http://127.0.0.1:19876" }));
vi.mock("./session-control", () => ({ sessionExists: h.sessionExists }));
vi.mock("../stores/authStore", () => ({
  useAuthStore: { getState: () => ({ accessToken: null }) },
}));
vi.mock("../stores/agentStore", () => ({
  useAgentStore: { getState: () => ({ selectAgent: h.selectAgent }) },
}));
vi.mock("../stores/chatStore", () => ({
  useChatStore: { getState: () => ({ openSession: h.openSession }) },
}));
vi.mock("../stores/chatSessionStore", () => ({
  useChatSessionStore: { getState: () => ({ setMode: h.setMode }) },
}));
vi.mock("../stores/projectGroupStore", () => ({
  useProjectGroupStore: {
    getState: () => ({
      groups: [
        { project_id: "p-1", session_id: "chat-1" },
        { project_id: "w-1", session_id: "chat-w" },
      ],
      fetchGroups: vi.fn(),
    }),
  },
}));

const round = (taskId: string, instance: string, session: string) => ({
  kind: "execution_round",
  meta: { task_id: taskId, agent_instance_id: instance, agent_session_id: session },
});

describe("taskExecSessionIn", () => {
  it("returns the newest round for the task (rows ascend by seq)", () => {
    const rows = [
      round("t-1", "inst-a", "sess-old"),
      round("t-2", "inst-x", "sess-other"),
      round("t-1", "inst-a", "sess-new"),
    ];
    expect(taskExecSessionIn(rows, "t-1")).toEqual({
      agentInstanceId: "inst-a",
      execSessionId: "sess-new",
    });
  });

  it("ignores rows of another task, other kinds, and half-addresses", () => {
    const rows = [
      { kind: "user_message", meta: { task_id: "t-1" } },
      { kind: "execution_round", meta: { task_id: "t-1", agent_instance_id: "inst-a" } },
      { kind: "execution_round", meta: { task_id: "t-1", agent_session_id: "sess-b" } },
      round("t-2", "inst-a", "sess-other"),
    ];
    expect(taskExecSessionIn(rows, "t-1")).toBeNull();
  });

  it("never throws on an empty transcript", () => {
    expect(taskExecSessionIn([], "t-1")).toBeNull();
  });
});

describe("openTaskExecSession", () => {
  beforeEach(() => {
    vi.stubGlobal("fetch", h.fetch);
    h.fetch.mockResolvedValue({ ok: true, json: async () => ({ messages: [round("t-1", "i", "s")] }) });
    h.sessionExists.mockResolvedValue(true);
    h.openSession.mockResolvedValue(undefined);
    useLayoutStore.getState().setPanelsDialogOpen(true);
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    vi.clearAllMocks();
  });

  it("closes the setup dialog it was clicked from once the jump succeeded", async () => {
    expect(await openTaskExecSession("p-1", "t-1")).toBe("ok");
    expect(useLayoutStore.getState().panelsDialogOpen).toBe(false);
    expect(h.openSession).toHaveBeenCalledWith("i", "s", { prepend: true });
    // openSession / setMode before selectAgent — otherwise cold-start
    // adoptRuntimeTabs can yank the drill onto another foreground tab.
    expect(h.setMode.mock.invocationCallOrder[0]).toBeLessThan(
      h.selectAgent.mock.invocationCallOrder[0]!,
    );
    expect(h.openSession.mock.invocationCallOrder[0]).toBeLessThan(
      h.selectAgent.mock.invocationCallOrder[0]!,
    );
  });

  it("leaves the dialog open when there is nothing to jump to", async () => {
    h.fetch.mockResolvedValue({ ok: true, json: async () => ({ messages: [] }) });
    expect(await openTaskExecSession("p-1", "t-1")).toBe("not_found");
    expect(useLayoutStore.getState().panelsDialogOpen).toBe(true);
  });
});