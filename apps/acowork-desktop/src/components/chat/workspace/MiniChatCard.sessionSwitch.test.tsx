/**
 * Picking a session on the card draws THAT session — first time, with no refresh.
 *
 * The report: "卡片上切 session，第一次会显示空白，刷新一次又有了". A pick is the
 * fullscreen's own activation path (`openSession`: tab + foreground + backend
 * open + history load) and nothing else, so these cases drive that real path
 * against a stubbed gateway. The second case is the shape the blank came in: the
 * first load failed and nothing said so, so the card looked like an empty
 * conversation until a remount happened to retry it.
 */
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MiniChatCard } from "./MiniChatCard";
import { useChatStore } from "../../../stores/chatStore";
import { useAgentStore } from "../../../stores/agentStore";
import { useChatSessionStore } from "../../../stores/chatSessionStore";

const AGENT = "agent-1";
const CHAT = "chat-1";
const PICKED = "exec-9";

vi.mock("../../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
vi.mock("../../../stores/chatBlockStore", () => ({ useChatBlocks: () => ({}) }));
vi.mock("../../../lib/session-control", () => ({
  openSession: vi.fn(async () => {}),
  sendAnswer: vi.fn(async () => {}),
  sendApproval: vi.fn(async () => {}),
  closeSession: vi.fn(async () => {}),
  patchSessionConfig: vi.fn(async () => {}),
}));

/** The dropdown lives in `SessionTabBar`; the card hands it `onPick`. */
vi.mock("../SessionTabBar", () => ({
  SessionListDropdown: ({
    onPick,
    chatTab,
  }: {
    onPick?: (id: string) => void;
    chatTab?: { label: string; active: boolean; onPick: () => void };
  }) => (
    <>
      {chatTab ? (
        <button data-testid="pick-chat" onClick={chatTab.onPick}>
          {chatTab.label}
        </button>
      ) : null}
      <button data-testid="pick-session" onClick={() => onPick?.(PICKED)}>
        pick
      </button>
    </>
  ),
}));

/** A HISTORY row as the gateway sends it (`ConversationEntry`): the client maps
 *  `role` → `type` and `ts` → `timestamp` on the way in. */
const reply = (id: string, content: string, ts: number) => ({
  id,
  role: "assistant",
  content,
  ts: new Date(ts * 1000).toISOString(),
});

const ENTRY = { kind: "agent" as const, id: AGENT, name: "Ponytail.Rel", chatSessionId: CHAT };

function renderCard() {
  render(<MiniChatCard entry={ENTRY} onOpen={() => {}} />);
  // The chevron opens the dropdown; the pick is inside it.
  fireEvent.click(screen.getByLabelText("chatWorkspace.switchSession"));
  fireEvent.click(screen.getByTestId("pick-session"));
}

describe("MiniChatCard session switch", () => {
  const realFetch = globalThis.fetch;
  let failFirstLoad: boolean;

  beforeEach(() => {
    failFirstLoad = false;
    useChatSessionStore.setState({ windows: {} });
    useChatStore.setState({ agentStates: {} } as never);
    useAgentStore.setState({
      agents: {
        [AGENT]: { sessions: [{ session_id: PICKED, title: "九号会话" }], sessionTitle: "九号会话" },
      },
    } as never);
    globalThis.fetch = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      const isMessages = url.includes(`/sessions/${PICKED}/messages`);
      if (isMessages && failFirstLoad) {
        failFirstLoad = false;
        return { ok: false, status: 503, json: async () => ({}) } as unknown as Response;
      }
      const body = isMessages
        ? { messages: [reply("m1", "第一句", 1), reply("m2", "第二句", 2)], offset: 0, limit: 50, total: 2 }
        : {};
      return { ok: true, status: 200, json: async () => body } as unknown as Response;
    }) as unknown as typeof fetch;
  });

  afterEach(() => {
    globalThis.fetch = realFetch;
  });

  it("draws the picked session's messages on the FIRST pick", async () => {
    renderCard();
    await waitFor(() =>
      expect(screen.getByTestId("mini-card-body").textContent).toContain("第二句"),
    );
  });

  it("names the WORK a session of pure thoughts and tool calls is doing", async () => {
    // The report behind this: the card said "Nothing here yet" while the
    // fullscreen showed the same rows as "Exploring… 31 steps" — a session that
    // has been thinking and calling tools has no plain sentence in it yet.
    globalThis.fetch = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      const body = url.includes("/messages")
        ? {
            messages: [
              { id: "t1", role: "think", content: "先看看", ts: new Date(1000).toISOString() },
              { id: "c1", role: "tool_call", content: "grep", ts: new Date(2000).toISOString() },
              { id: "r1", role: "tool_result", content: "ok", ts: new Date(3000).toISOString() },
            ],
            offset: 0,
            limit: 50,
            total: 3,
          }
        : {};
      return { ok: true, status: 200, json: async () => body } as unknown as Response;
    }) as unknown as typeof fetch;
    renderCard();
    await waitFor(() =>
      expect(screen.getByTestId("mini-card-explore").textContent).toContain(
        "exploreBlock.step",
      ),
    );
    // The line is the fold's own: "Exploring…/Explored · N steps". 1 thought +
    // 1 tool call is 2 steps — a tool RESULT is not a step the agent took.
    expect(screen.getByTestId("mini-card-explore").textContent).toMatch(
      /exploreBlock\.(exploring|explored)/,
    );
    expect(screen.getByTestId("mini-card-body").textContent).not.toContain(
      "chatWorkspace.noMessages",
    );
  });

  it("keeps the QUESTION on an exec tab, where the exec log has no user row", async () => {
    // The reported shape: picking a session drew "Explored · 31 steps" and
    // dropped the message that started the run — the question is a chat row, the
    // work is an exec row, and the card must draw both.
    useChatSessionStore.setState({
      windows: {
        [CHAT]: {
          older: [],
          tail: [
            {
              seq: 1,
              ts: 1,
              from: "user-me",
              kind: "user_message",
              body: "群聊卡片要显示头像",
              to: AGENT,
              meta: { message_id: "m1" },
            },
            {
              seq: 2,
              ts: 2,
              from: AGENT,
              kind: "execution_round",
              body: "",
              to: "user-me",
              meta: {
                message_id: `round:${PICKED}|r1`,
                agent_instance_id: AGENT,
                agent_session_id: PICKED,
                round_id: "r1",
                in_reply_to: "m1",
              },
            },
          ],
          total: 2,
          firstPos: 0,
          lastPos: 1,
          loadingOlder: false,
          loadingNewer: false,
          pendingLocateSeq: null,
        },
      },
    } as never);
    renderCard();
    await waitFor(() =>
      expect(screen.getByTestId("mini-card-body").textContent).toContain(
        "群聊卡片要显示头像",
      ),
    );
  });

  it("follows the fullscreen back to Chat, and can go there itself", async () => {
    // The fullscreen's Chat tab is a MODE, not a session id: `activeSessionId`
    // keeps naming the last execution session while Chat is in front. A card
    // reading only the session id stayed on the old session forever — and its
    // list of execution sessions offered no way back.
    useChatSessionStore.setState({
      byAgent: { [AGENT]: { chatSessionId: CHAT, mode: "exec", resolved: true } },
    } as never);
    useChatStore.setState({
      agentStates: { [AGENT]: { activeSessionId: PICKED, sessionStates: {} } },
    } as never);
    useChatSessionStore.setState({
      windows: {
        [CHAT]: {
          older: [],
          tail: [
            {
              seq: 1,
              ts: 1,
              from: "user-me",
              kind: "user_message",
              body: "聊天会话里的问题",
              to: AGENT,
              meta: { message_id: "m1" },
            },
          ],
          total: 1,
          firstPos: 0,
          lastPos: 0,
          loadingOlder: false,
          loadingNewer: false,
          pendingLocateSeq: null,
        },
      },
    } as never);

    render(<MiniChatCard entry={ENTRY} onOpen={() => {}} />);
    fireEvent.click(screen.getByLabelText("chatWorkspace.switchSession"));
    fireEvent.click(screen.getByTestId("pick-chat"));
    // `mode` is what the card now reads, so the chat conversation is in front.
    expect(useChatSessionStore.getState().byAgent[AGENT]?.mode).toBe("chat");
    await waitFor(() =>
      expect(screen.getByTestId("mini-card-body").textContent).toContain(
        "聊天会话里的问题",
      ),
    );
  });

  it("says the load failed, and retries it in place", async () => {
    failFirstLoad = true;
    renderCard();
    await waitFor(() =>
      expect(screen.getByTestId("mini-card-body").textContent).toContain(
        "messages.loadFailed",
      ),
    );
    fireEvent.click(screen.getByTestId("mini-card-retry"));
    await waitFor(() =>
      expect(screen.getByTestId("mini-card-body").textContent).toContain("第二句"),
    );
  });
});