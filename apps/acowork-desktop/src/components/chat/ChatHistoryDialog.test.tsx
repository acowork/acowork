/**
 * ChatHistoryDialog — sender naming + tab idiom.
 *
 * Two user-visible regressions pinned here:
 *
 * 1. The sender line printed the raw participant id — for an agent that is
 *    its INSTANCE id (a UUID), which names nobody. Rows must name the agent
 *    from the local registry and the human from the signed-in account, and
 *    only fall back to the raw id when neither resolves.
 * 2. The 文本 / 图片 / 文件 tabs were accent-tinted chips of their own
 *    invention; they now follow `GlobalSearchDialog`'s pill idiom so the two
 *    dialogs read as one family.
 *
 * The tab check scans the source for the class strings (jsdom resolves
 * neither the zinc utilities nor the arbitrary `--ui-*` tokens) — same
 * approach as `common/menuItemSelected.test.tsx`.
 */
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, act, fireEvent } from "@testing-library/react";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => ({})) }));
vi.mock("../../lib/config", () => ({ getGatewayUrl: () => "http://gw.test" }));

const searchChatHistory = vi.hoisted(() => vi.fn());
vi.mock("../../lib/chat-history-api", () => ({ searchChatHistory }));

// The execution-round answer fragment is resolved through the block store's
// projection read; mock it so a test controls what a round's row shows and no
// real fetch is fired from the dialog.
const useChatBlocks = vi.hoisted(() => vi.fn(() => ({} as Record<string, never>)));
vi.mock("../../stores/chatBlockStore", () => ({ useChatBlocks }));

import { ChatHistoryDialog } from "./ChatHistoryDialog";
import { useAuthStore } from "../../stores/authStore";
import { useAgentStore } from "../../stores/agentStore";
import type { AgentStorage } from "../../stores/agentStore";
import type { HistoryHit } from "../../lib/chat-history-api";

const ME = "u-me";
/** Deliberately UUID-shaped: an unreadable id is what the bug rendered. */
const AGENT_INSTANCE = "8b1f6f0e-4a4f-4f3a-9d8b-2c5f0a7e6d31";

const __dirname = dirname(fileURLToPath(import.meta.url));
const source = readFileSync(resolve(__dirname, "ChatHistoryDialog.tsx"), "utf8");

function hit(over: Partial<HistoryHit> & Pick<HistoryHit, "from" | "kind" | "body">): HistoryHit {
  return { seq: 1, line_pos: 1, ts: 1_700_000_000, attachments: [], ...over };
}

beforeEach(() => {
  searchChatHistory.mockReset();
  useAuthStore.setState({
    accountState: "ready",
    status: "logged_in",
    accessToken: "token",
    account: {
      user_id: ME,
      username: "me",
      display_name: "Me Myself",
      role: "user",
      language: "en",
      timezone: "UTC",
      created_at: "",
      updated_at: "",
    },
  });
  useAgentStore.setState({
    agents: {
      [AGENT_INSTANCE]: {
        meta: {
          instance_id: AGENT_INSTANCE,
          agent_id: "com.acowork.senior-engineer",
          name: "Senior Engineer",
        },
      } as unknown as AgentStorage,
    },
  } as never);
});

describe("ChatHistoryDialog sender naming", () => {
  it("names the agent from the registry and the user from the account", async () => {
    searchChatHistory.mockResolvedValue({
      hits: [
        hit({ seq: 2, line_pos: 9, from: AGENT_INSTANCE, kind: "agent_message", body: "on it" }),
        hit({ seq: 1, line_pos: 4, from: ME, kind: "user_message", body: "please fix" }),
      ],
      total_lines: 9,
      next_before_line: null,
    });

    await act(async () => {
      render(<ChatHistoryDialog open chatSessionId="s-1" onClose={() => {}} />);
    });

    expect(screen.getByText("Senior Engineer")).toBeTruthy();
    expect(screen.getByText("Me Myself")).toBeTruthy();
    // The unreadable ids never reach the sender line.
    expect(screen.queryByText(AGENT_INSTANCE)).toBeNull();
    expect(screen.queryByText(ME)).toBeNull();

    // Every text row leads with a sender avatar (registry agent -> AgentAvatar,
    // human -> UserAvatar), so a row is scannable by face before the name.
    const agentRow = screen.getByText("on it").closest("button") as HTMLElement;
    const userRow = screen.getByText("please fix").closest("button") as HTMLElement;
    expect(agentRow.querySelector("img")).not.toBeNull();
    expect(userRow.querySelector("img")).not.toBeNull();
    expect(agentRow.firstElementChild?.tagName).toBe("IMG");
  });

  it("keeps a caller-supplied resolver (group surfaces know the directory)", async () => {
    searchChatHistory.mockResolvedValue({
      hits: [hit({ from: "u-bob", kind: "user_message", body: "hi" })],
      total_lines: 1,
      next_before_line: null,
    });

    await act(async () => {
      render(
        <ChatHistoryDialog
          open
          chatSessionId="s-1"
          onClose={() => {}}
          resolveName={() => "Bob"}
        />,
      );
    });

    expect(screen.getByText("Bob")).toBeTruthy();
  });
});

describe("ChatHistoryDialog execution rounds", () => {
  it("shows a round's answer fragment, resolving it from the projection", async () => {
    searchChatHistory.mockResolvedValue({
      hits: [
        hit({
          seq: 2,
          line_pos: 5,
          from: AGENT_INSTANCE,
          kind: "execution_round",
          body: "",
          exec_ref: `${AGENT_INSTANCE}|sess-9|r:m-1`,
          brief: "修复分页不满屏",
        }),
        hit({ seq: 1, line_pos: 4, from: ME, kind: "user_message", body: "帮我把分页修一下" }),
      ],
      total_lines: 6,
      next_before_line: null,
    });
    // The projection read resolves the round's answer text.
    useChatBlocks.mockReturnValue({
      [`${AGENT_INSTANCE}|sess-9|r:m-1`]: {
        ref: `${AGENT_INSTANCE}|sess-9|r:m-1`,
        status: "ok",
        projection: { answer: { body: "已修复，分页现在铺满整屏。", ts: "1" }, terminal: true },
      },
    });

    await act(async () => {
      render(<ChatHistoryDialog open chatSessionId="s-1" onClose={() => {}} />);
    });

    // The round surfaces as its own row (the reported defect: it was dropped,
    // leaving consecutive user messages with no reply between them), and shows
    // the answer head fragment — not the empty reference body.
    expect(screen.getByText("帮我把分页修一下")).toBeTruthy();
    expect(screen.getByText("已修复，分页现在铺满整屏。")).toBeTruthy();
  });

  it("paints every round of a run with the card's latest answer, not a middle one", async () => {
    // The transcript folds rounds of one session into a single run card that
    // shows `latestAnswer`. The dialog used to render each hit's own round
    // projection, so an older round's row showed a middle assistant line while
    // the card showed the last one.
    const sess = `${AGENT_INSTANCE}|sess-9`;
    searchChatHistory.mockResolvedValue({
      hits: [
        hit({
          seq: 3,
          line_pos: 9,
          from: AGENT_INSTANCE,
          kind: "execution_round",
          body: "",
          exec_ref: `${sess}|r:3`,
          brief: "第三轮",
        }),
        hit({
          seq: 2,
          line_pos: 5,
          from: AGENT_INSTANCE,
          kind: "execution_round",
          body: "",
          exec_ref: `${sess}|r:2`,
          brief: "第二轮",
        }),
      ],
      total_lines: 10,
      next_before_line: null,
    });
    useChatBlocks.mockReturnValue({
      [`${sess}|r:3`]: {
        ref: `${sess}|r:3`,
        status: "ok",
        projection: { answer: { body: "最后一条 assistant 答复", ts: "3" }, terminal: true },
      },
      [`${sess}|r:2`]: {
        ref: `${sess}|r:2`,
        status: "ok",
        projection: { answer: { body: "中间一轮的答复", ts: "2" }, terminal: true },
      },
    });

    await act(async () => {
      render(<ChatHistoryDialog open chatSessionId="s-1" onClose={() => {}} />);
    });

    expect(screen.getAllByText("最后一条 assistant 答复")).toHaveLength(2);
    expect(screen.queryByText("中间一轮的答复")).toBeNull();
  });

  it("falls back to the durable brief when the projection is not readable", async () => {
    searchChatHistory.mockResolvedValue({
      hits: [
        hit({
          seq: 2,
          line_pos: 5,
          from: AGENT_INSTANCE,
          kind: "execution_round",
          body: "",
          exec_ref: `${AGENT_INSTANCE}|sess-9|r:m-1`,
          brief: "修复分页不满屏",
        }),
      ],
      total_lines: 6,
      next_before_line: null,
    });
    useChatBlocks.mockReturnValue({}); // no projection landed yet

    await act(async () => {
      render(<ChatHistoryDialog open chatSessionId="s-1" onClose={() => {}} />);
    });

    // Never a blank row: the one-line task name stands in.
    expect(screen.getByText("修复分页不满屏")).toBeTruthy();
  });

  it("shows the matched brief, not the answer, while a query is active", async () => {
    // The brief is the round's indexed text (ADR-106 D13), so it is what a
    // keyword search matched. Rendering the answer fragment instead would show a
    // row whose highlight appears nowhere in it.
    const round = hit({
      seq: 2,
      line_pos: 5,
      from: AGENT_INSTANCE,
      kind: "execution_round",
      body: "",
      exec_ref: `${AGENT_INSTANCE}|sess-9|r:m-1`,
      brief: "修复分页不满屏",
    });
    searchChatHistory.mockResolvedValue({
      hits: [round],
      total_lines: 6,
      next_before_line: null,
    });
    useChatBlocks.mockReturnValue({
      [`${AGENT_INSTANCE}|sess-9|r:m-1`]: {
        ref: `${AGENT_INSTANCE}|sess-9|r:m-1`,
        status: "ok",
        projection: { answer: { body: "已修复，分页现在铺满整屏。", ts: "1" }, terminal: true },
      },
    });

    await act(async () => {
      render(<ChatHistoryDialog open chatSessionId="s-1" onClose={() => {}} />);
    });
    expect(screen.getByText("已修复，分页现在铺满整屏。")).toBeTruthy();

    const input = screen.getByRole("textbox");
    await act(async () => {
      fireEvent.change(input, { target: { value: "分页" } });
      fireEvent.keyDown(input, { key: "Enter" });
    });

    expect(searchChatHistory).toHaveBeenLastCalledWith("s-1", "text", "分页", null, 50);
    // The matched brief is what the row shows, with the hit highlighted in it
    // (`getByText` can only see the `<mark>` slice, so compare the row's text).
    const row = screen.getByText("分页").closest("button") as HTMLElement;
    expect(row.textContent).toContain("修复分页不满屏");
    expect(row.textContent).not.toContain("已修复");
  });

  it("asks for no projection at all while the dialog is closed", async () => {
    // `hits` outlives `open`, so an ungated ref list would leave a closed dialog
    // holding block watchers and a 15s pending poll for rounds nobody renders.
    searchChatHistory.mockResolvedValue({
      hits: [
        hit({
          from: AGENT_INSTANCE,
          kind: "execution_round",
          body: "",
          exec_ref: `${AGENT_INSTANCE}|sess-9|r:m-1`,
          brief: "修复分页不满屏",
        }),
      ],
      total_lines: 1,
      next_before_line: null,
    });
    useChatBlocks.mockReturnValue({});

    const { rerender } = await act(async () =>
      render(<ChatHistoryDialog open chatSessionId="s-1" onClose={() => {}} />),
    );
    expect(useChatBlocks.mock.calls.at(-1)?.[1]).toEqual([`${AGENT_INSTANCE}|sess-9|r:m-1`]);

    await act(async () => {
      rerender(<ChatHistoryDialog open={false} chatSessionId="s-1" onClose={() => {}} />);
    });
    expect(useChatBlocks.mock.calls.at(-1)?.[1]).toEqual([]);
  });
});

describe("ChatHistoryDialog footer", () => {
  it("keeps the only dismissal in a divider-separated footer", async () => {
    searchChatHistory.mockResolvedValue({ hits: [], total_lines: 0, next_before_line: null });

    await act(async () => {
      render(<ChatHistoryDialog open chatSessionId="s-1" onClose={() => {}} />);
    });

    const close = screen.getByRole("button", { name: "Close" });
    const footer = close.parentElement as HTMLElement;
    // The footer IS the divider-separated dialog zone (border-t + zone height),
    // matching GlobalSearchDialog.
    expect(footer.className).toContain("border-t");
    expect(footer.className).toContain("min-h-[var(--ui-dialog-zone-h)]");
    // One dismissal control only — the header's X is gone.
    expect(screen.getAllByRole("button", { name: "Close" })).toHaveLength(1);
    expect(source).not.toContain("<X ");
  });
});

describe("ChatHistoryDialog tab strip", () => {
  it("uses GlobalSearchDialog's pill tabs", () => {
    // Active pill: zinc wash + full-strength text (NOT accent-colored text on
    // an accent tint, which is what this dialog shipped with).
    expect(source).toContain("rounded-full px-3 py-1.5 text-xs font-medium transition-colors");
    expect(source).toContain('"bg-surface-hover text-text"');
    expect(source).toContain(
      '"text-text-tertiary hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"',
    );
    // The hand-rolled accent chip is gone.
    expect(source).not.toContain("bg-[var(--color-accent)]/12");
    // Zone height token, so the strip lines up with the search dialog's rows.
    expect(source).toContain("min-h-[var(--ui-dialog-zone-h)]");
  });
});
