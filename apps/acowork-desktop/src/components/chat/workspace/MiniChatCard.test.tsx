/**
 * The mini card's contract, as the grid acceptance table states it:
 *
 *   A3  one collapsed explore row, showing the newest step — never a step list
 *   A9  the body cannot scroll (no scrollbar, no pager)
 *   A10 the pending-decision block is the body's LAST child, so top-clipping
 *       cannot reach it, and its button is live
 *   A11 the DOM does not grow with the conversation (30-message ceiling)
 *
 * The fill arithmetic itself (A12) is pinned in
 * [miniTranscriptFit.test.ts](../../../lib/miniTranscriptFit.test.ts); here it is
 * only wired: jsdom has no layout, so the heights are stubbed to a card-sized
 * box and the assertions are about what the card DOES with them.
 */
import { render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MiniChatCard } from "./MiniChatCard";
import {
  useChatSessionStore,
  type ChatMessageRow,
  type Window as ChatWindow,
} from "../../../stores/chatSessionStore";
import { useChatStore } from "../../../stores/chatStore";

const ME = "user-me";
const AGENT = "agent-1";
const GROUP = "group-1";

vi.mock("../../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

/** One round's pointer row (ADR-106 D3) — what the explore line is drawn from. */
function roundRow(seq: number, name: string): ChatMessageRow {
  return {
    seq,
    ts: seq,
    from: AGENT,
    kind: "execution_round",
    body: "",
    to: ME,
    meta: {
      message_id: `round:exec-7|r${seq}`,
      agent_instance_id: AGENT,
      agent_session_id: "exec-7",
      round_id: `r${seq}`,
      in_reply_to: "u1",
      round_name: name,
    },
  };
}

function messageRow(seq: number): ChatMessageRow {
  return {
    seq,
    ts: seq,
    from: seq % 2 ? ME : AGENT,
    kind: seq % 2 ? "user_message" : "agent_message",
    body: `第 ${seq} 条消息，内容用来占位。`,
    to: seq % 2 ? AGENT : ME,
    meta: { message_id: `m${seq}` },
  };
}

/** The addressing card the router asks the human to settle. */
function cardRow(seq: number): ChatMessageRow {
  return {
    seq,
    ts: seq,
    from: AGENT,
    kind: "system_notice",
    body: "",
    to: ME,
    meta: { message_id: "n-card", notice_type: "confirm_continue" },
    delivery: {
      answered: false,
      question: {
        answered: false,
        options: [{ session_id: "exec-7", label: "Fix the bug" }],
        allow_new_task: true,
      },
    },
  };
}

function seed(rows: ChatMessageRow[]) {
  const win: ChatWindow = {
    older: [],
    tail: rows,
    total: rows.length,
    firstPos: 0,
    lastPos: rows.length - 1,
    loadingOlder: false,
    loadingNewer: false,
    pendingLocateSeq: null,
  };
  useChatSessionStore.setState({ windows: { [GROUP]: win } });
}

/** jsdom lays nothing out; give the card a real card-sized box and a probe with
 *  a measurable glyph, so the fill path runs exactly as it does in the app. */
const realRect = Element.prototype.getBoundingClientRect;
function stubLayout() {
  Object.defineProperty(HTMLElement.prototype, "clientWidth", {
    configurable: true,
    get: () => 300,
  });
  Object.defineProperty(HTMLElement.prototype, "clientHeight", {
    configurable: true,
    get: () => 240,
  });
  Element.prototype.getBoundingClientRect = function () {
    return { width: 96, height: 16 } as DOMRect;
  };
}

const entry = {
  kind: "group" as const,
  id: GROUP,
  name: "Project group",
  chatSessionId: GROUP,
};

describe("MiniChatCard", () => {
  beforeEach(() => {
    stubLayout();
    useChatStore.setState({ agentStates: {} });
  });
  afterEach(() => {
    Element.prototype.getBoundingClientRect = realRect;
  });

  it("shows one collapsed explore row naming the newest step (A3)", () => {
    seed([messageRow(1), roundRow(2, "旧的探索"), roundRow(3, "最新的探索")]);
    render(<MiniChatCard entry={entry} onOpen={() => {}} />);
    const explore = screen.getByTestId("mini-card-explore");
    expect(explore.textContent).toContain("最新的探索");
    expect(explore.textContent).not.toContain("旧的探索");
    // Collapsed: every step list / expander is absent from the DOM.
    expect(explore.querySelector("button")).toBeNull();
  });

  it("pins a pending decision as the body's last child, with a live button (A10)", () => {
    seed([messageRow(1), roundRow(2, "探索"), cardRow(3)]);
    const onOpen = vi.fn();
    render(<MiniChatCard entry={entry} onOpen={onOpen} />);
    const body = screen.getByTestId("mini-card-body");
    const decision = screen.getByTestId("mini-card-decision");
    expect(body.lastElementChild).toBe(decision);
    const button = decision.querySelector("button");
    expect(button).not.toBeNull();
    button!.click();
    expect(onOpen).toHaveBeenCalled();
  });

  it("cannot scroll its message area (A9)", () => {
    seed([messageRow(1)]);
    render(<MiniChatCard entry={entry} onOpen={() => {}} />);
    const body = screen.getByTestId("mini-card-body");
    expect(body.className).toContain("overflow-hidden");
    expect(body.className).not.toContain("overflow-y-auto");
    expect(body.querySelector("[class*='overflow-y']")).toBeNull();
  });

  it("holds the DOM ceiling however long the conversation is (A11)", () => {
    // A tall card: without the ceiling this would put all 200 rows in.
    Object.defineProperty(HTMLElement.prototype, "clientHeight", {
      configurable: true,
      get: () => 20000,
    });
    seed(Array.from({ length: 200 }, (_, i) => messageRow(i + 1)));
    render(<MiniChatCard entry={entry} onOpen={() => {}} />);
    const body = screen.getByTestId("mini-card-body");
    const bubbles = body.querySelectorAll(".bg-chat-bubble, .bg-chat-user");
    expect(bubbles.length).toBeGreaterThan(0);
    expect(bubbles.length).toBeLessThanOrEqual(30);
  });
});