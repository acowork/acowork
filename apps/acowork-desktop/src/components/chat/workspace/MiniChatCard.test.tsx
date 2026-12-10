/**
 * The mini card's contract, as the grid acceptance table states it:
 *
 *   A3  one collapsed explore row, showing the newest step — never a step list
 *   A9  the body cannot scroll (no scrollbar, no pager)
 *   A10 the pending-decision block is the body's LAST child, so top-clipping
 *       cannot reach it, and its button is live
 *   A11 the DOM does not grow with the conversation (30-message ceiling)
 *
 * The body is a scroll container pinned to its bottom (the fullscreen
 * transcript's own rule), so there is no fill arithmetic left to pin: jsdom has
 * no layout, and the assertions are about which messages the card draws.
 */
import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MiniChatCard } from "./MiniChatCard";
import {
  useChatSessionStore,
  type ChatMessageRow,
  type Window as ChatWindow,
} from "../../../stores/chatSessionStore";
import { useChatStore } from "../../../stores/chatStore";
import { useAgentStore } from "../../../stores/agentStore";
import type { ChatBlockEntry } from "../../../lib/chatBlocks";

const ME = "user-me";
const AGENT = "agent-1";
const GROUP = "group-1";

vi.mock("../../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

/** The block read: an agent's answer and the run's outcome live there, not in
 *  the chat rows, so the card's two newest facts come from this hook. */
const useChatBlocks = vi.hoisted(() =>
  vi.fn((_chatId: string, _refs: string[]) => ({}) as Record<string, ChatBlockEntry>),
);
vi.mock("../../../stores/chatBlockStore", () => ({ useChatBlocks }));

/** The dropdown is the fullscreen's own (it lives in `SessionTabBar`). The card
 *  hands it `onPick` — the foreground moves, the grid stays put — so the stamp
 *  picks a session id and nothing else. */
vi.mock("../SessionTabBar", () => ({
  SessionListDropdown: ({ onPick }: { onPick?: (sessionId: string) => void }) => (
    <button data-testid="pick-session" onClick={() => onPick?.("exec-9")}>
      pick
    </button>
  ),
}));

/** One round's pointer row (ADR-106 D3) — what the explore line is drawn from. */
function roundRow(
  seq: number,
  name: string,
  exec = "exec-7",
  inReplyTo = "m1",
): ChatMessageRow {
  return {
    seq,
    ts: seq,
    from: AGENT,
    kind: "execution_round",
    body: "",
    to: ME,
    meta: {
      message_id: `round:${exec}|r${seq}`,
      agent_instance_id: AGENT,
      agent_session_id: exec,
      round_id: `r${seq}`,
      in_reply_to: inReplyTo,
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
  // The suite's global default is 600px of every element, which no card-sized
  // box can hold: the fill subtracts the pinned rows (the explore line) from the
  // column before filling it, so a 600px line leaves zero room and the card
  // legitimately draws no bubbles at all.
  Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
    configurable: true,
    get: () => 14,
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

/** The same chat, as a 1:1 pair — the one kind of card where "the session" IS
 *  the conversation and the newest execution session is what it shows. */
const agentEntry = {
  kind: "agent" as const,
  id: AGENT,
  name: "Ponytail.Rel",
  chatSessionId: GROUP,
};

describe("MiniChatCard", () => {
  beforeEach(() => {
    stubLayout();
    useChatStore.setState({ agentStates: {} });
    useChatBlocks.mockReturnValue({});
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

  it("names the drawn session with its LIVE title, not the listed snapshot", () => {
    // The Runtime titles a session after its first exchange, long after
    // `fetchSessions` took the snapshot `agents[id].sessionTitle` holds, and it
    // never re-pushes it. The tab strip and the sidebar row read the live
    // overlay first for exactly this reason; the card read the snapshot alone
    // and sat on the old name while its neighbour showed the new one.
    useAgentStore.setState({
      agents: { [AGENT]: { sessions: [{ session_id: "exec-7", title: "快照标题" }] } },
    } as never);
    useChatStore.setState({
      agentStates: { [AGENT]: { sessionStates: { "exec-7": { title: "实时标题" } } } },
    } as never);
    seed([messageRow(1)]);
    render(<MiniChatCard entry={agentEntry} onOpen={() => {}} />);
    expect(screen.getByTestId("mini-card-session-title").textContent).toBe("实时标题");
  });

  it("names the execution session the card is drawing, not the latest one", () => {
    useAgentStore.setState({
      agents: { [AGENT]: { sessions: [{ session_id: "exec-7", title: "最新的" }] } },
    } as never);
    useChatStore.setState({
      agentStates: {
        [AGENT]: {
          activeSessionId: "exec-9",
          sessionStates: { "exec-9": { title: "九号会话" } },
        },
      },
    } as never);
    seed([messageRow(1)]);
    render(<MiniChatCard entry={agentEntry} onOpen={() => {}} />);
    expect(screen.getByTestId("mini-card-session-title").textContent).toBe("九号会话");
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

  /** One settled round as the block read returns it: a `pending` read is the
   *  only evidence of a live round (D9), so `ok` + a status word is history. */
  function blockEntry(ref: string, status: "ok" | "pending", answer: string, runOutcome: string, card = false): ChatBlockEntry {
    return {
      ref,
      agent_instance_id: AGENT,
      agent_session_id: "exec-7",
      round_id: ref.split("|")[2]!,
      status,
      projection: {
        round_id: ref.split("|")[2]!,
        answer: { body: answer, ts: "t" },
        status: runOutcome,
        terminal: status === "ok",
        ...(card ? { card: { kind: "confirm_continue" } } : {}),
      },
    } as ChatBlockEntry;
  }

  it("sends what you typed through the store's own send action", async () => {
    // The card keeps ONE writer: `sendGroupText` / `sendText` — the same action
    // the fullscreen composer calls, so the claim, the optimistic row and the
    // re-read are the store's business, not a second send path's.
    const sendGroupText = vi
      .spyOn(useChatSessionStore.getState(), "sendGroupText")
      .mockResolvedValue(true);
    seed([messageRow(1)]);
    render(<MiniChatCard entry={entry} onOpen={() => {}} />);
    const input = screen.getByLabelText("chatWorkspace.composerHint");
    fireEvent.change(input, { target: { value: "  发条消息  " } });
    fireEvent.keyDown(input, { key: "Enter" });
    await vi.waitFor(() => expect(sendGroupText).toHaveBeenCalledTimes(1));
    // Trimmed, and the group's default responder takes it: no `@`, no targets.
    expect(sendGroupText).toHaveBeenCalledWith(GROUP, "发条消息", []);
    await vi.waitFor(() => expect((input as HTMLInputElement).value).toBe(""));
    sendGroupText.mockRestore();
  });

  it("continues the session the card is showing, never starts a new one", async () => {
    // A plain message with no address is NEW WORK to the router: a measured card
    // send started a fresh execution session and the card then drew both
    // sessions' answers interleaved. The 1:1 address names the session to
    // continue (ADR-106 D6 level 2).
    const sendText = vi
      .spyOn(useChatSessionStore.getState(), "sendText")
      .mockResolvedValue(true);
    useChatSessionStore.setState({
      byAgent: { [AGENT]: { chatSessionId: GROUP, resolved: true, mode: "chat" } },
    });
    useChatBlocks.mockReturnValue({
      "agent-1|exec-7|r3": blockEntry("agent-1|exec-7|r3", "ok", "答完了", "completed"),
    });
    seed([messageRow(1), roundRow(3, "探索")]);
    render(
      <MiniChatCard
        entry={{ kind: "agent", id: AGENT, name: "Bot", chatSessionId: GROUP }}
        onOpen={() => {}}
      />,
    );
    const input = screen.getByLabelText("chatWorkspace.composerHint");
    fireEvent.change(input, { target: { value: "接着聊" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await vi.waitFor(() => expect(sendText).toHaveBeenCalledTimes(1));
    expect(sendText.mock.calls[0]![5]).toEqual({ targetSession: "exec-7" });
    sendText.mockRestore();
  });

  it("gives the words back when nothing was delivered", async () => {
    // A failed send must not eat the text: the store says `false` and the card
    // puts it back, exactly like the fullscreen composer.
    const sendGroupText = vi
      .spyOn(useChatSessionStore.getState(), "sendGroupText")
      .mockResolvedValue(false);
    seed([messageRow(1)]);
    render(<MiniChatCard entry={entry} onOpen={() => {}} />);
    const input = screen.getByLabelText("chatWorkspace.composerHint");
    fireEvent.change(input, { target: { value: "别丢了我" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await vi.waitFor(() =>
      expect((input as HTMLInputElement).value).toBe("别丢了我"),
    );
    sendGroupText.mockRestore();
  });

  it("draws an origin round's question from the block, because the log has no row for it", () => {
    // Measured on a live session: after an early row the transcript carried 29
    // consecutive ORIGIN rounds (`meta.in_reply_to` empty) and not one
    // `user_message` row — a turn composed in the execution view keeps the
    // human's sentence only in the projection. A card drawn from rows alone
    // therefore showed answers with nobody's questions above them.
    const origin = roundRow(3, "探索");
    origin.meta = { ...origin.meta, in_reply_to: "" };
    useChatBlocks.mockReturnValue({
      "agent-1|exec-7|r3": {
        ...blockEntry("agent-1|exec-7|r3", "ok", "答完了", "completed"),
        projection: {
          round_id: "r3",
          user: { body: "卡片显示得不对", ts: "t" },
          answer: { body: "答完了", ts: "t" },
          status: "completed",
          terminal: true,
        },
      } as ChatBlockEntry,
    });
    seed([origin]);
    render(<MiniChatCard entry={entry} onOpen={() => {}} />);
    const said = Array.from(
      screen.getByTestId("mini-card-body").querySelectorAll(".bg-chat-bubble, .bg-chat-user"),
    ).map((n) => n.textContent);
    expect(said).toEqual(["卡片显示得不对", "答完了"]);
  });

  it("puts a question on the side of WHO ASKED it, not on the side of the row kind", () => {
    // `projection.user.speaker` is written only when a turn was voiced by
    // somebody other than the session's initiator. Absent = the reader asked it
    // (right, own colour); present = that person asked it (left, peer colour).
    // Both mistakes are pinned here: keying "own" on the id alone moved every
    // 1:1 question to the peer's side, keying it on the row kind moved a
    // group's other members to the reader's.
    const origin = roundRow(3, "探索");
    origin.meta = { ...origin.meta, in_reply_to: "" };
    const block = (speaker?: { origin: "human" | "agent"; author: string }) =>
      ({
        "agent-1|exec-7|r3": {
          ...blockEntry("agent-1|exec-7|r3", "ok", "答完了", "completed"),
          projection: {
            round_id: "r3",
            user: { body: "谁问的", ts: "t", ...(speaker ? { speaker } : {}) },
            answer: { body: "答完了", ts: "t" },
            status: "completed",
            terminal: true,
          },
        } as ChatBlockEntry,
      });
    const sideOf = () =>
      Array.from(
        screen.getByTestId("mini-card-body").querySelectorAll(".bg-chat-bubble, .bg-chat-user"),
      ).map((n) => (n.classList.contains("bg-chat-user") ? "own" : "peer"));

    useChatBlocks.mockReturnValue(block());
    seed([origin]);
    const { unmount } = render(<MiniChatCard entry={entry} onOpen={() => {}} />);
    expect(sideOf()).toEqual(["own", "peer"]);
    unmount();

    useChatBlocks.mockReturnValue(
      block({ origin: "human", author: "user-someone-else" }),
    );
    seed([origin]);
    render(<MiniChatCard entry={entry} onOpen={() => {}} />);
    expect(sideOf()).toEqual(["peer", "peer"]);
  });

  it("does not repeat the question of a round that names its row", () => {
    // `in_reply_to` set: the row IS the question and the card already draws it.
    useChatBlocks.mockReturnValue({
      "agent-1|exec-7|r3": {
        ...blockEntry("agent-1|exec-7|r3", "ok", "答完了", "completed"),
        projection: {
          round_id: "r3",
          user: { body: "第 1 条消息，内容用来占位。", ts: "t" },
          answer: { body: "答完了", ts: "t" },
          status: "completed",
          terminal: true,
        },
      } as ChatBlockEntry,
    });
    seed([messageRow(1), roundRow(3, "探索")]);
    render(<MiniChatCard entry={entry} onOpen={() => {}} />);
    const said = Array.from(
      screen.getByTestId("mini-card-body").querySelectorAll(".bg-chat-bubble, .bg-chat-user"),
    ).map((n) => n.textContent);
    expect(said).toEqual(["第 1 条消息，内容用来占位。", "答完了"]);
  });

  it("draws the run's answer and its real outcome, not a rows-only transcript", () => {
    // The bot's words are in the block read, never in a chat row: a card that
    // folded rows alone showed the human's questions and nothing else.
    useChatBlocks.mockReturnValue({
      "agent-1|exec-7|r3": blockEntry(
        "agent-1|exec-7|r3",
        "ok",
        "这是 Agent 的回答",
        "completed",
      ),
    });
    seed([messageRow(1), roundRow(3, "探索")]);
    render(<MiniChatCard entry={entry} onOpen={() => {}} />);
    const body = screen.getByTestId("mini-card-body");
    expect(body.textContent).toContain("这是 Agent 的回答");
    // Newest at the bottom: the answer is the LAST bubble, so it is the one the
    // fit fills first and the clip never takes.
    const bubbles = body.querySelectorAll(".bg-chat-bubble");
    expect(bubbles[bubbles.length - 1]!.textContent).toBe("这是 Agent 的回答");
    expect(screen.getByTestId("mini-card-explore").textContent).toContain(
      "chatView.block.completed",
    );
  });

  it("draws the session's newest answer, once, not one bubble per round", () => {
    // A turn can answer twice with no human row between: a background job
    // finishing wakes the agent for a second round (the async shell notice), and
    // its answer is a round of its own. ONE execution session is ONE card, so
    // the card narrates the session's newest round — the older answer is the
    // drill-down, not a second bubble. (This is the shape that used to flatten
    // a 48-round session into 48 bubbles on the card and one block fullscreen.)
    useChatBlocks.mockReturnValue({
      "agent-1|exec-7|r2": blockEntry("agent-1|exec-7|r2", "ok", "第一次答", "completed"),
      "agent-1|exec-7|r3": blockEntry("agent-1|exec-7|r3", "ok", "第二次答", "completed"),
    });
    seed([messageRow(1), roundRow(2, "旧"), roundRow(3, "新")]);
    render(<MiniChatCard entry={entry} onOpen={() => {}} />);
    const said = Array.from(
      screen.getByTestId("mini-card-body").querySelectorAll(".bg-chat-bubble, .bg-chat-user"),
    ).map((n) => n.textContent);
    expect(said).toEqual(["第 1 条消息，内容用来占位。", "第二次答"]);
  });

  it("draws its chat's conversation; execution-session edges do not split it", () => {
    // Two rounds, two execution sessions, ONE conversation. The card briefly
    // scoped itself to a single execution session: first that made it disagree
    // with the fullscreen's foreground, then — following the foreground — it
    // went blank, because an execution session's read_messages log is not in the
    // chat window at all. The chat window is the conversation; draw it whole.
    useChatBlocks.mockReturnValue({
      "agent-1|exec-7|r2": blockEntry("agent-1|exec-7|r2", "ok", "第一轮的回答", "completed"),
      "agent-1|exec-8|r4": blockEntry("agent-1|exec-8|r4", "ok", "第二轮的回答", "completed"),
    });
    seed([
      messageRow(1),
      roundRow(2, "旧", "exec-7", "m1"),
      messageRow(3),
      roundRow(4, "新", "exec-8", "m3"),
    ]);
    render(<MiniChatCard entry={agentEntry} onOpen={() => {}} />);
    const said = Array.from(
      screen.getByTestId("mini-card-body").querySelectorAll(".bg-chat-bubble, .bg-chat-user"),
    ).map((n) => n.textContent);
    expect(said).toEqual([
      "第 1 条消息，内容用来占位。",
      "第一轮的回答",
      "第 3 条消息，内容用来占位。",
      "第二轮的回答",
    ]);
  });

  it("draws the GROUP's conversation, not one member's execution session", () => {
    // A group's log is the conversation: several members answer in it, each in
    // an execution session of its own. Narrowing it to the newest session put a
    // single bot's rounds under the group's name — which reads as "the group
    // card is showing my bot".
    useChatBlocks.mockReturnValue({
      "agent-1|exec-7|r2": blockEntry("agent-1|exec-7|r2", "ok", "A 的回答", "completed"),
      "agent-1|exec-8|r4": blockEntry("agent-1|exec-8|r4", "ok", "B 的回答", "completed"),
    });
    seed([
      messageRow(1),
      roundRow(2, "旧", "exec-7", "m1"),
      messageRow(3),
      roundRow(4, "新", "exec-8", "m3"),
    ]);
    render(<MiniChatCard entry={entry} onOpen={() => {}} />);
    const said = Array.from(
      screen.getByTestId("mini-card-body").querySelectorAll(".bg-chat-bubble, .bg-chat-user"),
    ).map((n) => n.textContent);
    expect(said).toEqual([
      "第 1 条消息，内容用来占位。",
      "A 的回答",
      "第 3 条消息，内容用来占位。",
      "B 的回答",
    ]);
  });

  it("says the run finished even when the read cannot name how", () => {
    // `unknown` is the runtime's honest label for a rebuilt round: the round is
    // over, only the outcome word is missing. The card must still report that,
    // not print "Outcome unknown" under every reply and not fall silent.
    useChatBlocks.mockReturnValue({
      "agent-1|exec-7|r3": blockEntry("agent-1|exec-7|r3", "ok", "答完了", "unknown"),
    });
    seed([messageRow(1), roundRow(3, "探索")]);
    render(<MiniChatCard entry={entry} onOpen={() => {}} />);
    const explore = screen.getByTestId("mini-card-explore");
    expect(explore.textContent).toBe("chatWorkspace.explored · 探索");
    expect(explore.querySelector("svg.animate-spin")).toBeNull();
  });

  it("says the session is idle when the round read never landed", () => {
    // The read can be missing for a round the host has not picked up yet; the
    // session's own state is still true, and it is what the reader asked for.
    useChatStore.setState({
      agentStates: {
        [AGENT]: { sessionStates: { "exec-7": { sessionStatus: { status: "idle" } } } },
      } as never,
    });
    seed([messageRow(1), roundRow(3, "探索")]);
    render(<MiniChatCard entry={agentEntry} onOpen={() => {}} />);
    expect(screen.getByTestId("mini-card-explore").textContent).toBe(
      "chatWorkspace.idle · 探索",
    );
  });

  it("claims nothing when there is neither a read nor a session state", () => {
    // No block read at all: whether the run is over is unknown, so the card says
    // nothing rather than guessing a state.
    seed([messageRow(1), roundRow(3, "")]);
    render(<MiniChatCard entry={entry} onOpen={() => {}} />);
    expect(screen.queryByTestId("mini-card-explore")).toBeNull();
  });

  it("names the run's outcome when only an older round of it resolved", () => {
    // The host answers for finished rounds; the round just written has no answer
    // yet. One card said "Done" and its neighbour said nothing for exactly this
    // reason — the line must read the newest round that DID resolve, which is
    // why a collapsed card reads a tail of rounds and not only the newest one.
    useChatBlocks.mockReturnValue({
      "agent-1|exec-7|r2": blockEntry("agent-1|exec-7|r2", "ok", "上一轮的答", "completed"),
    });
    seed([messageRow(1), roundRow(2, "旧"), messageRow(3), roundRow(4, "新")]);
    render(<MiniChatCard entry={entry} onOpen={() => {}} />);
    expect(screen.getByTestId("mini-card-explore").textContent).toBe(
      "chatView.block.completed · 新",
    );
  });

  it("says a job is still running instead of the finished round's word", () => {
    // ADR-126: soft-yielded shell jobs outlive the turn. The round read says
    // completed, but the command is still going — the fullscreen prints its
    // Pending jobs strip under exactly the same reply, so the card may not
    // report "done" over work that is not done.
    useChatBlocks.mockReturnValue({
      "agent-1|exec-7|r3": blockEntry("agent-1|exec-7|r3", "ok", "答完了", "completed"),
    });
    useChatStore.setState({
      agentStates: {
        [AGENT]: {
          sessionStates: {
            "exec-7": {
              sessionStatus: { status: "idle" },
              backgroundShellJobs: [{ job_id: "sh-279", command: "cargo test" }],
            },
          },
        },
      },
    } as never);
    seed([messageRow(1), roundRow(3, "探索")]);
    // A PAIR card: the execution session whose jobs these are is the card's own
    // agent. A group card must not report it (see the next test).
    render(<MiniChatCard entry={agentEntry} onOpen={() => {}} />);
    const explore = screen.getByTestId("mini-card-explore");
    expect(explore.textContent).toBe("pendingJobs.title · 探索");
    expect(explore.querySelector("svg.animate-spin")).not.toBeNull();
  });

  it("moves the FOREGROUND on a pick and stays in the grid", () => {
    // The card draws whichever session is in front (a Chat's window, or an
    // execution session's own log through `useExecConversation`), so a pick is
    // the fullscreen's own activation path — `openSession` — and NOT a
    // navigation. Drawing a card-local pick was the state that changed nothing
    // on screen and was gone after the next remount; leaving the grid was the
    // fix that turned a session switch into a jump.
    seed([messageRow(1), roundRow(3, "探索")]);
    const openSession = vi.fn(async () => {});
    useChatStore.setState({ openSession });
    const onOpen = vi.fn();
    render(<MiniChatCard entry={agentEntry} onOpen={onOpen} />);
    fireEvent.click(screen.getByLabelText("chatWorkspace.switchSession"));
    fireEvent.click(screen.getByTestId("pick-session"));
    expect(openSession).toHaveBeenCalledWith(AGENT, "exec-9");
    expect(onOpen).not.toHaveBeenCalled();
  });

  it("never reports another session's live status on a group card", () => {
    // The group's newest round belongs to ONE member's execution session, so
    // "Running command" / "Pending jobs" there is that bot's own state — it was
    // showing up on project chats that were running nothing.
    useChatBlocks.mockReturnValue({
      "agent-1|exec-7|r3": blockEntry("agent-1|exec-7|r3", "ok", "答完了", "completed"),
    });
    useChatStore.setState({
      agentStates: {
        [AGENT]: {
          sessionStates: {
            "exec-7": {
              sessionStatus: { status: "tool_executing" },
              backgroundShellJobs: [{ job_id: "sh-279", command: "cargo test" }],
            },
          },
        },
      },
    } as never);
    seed([messageRow(1), roundRow(3, "探索")]);
    render(<MiniChatCard entry={entry} onOpen={() => {}} />);
    const explore = screen.getByTestId("mini-card-explore");
    expect(explore.textContent).toBe("chatView.block.completed · 探索");
    expect(explore.querySelector("svg.animate-spin")).toBeNull();
  });

  it("says the run is waiting for the human when it is parked on a card", () => {
    useChatBlocks.mockReturnValue({
      "agent-1|exec-7|r3": blockEntry(
        "agent-1|exec-7|r3",
        "pending",
        "",
        "in_progress",
        true,
      ),
    });
    seed([messageRow(1), roundRow(3, "探索")]);
    render(<MiniChatCard entry={entry} onOpen={() => {}} />);
    // Parked is not running: the card must not spin over a round that is
    // waiting for an answer.
    const explore = screen.getByTestId("mini-card-explore");
    expect(explore.textContent).toContain("chatView.notice.waiting");
    expect(explore.querySelector("svg.animate-spin")).toBeNull();
  });

  it("wears the accent lamp and frame while the session is working", () => {
    // Running vs idle was grey-on-grey at 10px — invisible across the grid.
    // The status line carries the accent tone and the card frame answers it,
    // so either distance tells the state apart.
    useChatStore.setState({
      agentStates: {
        [AGENT]: {
          sessionStates: { "exec-7": { sessionStatus: { status: "tool_executing" } } },
        },
      },
    } as never);
    seed([messageRow(1), roundRow(3, "探索")]);
    render(<MiniChatCard entry={agentEntry} onOpen={() => {}} />);
    expect(screen.getByTestId("mini-card-explore").className).toContain(
      "text-[var(--color-accent)]",
    );
    expect(screen.getByTestId("mini-chat-card").className).toContain(
      "border-[var(--color-accent)]/50",
    );
  });

  it("rests lamp and frame in grey when the session is idle", () => {
    useChatStore.setState({
      agentStates: {
        [AGENT]: { sessionStates: { "exec-7": { sessionStatus: { status: "idle" } } } },
      },
    } as never);
    seed([messageRow(1), roundRow(3, "探索")]);
    render(<MiniChatCard entry={agentEntry} onOpen={() => {}} />);
    expect(screen.getByTestId("mini-card-explore").className).toContain(
      "text-text-tertiary",
    );
    const card = screen.getByTestId("mini-chat-card");
    expect(card.className).toContain("border-border-divider");
    expect(card.className).not.toContain("border-[var(--color-accent)]");
  });

  it("reads the live status by the card's own agent when the round carries no instance stamp", () => {
    // The pair's agent is the entry — the round row's `agent_instance_id` was
    // a second, lazier address for the same fact, and it died on rows that
    // never stamp it (a session started from the execution surface, a round
    // not yet stamped): the card read "Explored" while its exec steps streamed.
    const row = roundRow(3, "探索");
    const unstamped: typeof row = {
      ...row,
      meta: { ...row.meta, agent_instance_id: undefined },
    };
    useChatStore.setState({
      agentStates: {
        [AGENT]: {
          sessionStates: { "exec-7": { sessionStatus: { status: "tool_executing" } } },
        },
      },
    } as never);
    seed([messageRow(1), unstamped]);
    render(<MiniChatCard entry={agentEntry} onOpen={() => {}} />);
    expect(screen.getByTestId("mini-card-explore").className).toContain(
      "text-[var(--color-accent)]",
    );
    expect(screen.getByTestId("mini-chat-card").className).toContain(
      "border-[var(--color-accent)]/50",
    );
  });

  it("keeps the lamp on an exec tab whose body already carries the previous answer", () => {
    // The folded run bubble narrates the PREVIOUS round; gating the exec-tab
    // line on `runSaid` silenced a working card — accent frame, no word.
    useChatSessionStore.setState((s) => ({
      byAgent: {
        ...s.byAgent,
        [AGENT]: {
          ...(s.byAgent as Record<string, object>)[AGENT],
          chatSessionId: GROUP,
          mode: "exec",
          resolved: true,
        },
      },
    }));
    useChatStore.setState({
      agentStates: {
        [AGENT]: {
          activeSessionId: "exec-7",
          sessionStates: {
            "exec-7": {
              sessionStatus: { status: "tool_executing" },
              messages: [
                { type: "thought", content: "先看下现状" },
                { type: "tool_call", name: "bash" },
              ],
            },
          },
        },
      },
    } as never);
    useChatBlocks.mockReturnValue({
      "agent-1|exec-7|r3": blockEntry("agent-1|exec-7|r3", "ok", "上一轮的答案", "completed"),
    });
    seed([messageRow(1), roundRow(3, "探索")]);
    render(<MiniChatCard entry={agentEntry} onOpen={() => {}} />);
    const explore = screen.getByTestId("mini-card-explore");
    expect(explore.textContent).toContain("exploreBlock.exploring");
    expect(explore.className).toContain("text-[var(--color-accent)]");
    expect(explore.querySelector("svg.animate-spin")).not.toBeNull();
  });

  it("tints the waiting lamp in the warning tone without spinning", () => {
    // Parked waits for the HUMAN: the lamp says waiting (warning), not
    // running (accent spinner) and not resting (grey check).
    useChatBlocks.mockReturnValue({
      "agent-1|exec-7|r3": blockEntry(
        "agent-1|exec-7|r3",
        "pending",
        "",
        "in_progress",
        true,
      ),
    });
    seed([messageRow(1), roundRow(3, "探索")]);
    render(<MiniChatCard entry={entry} onOpen={() => {}} />);
    const explore = screen.getByTestId("mini-card-explore");
    expect(explore.className).toContain("text-warning");
    expect(explore.querySelector("svg.animate-spin")).toBeNull();
  });
});