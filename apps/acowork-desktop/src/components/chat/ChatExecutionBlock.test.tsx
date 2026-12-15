// @vitest-environment jsdom
/**
 * ChatExecutionBlock — the chat-side rendering of ONE execution session's rounds
 * as one collapsible block (ADR-106 D3/D4/D8/D9/D10/D13; the presentation
 * contract in design 27 §5.5).
 *
 * Why this file exists — the failure modes the block must not reintroduce:
 *   1. inventing liveness — drawing "still running" from anything other than a
 *      `pending` block read. `session_state` refines what the header says; it
 *      never substitutes for the read (D9), and a dead node must not look busy;
 *   2. answering through the chat — the decision must post to the EXECUTION
 *      session's own write entry, where the owner check already runs (D8);
 *   3. one card per reference row — a session's rounds are one object, so the
 *      block is the unit of the transcript, not the row (D3/D4);
 *   4. inventing chrome the surfaces do not have — the block is `ExploreBlock`'s
 *      grammar (pill header, `border-l-2` list, row + two panels), and the two
 *      panels wear the transcript's own bubble colours: the highlight wash is
 *      the human's line, the agent bubble fill is the answer, and the highlight
 *      paints no border and no title.
 *
 * The block store is mocked at its read hook: these tests are about what an
 * entry implies for the UI and for the call that closes the round, not about
 * batching (pinned in chatBlockStore's own tests).
 */
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi, beforeEach } from "vitest";
import { ChatExecutionBlock } from "./ChatExecutionBlock";
import { AVATAR_CSS } from "../../lib/ui-styles";

import type { ChatBlockEntry } from "../../lib/chatBlocks";
import type { ChatMessageRow } from "../../stores/chatSessionStore";
import type { RoundItem, RunBlock } from "../../lib/chatTranscript";
// The gutter spacer carries the shared avatar token as an inline width, so the
// selector follows the token instead of pinning a class no one would update.
const GUTTER_SEL = `[style*="width: ${AVATAR_CSS}"]`;

const reload = vi.fn();
const useChatBlocks = vi.fn();
const resolveQuestion = vi.fn();
// Hoisted: the mock factories run before the module body, and the session_state
// test has to swap what the chat store selector is handed.
const store = vi.hoisted(() => ({ chat: { agentStates: {} } as any }));

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
vi.mock("../../stores/chatBlockStore", () => ({
  useChatBlocks: (...args: unknown[]) => useChatBlocks(...args),
  useChatBlockStore: (selector: (s: { reload: typeof reload }) => unknown) =>
    selector({ reload }),
}));
vi.mock("../../stores/chatStore", () => ({
  useChatStore: Object.assign(
    (selector: (state: unknown) => unknown) => selector(store.chat),
    { getState: () => ({ resolveQuestion }) },
  ),
}));
// Markdown rendering is ChatMarkdown's own job; here the component is a slot
// marker so the assertion is "this text went through the renderer".
vi.mock("./ChatMarkdown", () => ({
  ChatMarkdown: ({ content }: { content: string }) => (
    <div data-testid="md">{content}</div>
  ),
}));
vi.mock("../../lib/session-control", () => ({
  sendApproval: vi.fn(async () => {}),
  sendAnswer: vi.fn(async () => {}),
}));

import { sendAnswer, sendApproval } from "../../lib/session-control";
import { useChatSessionStore } from "../../stores/chatSessionStore";

const REF1 = "ag|s1|r1";
const REF2 = "ag|s1|r2";

function roundRow(
  seq: number,
  roundId: string,
  taskId?: string,
): ChatMessageRow {
  return {
    seq,
    ts: seq,
    from: "ag",
    kind: "execution_round",
    body: "",
    to: "u",
    meta: {
      message_id: `round:ag|s1|${roundId}`,
      agent_instance_id: "ag",
      agent_session_id: "s1",
      round_id: roundId,
      ...(taskId ? { task_id: taskId } : {}),
    },
  };
}

function triggerRow(seq: number, body: string): ChatMessageRow {
  return {
    seq,
    ts: seq,
    from: "u",
    kind: "user_message",
    body,
    to: "ag",
    meta: { message_id: `u${seq}` },
  };
}

function roundOf(roundId: string, seq: number): RoundItem {
  return {
    ref: `ag|s1|${roundId}`,
    roundRow: roundRow(seq, roundId),
    showUserLine: true,
  };
}

function blockOf(rounds: RoundItem[]): RunBlock {
  return {
    kind: "run",
    instanceId: "ag",
    execSessionId: "s1",
    rounds,
    anchorRow: rounds[rounds.length - 1]!.roundRow,
  };
}

function entryOf(over: Partial<ChatBlockEntry>): ChatBlockEntry {
  return {
    ref: REF1,
    agent_instance_id: "ag",
    agent_session_id: "s1",
    round_id: "r1",
    status: "ok",
    projection: {
      round_id: "r1",
      terminal: true,
      status: "completed",
      answer: null,
      card: null,
    },
    ...over,
  };
}

/**
 * Entries by ref; a ref absent from the map is the loading hole.
 *
 * The component starts FOLDED — the block and its rounds both (that contract is
 * pinned on its own below, see "starts folded"). Almost every case here is about
 * what is INSIDE the fold, so the helper performs the reader's own two clicks:
 * open the block, then its newest round. `{ folded: true }` keeps it shut for
 * the cases that are about the closed state itself.
 */
function renderBlock(
  entries: Record<string, ChatBlockEntry | undefined>,
  props: Partial<React.ComponentProps<typeof ChatExecutionBlock>> = {},
  block: RunBlock = blockOf([roundOf("r1", 3)]),
  opts: { folded?: boolean } = {},
) {
  useChatBlocks.mockReturnValue(entries);
  const view = render(
    <ChatExecutionBlock block={block} chatSessionId="c1" {...props} />,
  );
  if (!opts.folded) {
    // Only when it is still shut: an unanswered card opens the block (and its
    // round) on its own, and a click would fold the thing under test away.
    const header = document.querySelector("[data-run-header]");
    if (header?.getAttribute("aria-expanded") === "false") {
      fireEvent.click(header);
    }
    const roundToggles = screen.queryAllByLabelText("chatView.block.toggleRound");
    const newestRound = roundToggles[roundToggles.length - 1];
    if (newestRound?.getAttribute("aria-expanded") === "false") {
      fireEvent.click(newestRound);
    }
  }
  return view;
}

/** The collapse header's own copy. The count and the state sit in one span with
 *  the parentheses as separate text nodes (`ExploreBlock`'s shape), so the
 *  assertion reads the header element, not a whole-text match. */
function headerText(container: HTMLElement): string {
  return container.querySelector("[data-run-header]")?.textContent ?? "";
}

describe("ChatExecutionBlock", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    store.chat = { agentStates: {} };
  });

  it("one execution session is one block: its rounds are rows under one header", () => {
    const r1 = entryOf({
      status: "ok",
      projection: { round_id: "r1", terminal: true, status: "completed", answer: { body: "first", ts: "1" } },
    });
    const r2 = entryOf({
      ref: REF2,
      round_id: "r2",
      status: "ok",
      projection: { round_id: "r2", terminal: true, status: "completed", answer: { body: "second", ts: "2" } },
    });
    const { container } = renderBlock(
      { [REF1]: r1, [REF2]: r2 },
      {},
      blockOf([roundOf("r1", 2), roundOf("r2", 4)]),
    );
    // One collapse header for the session, not one per reference row.
    expect(document.querySelectorAll("[data-run-header]")).toHaveLength(1);
    expect(headerText(container)).toContain("chatView.block.roundCount");
    expect(screen.getAllByText("chatView.block.roundN")).toHaveLength(2);
  });

  /**
   * Design decision (the chat's grammar, not the execution surface's): a Chat
   * shows what the agent SAID; the rounds are the work behind it. So the block
   * and its rounds both start folded, and the run's latest answer is drawn
   * outside the fold as an ordinary assistant bubble — that is what makes the
   * surface read as a conversation while the detail stays one click away.
   */
  it("starts folded, and still shows the run's latest answer outside the fold", () => {
    const { container } = renderBlock(
      {
        [REF1]: entryOf({
          projection: {
            round_id: "r1",
            terminal: true,
            status: "completed",
            answer: { body: "done", ts: "1" },
          },
        }),
      },
      {},
      blockOf([roundOf("r1", 3)]),
      { folded: true },
    );
    expect(
      container.querySelector("[data-run-header]")?.getAttribute("aria-expanded"),
    ).toBe("false");
    // A real fold: no round row is painted at all...
    expect(screen.queryAllByLabelText("chatView.block.toggleRound")).toHaveLength(0);
    // ...and the answer is on screen anyway, in the transcript's own bubble.
    const answer = container.querySelector("[data-run-answer]") as HTMLElement;
    expect(answer.textContent).toBe("done");
    expect(answer.className).toContain("bg-chat-bubble");
  });

  it("a round's pair stays folded until the reader opens the row", () => {
    const round = { ...roundOf("r1", 3), triggerRow: triggerRow(2, "go") };
    const { container } = renderBlock(
      {
        [REF1]: entryOf({
          projection: {
            round_id: "r1",
            terminal: true,
            status: "completed",
            answer: { body: "done", ts: "1" },
          },
        }),
      },
      {},
      blockOf([round]),
      { folded: true },
    );
    fireEvent.click(container.querySelector("[data-run-header]")!);
    const toggle = screen.getByLabelText("chatView.block.toggleRound");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    // One line until asked: the question panel its seq addresses is not painted.
    expect(container.querySelector('pre[data-seq="2"]')).toBeNull();
    fireEvent.click(toggle);
    expect(container.querySelector('pre[data-seq="2"]')).not.toBeNull();
  });

  it("the outside bubble speaks the newest round that HAS answered", () => {
    // A round still working has not said anything yet, so the run's latest
    // utterance is the newest round with an answer — the agent's last words stay
    // on screen instead of the bubble blanking out for the length of a run.
    const { container } = renderBlock(
      {
        [REF1]: entryOf({
          projection: {
            round_id: "r1",
            terminal: true,
            status: "completed",
            answer: { body: "first", ts: "1" },
          },
        }),
        [REF2]: entryOf({
          ref: REF2,
          round_id: "r2",
          status: "pending",
          projection: {
            round_id: "r2",
            terminal: false,
            status: "in_progress",
            answer: null,
          },
        }),
      },
      {},
      blockOf([roundOf("r1", 2), roundOf("r2", 4)]),
      { folded: true },
    );
    expect(container.querySelector("[data-run-answer]")?.textContent).toBe("first");
  });

  it("paints no outside bubble for a run that has not answered", () => {
    const { container } = renderBlock(
      { [REF1]: entryOf({}) },
      {},
      blockOf([roundOf("r1", 3)]),
      { folded: true },
    );
    // An empty bubble would be an invented message; the header already says what
    // the run is doing.
    expect(container.querySelector("[data-run-answer]")).toBeNull();
  });

  it("an unanswered card is the one thing that opens the block on its own (D8)", () => {
    // The fold is the default, not a promise: a question waiting on the human
    // must be answerable from where it is drawn.
    const { container } = renderBlock(
      {
        [REF1]: entryOf({
          status: "pending",
          projection: {
            round_id: "r1",
            terminal: false,
            status: "waiting",
            card: { kind: "approval", request_id: "a1", prompt: "Approve?" },
          },
        }),
      },
      {},
      blockOf([roundOf("r1", 3)]),
      { folded: true },
    );
    expect(
      container.querySelector("[data-run-header]")?.getAttribute("aria-expanded"),
    ).toBe("true");
    // The approval buttons are on screen, so the question is answerable from
    // where it is drawn.
    expect(screen.getByText("chatView.cardApprove")).toBeTruthy();
  });

  it("a folded round renders its own question line, addressable by its seq", () => {
    const round = { ...roundOf("r1", 3), triggerRow: triggerRow(1, "修复分页不满屏") };
    const { container } = renderBlock(
      { [REF1]: entryOf({}) },
      {},
      blockOf([round]),
    );
    // The row's summary line and the opened question panel carry the same
    // sentence, so the assertion is on the panel the seq addresses: a locate on
    // the question row lands on text that is really there.
    const question = container.querySelector('[data-seq="1"]');
    expect(question?.textContent).toContain("修复分页不满屏");
    // ...and the reference row the round itself is stays addressable too.
    expect(container.querySelector('[data-seq="3"]')).toBeTruthy();
  });

  /** ADR-106 presentation-contract amendment: the opener round's sentence is
   *  already on the transcript as its own bubble, so the block repeats neither
   *  the panel nor the raw text — its line leads with the reference row's brief. */
  it("an opener round leads with the brief and renders no question panel", () => {
    const base = roundRow(3, "r1");
    const opener: RoundItem = {
      ref: REF1,
      roundRow: {
        ...base,
        meta: { ...base.meta, opened_new: true, round_name: "Fix the pagination bug" },
      },
      triggerRow: triggerRow(1, "修复分页不满屏"),
      showUserLine: false,
      questionOnTranscript: true,
    };
    const { container } = renderBlock(
      {
        [REF1]: entryOf({
          projection: {
            round_id: "r1",
            terminal: true,
            status: "completed",
            user: { body: "Fix the pagination bug\n\n[user message]\n修复分页不满屏", ts: "1", attachments: [] },
            answer: { body: "done", ts: "2" },
            card: null,
          },
        }),
      },
      {},
      blockOf([opener]),
    );
    // The row's summary is the brief — what the session actually received.
    const row = container.querySelector('[data-seq="3"]');
    expect(row?.textContent).toContain("Fix the pagination bug");
    // The raw sentence is not painted a second time inside the block: no
    // question panel carries the trigger's seq (that row stands on its own).
    expect(container.querySelector('pre[data-seq="1"]')).toBeNull();
  });

  /** The round-name key was renamed off `assignment_brief` (the envelope's
   *  HIGH-TRUST PM-playbook field). Transcripts recorded before the rename
   *  carry the old spelling, and their block line must still be named. */
  it("names a round from the legacy key on a row written before the rename", () => {
    const base = roundRow(3, "r1");
    const opener: RoundItem = {
      ref: REF1,
      roundRow: {
        ...base,
        meta: { ...base.meta, opened_new: true, assignment_brief: "Fix the pagination bug" },
      },
      triggerRow: triggerRow(1, "修复分页不满屏"),
      showUserLine: false,
      questionOnTranscript: true,
    };
    const { container } = renderBlock(
      { [REF1]: entryOf({ projection: undefined }) },
      {},
      blockOf([opener]),
    );
    expect(container.querySelector('[data-seq="3"]')?.textContent).toContain(
      "Fix the pagination bug",
    );
  });

  /** ADR-106 D13 + design 27 §5.4.2: the reference row's `round_name` names
   *  a round's LINE, never the block's title — a row written before the Runtime
   *  guarded that field carries the PM wake-up playbook, and a header that fell
   *  back to it would print the claim/submit instructions as the task's name.
   *  With no human text to be named by, the block says it has no name and keeps
   *  the task coordinate instead of borrowing the playbook. */
  it("never names the block after the reference row's brief", () => {
    const base = roundRow(3, "r1", "t-1");
    const opener: RoundItem = {
      ref: REF1,
      roundRow: {
        ...base,
        meta: {
          ...base.meta,
          opened_new: true,
          round_name:
            'You are being woken to execute PM task "t-1". Follow this workflow exactly:\n1. Claim it first',
        },
      },
      showUserLine: false,
      questionOnTranscript: true,
    };
    const { container } = renderBlock(
      { [REF1]: entryOf({}) },
      {},
      blockOf([opener]),
    );
    expect(headerText(container)).not.toContain("being woken to execute");
    expect(headerText(container)).toContain("chatView.block.unnamedRun");
    // The task coordinate still says which piece of work this is (D13's chip).
    expect(container.textContent).toContain("t-1");
  });

  it("states 'in progress' only on positive evidence: a pending read", () => {
    renderBlock({
      [REF1]: entryOf({
        status: "pending",
        projection: { round_id: "r1", terminal: false, status: "in_progress" },
      }),
    });
    expect(screen.getAllByText("chatView.block.inProgress").length).toBeGreaterThan(0);
    expect(document.querySelector(".animate-spin")).toBeTruthy();
  });

  /** Working vs idle must be readable at a glance (user report 2026-11-19):
   *  the bare 3px spinner beside gray text did not survive a glance at a list
   *  of blocks. A run with positive evidence it is going wears its count +
   *  state as a filled capsule — accent BACKGROUND, white text, the one
   *  accent usage the design language sanctions (`chatCardChrome.test.tsx`);
   *  an idle run wears nothing. The shape is the status signal now. */
  /** The header must stay ONE line tall, however narrow the chat pane gets.
   *  A flex item without `min-w-0` cannot shrink below its min-content width,
   *  so the state words wrapped onto two or three lines and the card grew
   *  TALLER as the window got NARROWER (user report: the execution card blew
   *  up its height). The text must shorten with an ellipsis instead. */
  it("the header stays one line: the state text truncates instead of wrapping", () => {
    const { container: idle } = renderBlock({
      [REF1]: entryOf({
        status: "ok",
        projection: { round_id: "r1", terminal: true, status: "completed", answer: { body: "a", ts: "1" } },
      }),
    });
    const state = idle.querySelector("[data-testid='exec-block-state']") as HTMLElement;
    expect(state).toBeTruthy();
    // `min-w-0` lets the flex item shrink past its content; `truncate` is what
    // turns that shrink into an ellipsis on ONE line.
    expect(state.className).toContain("min-w-0");
    expect(state.className).toContain("truncate");

    // The working capsule is the same story in a filled pill: its own text is
    // the part that has to give way.
    const { container: working } = renderBlock({
      [REF1]: entryOf({
        status: "pending",
        projection: { round_id: "r1", terminal: false, status: "in_progress" },
      }),
    });
    const pill = working.querySelector("[data-testid='exec-block-working-capsule']") as HTMLElement;
    expect(pill.className).toContain("min-w-0");
    expect(pill.querySelector(".truncate")).toBeTruthy();
  });

  it("a working run wears an accent capsule; an idle run does not", () => {
    const { container: working } = renderBlock({
      [REF1]: entryOf({
        status: "pending",
        projection: { round_id: "r1", terminal: false, status: "in_progress" },
      }),
    });
    const pill = working.querySelector("[data-testid='exec-block-working-capsule']");
    expect(pill).toBeTruthy();
    // The fill is the sanctioned accent surface with white text — never an
    // accent border or an accent label.
    expect(pill!.className).toContain("bg-accent-strong");
    expect(pill!.className).toContain("text-white");
    expect(pill!.className).not.toMatch(/border-\[var\(--color-accent\)\]/);
    // The spinner lives INSIDE the capsule: one object says "working", not a
    // word and a stray glyph.
    expect(pill!.querySelector(".animate-spin")).toBeTruthy();
    // The capsule carries the same copy the bare span used to: count and word.
    expect(pill!.textContent).toContain("chatView.block.roundCount");
    expect(pill!.textContent).toContain("chatView.block.inProgress");

    // Idle: a settled run paints no capsule at all.
    const { container: idle } = renderBlock({
      [REF1]: entryOf({
        status: "ok",
        projection: { round_id: "r1", terminal: true, status: "completed", answer: { body: "a", ts: "1" } },
      }),
    });
    expect(idle.querySelector("[data-testid='exec-block-working-capsule']")).toBeNull();
    expect(headerText(idle)).toContain("chatView.block.roundCount");
    expect(headerText(idle)).toContain("chatView.block.completed");
  });

  it("an unreachable read is an outage with a retry, never a run in flight (D9)", () => {
    renderBlock({
      [REF1]: entryOf({ status: "unreachable", projection: undefined, detail: "connection refused" }),
    });
    expect(screen.getByText("chatView.block.unreachable")).toBeTruthy();
    expect(document.querySelector(".animate-spin")).toBeNull();
    expect(screen.queryByText("chatView.block.inProgress")).toBeNull();
    fireEvent.click(screen.getByText("chatView.block.retry"));
    expect(reload).toHaveBeenCalledWith("c1", [REF1]);
  });

  it("an explicit hole stays explicit (not_found)", () => {
    renderBlock({ [REF1]: entryOf({ status: "not_found", projection: undefined }) });
    expect(screen.getByText("chatView.block.notFound")).toBeTruthy();
  });

  it("a round whose read has not landed says it is loading, without inventing content", () => {
    renderBlock({});
    expect(screen.getByText("chatView.block.loading")).toBeTruthy();
    expect(screen.queryByTestId("md")).toBeNull();
  });

  it("the answer renders as markdown, with the author and the task coordinate in the header", () => {
    const round = {
      ...roundOf("r1", 3),
      roundRow: roundRow(3, "r1", "t-083ae242"),
      triggerRow: triggerRow(2, "go"),
    };
    const { container } = renderBlock(
      {
        [REF1]: entryOf({
          projection: {
            round_id: "r1",
            terminal: true,
            status: "completed",
            answer: { body: "done", ts: "1" },
          },
        }),
      },
      { authorName: "Ada", showHeader: true },
      blockOf([round]),
    );
    // The answer PANEL of the round is what goes through the Markdown renderer.
    // (The run's latest answer is also drawn outside the fold as the transcript
    // bubble — pinned below — so the query is scoped to the round's own row.)
    const panel = container.querySelector('[data-seq="3"] [data-testid="md"]');
    expect(panel?.textContent).toBe("done");
    expect(screen.getByText("Ada")).toBeTruthy();
    expect(headerText(container)).toContain("chatView.block.completed");
    // D13: the task rides the round, and the header is where it is stated.
    expect(screen.getByText("t-083ae242")).toBeTruthy();
  });

  it("a pending approval is answered against the execution session, then cleared locally (D8)", async () => {
    renderBlock({
      [REF1]: entryOf({
        status: "pending",
        projection: {
          round_id: "r1",
          terminal: false,
          status: "waiting",
          card: { kind: "approval", request_id: "a1", prompt: "Approve `bash`?" },
        },
      }),
    });
    // The card prompt is model output, so it renders as markdown like every
    // other chat surface.
    expect(screen.getByTestId("md").textContent).toBe("Approve `bash`?");
    fireEvent.click(screen.getByText("chatView.cardApprove"));
    await waitFor(() =>
      expect(sendApproval).toHaveBeenCalledWith("ag", "s1", {
        request_id: "a1",
        approved: true,
      }),
    );
    expect(resolveQuestion).toHaveBeenCalledWith("ag", "a1", "s1");
  });

  it("an ask_question takes the picked label through the execution write entry", async () => {
    renderBlock({
      [REF1]: entryOf({
        status: "pending",
        projection: {
          round_id: "r1",
          terminal: false,
          status: "waiting",
          card: { kind: "ask_question", request_id: "q1", prompt: "Pick one", options: ["A", "B"] },
        },
      }),
    });
    // The execution card's own interaction: pick a row, then submit. Nothing
    // is sent until the submit, so a stray click on a sentence-shaped option
    // cannot answer for the human.
    fireEvent.click(screen.getByText("A"));
    fireEvent.click(screen.getByText("askQuestionCard.submit"));
    await waitFor(() =>
      expect(sendAnswer).toHaveBeenCalledWith("ag", "s1", {
        request_id: "q1",
        answer: "A",
      }),
    );
  });

  /** Regression (2026-11-06): the projected card outlived its question.
   *
   * A round that timed out (or was closed by a crash repair) used to keep its
   * `ask_question` into the terminal record, so the block painted a card whose
   * request id no longer existed: the click answered `202`, the loop dropped it,
   * and the card stayed until a newer row covered it. The card must be gone the
   * moment the round is not answerable, and the answer must force a re-read
   * instead of trusting the click's own status.
   */
  it("a round that can no longer take an answer wears no card", () => {
    renderBlock({
      [REF1]: entryOf({
        status: "ok",
        projection: {
          round_id: "r1",
          terminal: true,
          status: "interrupted",
          card: { kind: "ask_question", request_id: "q1", prompt: "Pick one", options: ["A"] },
        },
      }),
    });
    expect(screen.queryByText("Pick one")).toBeNull();
    expect(screen.queryByText("A")).toBeNull();
  });

  it("a waiting park still shows its card: the question was abandoned, not answered", () => {
    renderBlock(
      {
        [REF1]: entryOf({
          status: "ok",
          projection: {
            round_id: "r1",
            terminal: true,
            status: "waiting",
            card: { kind: "pause", request_id: "p1", prompt: "Blocked on you" },
          },
        }),
      },
      { onReplyToRound: vi.fn() },
    );
    expect(screen.getByText("Blocked on you")).toBeTruthy();
    expect(screen.getByText("chatView.cardContinue")).toBeTruthy();
  });

  it("answering re-reads the round, whatever the POST said", async () => {
    renderBlock({
      [REF1]: entryOf({
        status: "pending",
        projection: {
          round_id: "r1",
          terminal: false,
          status: "waiting",
          card: { kind: "ask_question", request_id: "q1", prompt: "Pick one", options: ["A"] },
        },
      }),
    });
    // The submit is part of the answer: select, then send.
    fireEvent.click(screen.getByText("A"));
    fireEvent.click(screen.getByText("askQuestionCard.submit"));
    await waitFor(() => expect(sendAnswer).toHaveBeenCalled());
    // The projection is the only thing that knows whether the question was still
    // open; `/answer` queues and answers 202 either way.
    await waitFor(() => expect(reload).toHaveBeenCalledWith("c1", [REF1]));
  });

  it("options are a vertical radio list, so a long label wraps instead of breaking the layout", () => {
    renderBlock({
      [REF1]: entryOf({
        status: "pending",
        projection: {
          round_id: "r1",
          terminal: false,
          status: "waiting",
          card: {
            kind: "ask_question",
            request_id: "q1",
            prompt: "Pick one",
            options: ["按方案执行，TTL 10 分钟，桌面+手机同批", "先只做不再持久化"],
          },
        },
      }),
    });
    const first = screen.getByText("按方案执行，TTL 10 分钟，桌面+手机同批");
    const second = screen.getByText("先只做不再持久化");
    // The execution card's body: one radio row per option, stacked in a list.
    // Sentence-shaped options are rows of a `ul`, never a wrapping button row
    // that breaks mid-phrase; the label itself wraps (`break-words`).
    const firstRow = first.closest("li");
    const secondRow = second.closest("li");
    expect(firstRow).toBeTruthy();
    expect(firstRow!.tagName).toBe("LI");
    expect(firstRow!.parentElement).toBe(secondRow!.parentElement);
    expect(firstRow!.parentElement!.tagName).toBe("UL");
    expect(first.className).toContain("break-words");
  });

  it("a viewer who is not the answerer sees the question and no buttons (D10)", () => {
    renderBlock(
      {
        [REF1]: entryOf({
          status: "pending",
          projection: {
            round_id: "r1",
            terminal: false,
            status: "waiting",
            card: { kind: "ask_question", request_id: "q1", prompt: "Pick one", options: ["A", "B"] },
          },
        }),
      },
      { canAnswer: false },
    );
    expect(screen.getByText("Pick one")).toBeTruthy();
    expect(screen.getByText("chatView.block.answeredByOwner")).toBeTruthy();
    expect(screen.queryByText("A")).toBeNull();
  });

  it("a pause card continues through the composer, addressed to the reference row (D6)", () => {
    const onReplyToRound = vi.fn();
    renderBlock(
      {
        [REF1]: entryOf({
          status: "pending",
          projection: {
            round_id: "r1",
            terminal: false,
            status: "waiting",
            card: { kind: "pause", request_id: "p1", prompt: "Blocked on you" },
          },
        }),
      },
      { onReplyToRound },
    );
    fireEvent.click(screen.getByText("chatView.cardContinue"));
    expect(onReplyToRound).toHaveBeenCalledWith("round:ag|s1|r1", "Blocked on you");
    // A pause has no execution-side request to resolve.
    expect(sendAnswer).not.toHaveBeenCalled();
  });

  it("a pause card's Continue goes straight to the execution session, not through the chat composer", () => {
    const onReplyToRound = vi.fn();
    const onContinueRound = vi.fn();
    renderBlock(
      {
        [REF1]: entryOf({
          status: "pending",
          projection: {
            round_id: "r1",
            terminal: false,
            status: "waiting",
            card: { kind: "pause", request_id: "p1", prompt: "Blocked on you" },
          },
        }),
      },
      { onReplyToRound, onContinueRound },
    );
    fireEvent.click(screen.getByText("chatView.cardContinue"));
    // The resume rides the same transition the execution surface's Continue
    // sends — instance id and execution session id. The chat send path
    // (composer addressing) is never involved: no user bubble in the
    // transcript, no Chat Router detour.
    expect(onContinueRound).toHaveBeenCalledWith("ag", "s1");
    expect(onReplyToRound).not.toHaveBeenCalled();
  });

  it("a pause is resumed once — a second click cannot re-transition the same pause", () => {
    const onContinueRound = vi.fn();
    renderBlock(
      {
        [REF1]: entryOf({
          status: "pending",
          projection: {
            round_id: "r1",
            terminal: false,
            status: "waiting",
            card: { kind: "pause", request_id: "p1", prompt: "Blocked on you" },
          },
        }),
      },
      { onContinueRound },
    );
    const button = screen.getByText("chatView.cardContinue").closest("button")!;
    fireEvent.click(button);
    // The projection still says `waiting` until the runtime withdraws the card
    // and its bell reaches this surface; in that window the button must not be
    // able to ask the session to resume a pause it has already left.
    fireEvent.click(button);
    expect(onContinueRound).toHaveBeenCalledTimes(1);
  });

  it("the header carries the session's live state without inventing liveness", () => {
    store.chat = {
      agentStates: {
        ag: { sessionStates: { s1: { sessionStatus: { status: "tool_executing" } } } },
      },
    };
    // The session's own activity is the freshest fact and outranks the block's
    // settled rounds (a session can be busy with a round this Chat holds no row
    // for yet), but it may not manufacture liveness: the read is TERMINAL, so no
    // spinner and no "in progress" copy ride in on it (D9).
    const { container } = renderBlock({ [REF1]: entryOf({}) });
    // Rev. (2026-11-12, the activity word): the header no longer holds its own
    // `chatView.block.state.*` map — a dispatch that names no tool falls back to
    // the shared generic word, and one that names a tool says what it is.
    expect(headerText(container)).toContain("chatView.activity.working");
    expect(document.querySelector(".animate-spin")).toBeNull();
    expect(screen.queryByText("chatView.block.inProgress")).toBeNull();
  });

  it("a named dispatch is described by the tool, not by the word \"tool\"", () => {
    store.chat = {
      agentStates: {
        ag: {
          sessionStates: {
            s1: {
              sessionStatus: {
                status: "tool_executing",
                detail: { tools: ["memory_recall"] },
              },
            },
          },
        },
      },
    };
    const { container } = renderBlock({ [REF1]: entryOf({}) });
    expect(headerText(container)).toContain("tools.memory_recall.running");
    expect(headerText(container)).not.toContain("chatView.activity.working");
  });

  it("an idle session lets the block's own outcome speak", () => {
    store.chat = {
      agentStates: {
        ag: { sessionStates: { s1: { sessionStatus: { status: "idle" } } } },
      },
    };
    const { container } = renderBlock({ [REF1]: entryOf({}) });
    expect(headerText(container)).toContain("chatView.block.completed");
    // An idle session may not lend the header an activity word either.
    expect(headerText(container)).not.toMatch(
      /chatView\.(block\.state|activity)\.|tools\.[a-z_]+\.running/,
    );
  });

  it("the drill keeps its own chrome and sits above the block", () => {
    const onJumpToExec = vi.fn();
    const { container } = renderBlock(
      { [REF1]: entryOf({}) },
      { onJumpToExec },
    );
    // The drill is icon-only now (the action row above the block): its label
    // lives in `aria-label`/`title`, not in the text layer.
    const drill = screen.getByRole("button", { name: "chatView.viewRun" });
    const pill = container.querySelector("[data-run-header]") as HTMLElement;
    expect(onJumpToExec).not.toHaveBeenCalled();
    fireEvent.click(drill);
    expect(onJumpToExec).toHaveBeenCalledWith("ag", "s1");
    // Document order: the drill precedes the collapse header it is not part of.
    expect(
      pill.compareDocumentPosition(drill) & Node.DOCUMENT_POSITION_PRECEDING,
    ).toBeTruthy();
  });

  it("a long run lists every round in the block, with no reveal step", () => {
    const entries: Record<string, ChatBlockEntry | undefined> = {};
    const rounds: RoundItem[] = [];
    for (let n = 1; n <= 6; n++) {
      const round = roundOf(`r${n}`, n);
      entries[round.ref] = entryOf({
        ref: round.ref,
        round_id: `r${n}`,
        projection: { round_id: `r${n}`, terminal: true, status: "completed", answer: { body: `a${n}`, ts: `${n}` } },
      });
      rounds.push(round);
    }
    renderBlock(entries, {}, blockOf(rounds));
    // Every round is on screen as soon as the block opens — no window, no
    // "show earlier" click.
    expect(screen.getAllByText("chatView.block.roundN")).toHaveLength(6);
    expect(screen.queryByText("chatView.block.olderRounds")).toBeNull();
  });

  it("the collapse header is the card's title banner; the list keeps ExploreBlock's rule", () => {
    const { container } = renderBlock({
      [REF1]: entryOf({
        projection: {
          round_id: "r1",
          terminal: true,
          status: "completed",
          answer: { body: "done", ts: "1" },
          card: { kind: "approval", request_id: "a1", prompt: "Approve?" },
        },
      }),
    });
    const header = container.querySelector("[data-run-header]") as HTMLElement;
    // The header is no longer a free-floating pill: it is the title banner of
    // the same card whose body carries the answer (the shared card recipe) —
    // and it wears the BODY's fill, so the banner and the answer read as one
    // message; only the half-opacity seam under it says "this is a title".
    expect(header.className).toContain("bg-chat-bubble");
    expect(header.className).toContain("border-b");
    // The highlight color is a button background, never a border or a title —
    // the banner may tint its hover fill with it, but no border may wear it.
    expect(header.className).not.toMatch(/border-[a-z-]*\[var\(--color-accent\)\]/);
    expect(header.className).not.toContain("text-[var(--color-accent)]");
    expect(document.querySelector("[class*='border-l-2']")).toBeTruthy();
    expect(container.querySelector("[class*='border-hairline']")).toBeNull();
  });

  /** The reader's ask: one agent message must read as one object. The
   *  collapse header is the card's title banner, the run's latest answer is its
   *  body, and both live inside ONE hairline shell. Drawn as a bubble under the
   *  block, the answer made every run look like two messages. */
  it("draws the header and the answer inside one card", () => {
    const { container } = renderBlock(
      {
        [REF1]: entryOf({
          projection: {
            round_id: "r1",
            terminal: true,
            status: "completed",
            answer: { body: "done", ts: "1" },
          },
        }),
      },
      {},
      blockOf([roundOf("r1", 3)]),
      { folded: true },
    );
    const answer = container.querySelector("[data-run-answer]") as HTMLElement;
    expect(answer.className).toContain("bg-chat-bubble");
    const card = answer.parentElement as HTMLElement;
    // One shell, two bands: the title banner and the body are its children.
    expect(card.className).toContain("border-chat-border");
    expect(card.querySelector("[data-run-header]")).toBeTruthy();
    // The body is the card's body, not a second bubble with its own radius.
    expect(answer.className).not.toContain("rounded-md");
    // The block is a BUBBLE, aimed at its avatar like every agent message: the
    // corner nearest the avatar square, the other three large. A card here read
    // as a box dropped into a conversation.
    expect(card.className).toContain("rounded-[14px]");
    expect(card.className).toContain("rounded-tl-none");
  });

  it("paints the pair in the transcript's own bubble colours", () => {
    const round = { ...roundOf("r1", 3), triggerRow: triggerRow(2, "go") };
    const { container } = renderBlock(
      {
        [REF1]: entryOf({
          projection: {
            round_id: "r1",
            terminal: true,
            status: "completed",
            answer: { body: "done", ts: "1" },
          },
        }),
      },
      {},
      blockOf([round]),
    );
    // The user message is the highlighted bubble in the list, so the block's
    // question line has to be the highlighted panel here.
    const question = container.querySelector("pre[data-seq='2']") as HTMLElement;
    expect(question.className).toContain("--color-accent");
    // A reply wearing the highlight read as the speaker who is not the reader:
    // the answer takes the agent bubble's fill and nothing of the accent.
    const answer = question.parentElement?.querySelector(
      '[data-testid="md"]',
    )?.parentElement as HTMLElement;
    expect(answer.className).toContain("bg-chat-bubble");
    expect(answer.className).not.toContain("--color-accent");
  });

  it("a terminal failure paints its outcome and invents no run", () => {
    renderBlock({
      [REF1]: entryOf({
        projection: { round_id: "r1", terminal: true, status: "failed", answer: null },
      }),
    });
    expect(screen.getByText("chatView.notice.failed")).toBeTruthy();
    expect(screen.queryByTestId("md")).toBeNull();
    expect(document.querySelector(".animate-spin")).toBeNull();
  });
});

/**
 * A block's header is its claim about ONE session, and the reported failure was
 * that the claim lied twice over (t-1b7bdb21):
 *   1. the human's own sentence disappeared — the round that owns a folded chat
 *      question sat outside the recent-rounds window, so the only place the
 *      sentence was ever drawn was hidden, and the visible rows looked like the
 *      agent answering questions nobody had asked in this Chat;
 *   2. the state word answered "is ANY round of this session pending" instead of
 *      "how did the round you are reading end" — a run parked on a card read as
 *      "still executing" (it is waiting for the human), a settled newest round
 *      still spun while an older read was pending, and a hole said nothing at
 *      all.
 */
describe("ChatExecutionBlock — what a session's header claims (t-1b7bdb21)", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    store.chat = { agentStates: {} };
  });

  const REF3 = "ag|s1|r3";

  /** A round that owns a folded chat question. */
  function askedRound(roundId: string, seq: number, questionSeq: number, question: string): RoundItem {
    return { ...roundOf(roundId, seq), triggerRow: triggerRow(questionSeq, question) };
  }
  function completed(ref: string, body: string): ChatBlockEntry {
    return entryOf({
      ref,
      round_id: ref.split("|")[2],
      status: "ok",
      projection: { round_id: ref.split("|")[2]!, terminal: true, status: "completed", answer: { body, ts: "1" } },
    });
  }

  it("never hides the round that carries this Chat's own question", () => {
    // The live shape: one chat question opened round 1, then the human kept
    // nudging from the execution surface, so rounds 2 and 3 answer sentences the
    // Chat never saw. Hiding round 1 hid the human's sentence from the whole
    // transcript — a folded row has no other place to be drawn.
    const { container } = renderBlock(
      {
        [REF1]: completed(REF1, "answer one"),
        [REF2]: completed(REF2, "answer two"),
        [REF3]: completed(REF3, "answer three"),
      },
      {},
      blockOf([
        askedRound("r1", 2, 1, "修复分页不满屏"),
        roundOf("r2", 4),
        roundOf("r3", 6),
      ]),
    );

    // Every round is rendered, so nothing is behind "earlier rounds".
    expect(screen.getAllByText("chatView.block.roundN")).toHaveLength(3);
    expect(screen.queryByText("chatView.block.olderRounds")).toBeNull();
    // The question is on screen in the row of the round it opened: a closed
    // round carries its sentence on the one-line label.
    expect(container.querySelector('[data-seq="2"]')?.textContent).toContain(
      "修复分页不满屏",
    );
  });

  it("keeps answering reachable: a round parked on a card is never windowed away", () => {
    const card: ChatBlockEntry = entryOf({
      ref: REF1,
      status: "pending",
      projection: {
        round_id: "r1",
        terminal: false,
        status: "waiting",
        answer: { body: "need approval", ts: "1" },
        card: { kind: "approval", request_id: "q1", prompt: "Approve `bash`?" },
      },
    });
    renderBlock(
      { [REF1]: card, [REF2]: completed(REF2, "b"), [REF3]: completed(REF3, "c") },
      {},
      blockOf([roundOf("r1", 2), roundOf("r2", 4), roundOf("r3", 6)]),
    );
    // D8: an unanswered card must stay on screen — an answerable thing behind a
    // "show earlier" click is not answerable.
    expect(screen.getByText("Approve `bash`?")).toBeTruthy();
  });

  it("a settled block reads Done even when an older round's read still says pending", () => {
    const { container } = renderBlock(
      {
        [REF1]: entryOf({ ref: REF1, status: "pending" }),
        [REF2]: completed(REF2, "the newest answer"),
      },
      {},
      blockOf([roundOf("r1", 2), roundOf("r2", 4)]),
    );
    // The newest round is the block's claim; an older read that never resolves
    // must not keep the whole run looking live.
    expect(headerText(container)).toContain("chatView.block.completed");
    expect(container.querySelector(".animate-spin")).toBeNull();
  });

  it("a round parked on a card reads as waiting for the human, not as running", () => {
    const { container } = renderBlock(
      {
        [REF1]: entryOf({
          ref: REF1,
          status: "pending",
          projection: {
            round_id: "r1",
            terminal: false,
            status: "waiting",
            card: { kind: "approval", request_id: "q1", prompt: "Approve?" },
          },
        }),
      },
    );
    expect(headerText(container)).toContain("chatView.notice.waiting");
    expect(container.querySelector(".animate-spin")).toBeNull();
  });

  it("a newest read that is a hole says so instead of claiming a state", () => {
    const { container } = renderBlock({
      [REF1]: entryOf({ ref: REF1, status: "not_found", projection: undefined }),
    });
    // D9: "in progress" is a positive claim; a missing read is not evidence of it.
    expect(headerText(container)).toContain("chatView.block.unknown");
    expect(headerText(container)).not.toContain("chatView.block.inProgress");
  });
});

/**
 * The block's in-place reply drawer (design 27 §5.5.5; ADR-106 revision
 * 2026-11-06). It lives in the action row ABOVE the block, so a folded run is
 * still continuable in place and nothing below the block reserves height for a
 * control nobody is using. The behaviours the IM habit demands, and the one wire
 * contract:
 *   - the drawer opens on hover, on click, and on the `@` picker's "去续投"
 *     focus signal — but a held draft or focus NEVER closes it (typed words lost
 *     to a stray mouse-out is the failure mode);
 *   - closed means closed: the field is `inert`, so it is not in the tab order
 *     behind a clipped 24px capsule;
 *   - a send rides `sendGroupText(chat, text, [], referenceRowId)` — the level-1
 *     branch — where the id is the freshest round's reference-row message_id
 *     (same value the pause card's continue button uses), not the block ref.
 */
describe("ChatExecutionBlock in-place reply", () => {
  /** The drawer capsule. `data-state` is the open/closed contract the tests read
   *  instead of a class name, so restyling the motion never reddens them. */
  function drawer(): HTMLElement {
    const el = document.querySelector('[data-run-action="reply"]');
    if (!el) throw new Error("no reply drawer rendered");
    return el as HTMLElement;
  }

  beforeEach(() => {
    vi.clearAllMocks();
    store.chat = { agentStates: {} };
    vi.restoreAllMocks();
  });

  it("opens on hover and refuses to close while a draft holds", async () => {
    renderBlock({ [REF1]: entryOf({}) });
    // Closed at rest: the capsule is clamped to the icon's own width and the
    // field inside is inert, so it is not even in the accessibility tree.
    expect(drawer().getAttribute("data-state")).toBe("closed");
    expect(screen.queryByRole("textbox")).toBeNull();
    // The whole row is one hover zone — crossing from an icon into the drawer is
    // not "leaving".
    fireEvent.mouseEnter(drawer().parentElement as HTMLElement);
    expect(drawer().getAttribute("data-state")).toBe("open");
    const box = screen.getByRole("textbox") as HTMLTextAreaElement;
    // Type, then the pointer leaves — the draft pins it open.
    fireEvent.change(box, { target: { value: "keep typing" } });
    fireEvent.mouseLeave(drawer().parentElement as HTMLElement);
    await waitFor(() => expect(drawer().getAttribute("data-state")).toBe("open"));
  });

  it("closes again after the pointer leaves an empty drawer", async () => {
    renderBlock({ [REF1]: entryOf({}) });
    const row = drawer().parentElement as HTMLElement;
    fireEvent.mouseEnter(row);
    expect(drawer().getAttribute("data-state")).toBe("open");
    fireEvent.mouseLeave(row);
    await waitFor(() =>
      expect(drawer().getAttribute("data-state")).toBe("closed"),
    );
  });

  it("the message button opens and focuses the drawer (keyboard reachable)", async () => {
    renderBlock({ [REF1]: entryOf({}) });
    fireEvent.click(
      screen.getByRole("button", { name: "chatView.block.replyPlaceholder" }),
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(screen.getByRole("textbox")),
    );
    expect(drawer().getAttribute("data-state")).toBe("open");
  });

  it("the picker's focus signal opens and focuses the box", async () => {
    renderBlock({ [REF1]: entryOf({}) }, { focusInput: true });
    await waitFor(() =>
      expect(document.activeElement).toBe(screen.getByRole("textbox")),
    );
    expect(drawer().getAttribute("data-state")).toBe("open");
  });

  it("sends an in-place continuation to the freshest round's reference row", async () => {
    const sendGroupText = vi.fn(async () => true);
    vi.spyOn(useChatSessionStore, "getState").mockReturnValue({
      sendGroupText,
    } as unknown as ReturnType<typeof useChatSessionStore.getState>);
    renderBlock({ [REF1]: entryOf({}) });
    fireEvent.mouseEnter(drawer().parentElement as HTMLElement);
    const box = screen.getByRole("textbox") as HTMLTextAreaElement;
    fireEvent.focus(box);
    fireEvent.change(box, { target: { value: "continue please" } });
    fireEvent.click(screen.getByRole("button", { name: "chatView.block.send" }));
    await waitFor(() =>
      expect(sendGroupText).toHaveBeenCalledWith(
        "c1",
        "continue please",
        [],
        "round:ag|s1|r1",
        // No attachments picked through the row's `+` menu → the field is
        // omitted (undefined), not sent as an empty list.
        undefined,
      ),
    );
    // Cleared after send, drawer stays put for the next follow-up.
    expect(box.value).toBe("");
    expect(drawer().getAttribute("data-state")).toBe("open");
  });

  it("offers no drawer to a viewer who may not answer", () => {
    renderBlock({ [REF1]: entryOf({}) }, { canAnswer: false });
    expect(document.querySelector('[data-run-action="reply"]')).toBeNull();
    expect(screen.queryByRole("textbox")).toBeNull();
  });
});

describe("ChatExecutionBlock action row", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    store.chat = { agentStates: {} };
    vi.restoreAllMocks();
  });

  it("copies the WHOLE run, folded rounds included", async () => {
    const writeText = vi.fn(async () => undefined);
    Object.assign(navigator, { clipboard: { writeText } });
    const entries: Record<string, ChatBlockEntry | undefined> = {};
    const rounds: RoundItem[] = [];
    for (let n = 1; n <= 4; n++) {
      const round = roundOf(`r${n}`, n);
      entries[round.ref] = entryOf({
        ref: round.ref,
        round_id: `r${n}`,
        projection: {
          round_id: `r${n}`,
          terminal: true,
          status: "completed",
          answer: { body: `answer ${n}`, ts: `${n}` },
        },
      });
      rounds.push(round);
    }
    renderBlock(entries, {}, blockOf(rounds));
    // Four rounds, two of them behind "show earlier" — the copy still carries
    // every one of them.
    fireEvent.click(screen.getByRole("button", { name: "chatView.block.actionCopy" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledTimes(1));
    const payload = writeText.mock.calls[0]![0] as unknown as string;
    for (const n of [1, 2, 3, 4]) expect(payload).toContain(`answer ${n}`);
    expect(payload).toContain("chatView.block.roundN");
  });

  it("states an unreadable round in the copy instead of inventing its content", async () => {
    const writeText = vi.fn(async () => undefined);
    Object.assign(navigator, { clipboard: { writeText } });
    renderBlock({
      [REF1]: entryOf({ ref: REF1, status: "not_found", projection: undefined }),
    });
    fireEvent.click(screen.getByRole("button", { name: "chatView.block.actionCopy" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledTimes(1));
    expect(writeText.mock.calls[0]![0]).toContain("chatView.block.copyUnreadable");
  });

  it("hands the session to the composer through the @ action", () => {
    const onReferenceRun = vi.fn();
    renderBlock({ [REF1]: entryOf({}) }, { onReferenceRun });
    fireEvent.click(
      screen.getByRole("button", { name: "chatView.block.actionReference" }),
    );
    expect(onReferenceRun).toHaveBeenCalledWith({
      instanceId: "ag",
      execSessionId: "s1",
      name: "chatView.block.unnamedRun",
    });
  });

  it("offers no @ action to a viewer who may not address the composer", () => {
    renderBlock({ [REF1]: entryOf({}) }, { canAnswer: false, onReferenceRun: vi.fn() });
    expect(
      screen.queryByRole("button", { name: "chatView.block.actionReference" }),
    ).toBeNull();
  });

  /** ADR-106 D6 level 5, revised placement: the router's "continue in this run?"
   *  question is drawn at the run's tail, outside the collapse, and only for the
   *  person it asked. It is the same card as the standalone notice row — same
   *  answer path, same wording — so only its address changed. */
  it("draws the pending addressing question at the block's tail", () => {
    const onChooseCard = vi.fn();
    const ask: ChatMessageRow = {
      seq: 9,
      ts: 9,
      from: "ag",
      kind: "system_notice",
      body: "",
      to: "me",
      meta: { message_id: "confirm_continue:u1", notice_type: "confirm_continue" },
      delivery: {
        answered: false,
        question: {
          answered: false,
          options: [{ session_id: "s1", label: "fix pagination" }],
          allow_new_task: true,
        },
      },
    };
    renderBlock(
      { [REF1]: entryOf({}) },
      { onChooseCard },
      { ...blockOf([roundOf("r1", 3)]), pendingAsk: ask },
    );
    // The question renders even with the block collapsed: an unanswerable thing
    // behind a fold is exactly what D8 forbids.
    expect(screen.getByText("chatView.block.confirmSession")).toBeTruthy();
    fireEvent.click(screen.getByText("fix pagination"));
    expect(onChooseCard).toHaveBeenCalledWith(ask, { sessionId: "s1" });
  });

  it("hangs the tail question under the block's own name — no second avatar", () => {
    // The card is drawn INSIDE the block, one line under the header that already
    // says who is asking. So it inherits that identity: no avatar, no name, and
    // no 40px gutter of its own — the report was a card with a duplicated face,
    // inset into the middle of the block's column instead of starting where the
    // rounds start.
    const ask: ChatMessageRow = {
      seq: 9,
      ts: 9,
      from: "ag",
      kind: "system_notice",
      body: "",
      to: "me",
      meta: { message_id: "confirm_continue:u1", notice_type: "confirm_continue" },
      delivery: {
        answered: false,
        question: {
          answered: false,
          options: [{ session_id: "s1", label: "fix pagination" }],
          allow_new_task: true,
        },
      },
    };
    renderBlock(
      { [REF1]: entryOf({}) },
      { onChooseCard: vi.fn(), showHeader: true },
      { ...blockOf([roundOf("r1", 3)]), pendingAsk: ask },
    );
    expect(document.querySelector('[data-testid="chat-card-author"]')).toBeNull();
    const card = screen.getByTestId("chat-card-options");
    expect(card.querySelector(GUTTER_SEL)).toBeNull();
    expect(card.className).not.toContain("px-4");
    // The question itself is still there, and still answerable from here.
    expect(screen.getByRole("button", { name: /fix pagination/ })).toBeTruthy();
  });

  it("keeps the question visible while the block is collapsed", () => {
    // D8's rule in this chrome: a fold must not hide the thing waiting on the
    // human. The block is folded by default, which is exactly the state an
    // unanswered proposal needs answering from.
    const ask: ChatMessageRow = {
      seq: 9,
      ts: 9,
      from: "ag",
      kind: "system_notice",
      body: "",
      to: "me",
      meta: { message_id: "confirm_continue:u1", notice_type: "confirm_continue" },
      delivery: {
        answered: false,
        question: { answered: false, options: [{ session_id: "s1", label: "fix pagination" }] },
      },
    };
    renderBlock(
      { [REF1]: entryOf({}) },
      {},
      { ...blockOf([roundOf("r1", 3)]), pendingAsk: ask },
      { folded: true },
    );
    expect(
      document.querySelector("[data-run-header]")?.getAttribute("aria-expanded"),
    ).toBe("false");
    expect(screen.getByText("chatView.block.confirmSession")).toBeTruthy();
  });

  /** ADR-106 revision 2026-11-11: the question is docked at the bottom of the
   *  surface, so the run's tail must stay empty — one question, one place — and
   *  the run wears the badge that names it as the question's subject. */
  it("a docked question is not drawn at the tail; the run wears a badge instead", () => {
    const ask: ChatMessageRow = {
      seq: 9,
      ts: 9,
      from: "ag",
      kind: "system_notice",
      body: "",
      to: "me",
      meta: { message_id: "confirm_continue:u1", notice_type: "confirm_continue" },
      delivery: {
        answered: false,
        question: { answered: false, options: [{ session_id: "s1", label: "fix pagination" }] },
      },
    };
    renderBlock(
      { [REF1]: entryOf({}) },
      { onChooseCard: vi.fn(), pendingAskDocked: true },
      { ...blockOf([roundOf("r1", 3)]), pendingAsk: ask },
    );
    // The dock owns the card: the tail draws nothing.
    expect(screen.queryByTestId("chat-card-options")).toBeNull();
    expect(screen.queryByText("chatView.block.confirmSession")).toBeNull();
    // The run still says that a question about it is open — the badge is what
    // keeps the docked question attached to its subject.
    expect(screen.getByTestId("exec-block-ask-badge").textContent).toBe(
      "chatView.block.unanswered",
    );
  });

  /** Design 27 §5.4.5: one row, two audiences. The row body is the machine
   *  envelope the model reads; the display projection beside it is what a human
   *  reads. Before this, a peer round printed `[intent:2f3c…:analyze] {"title":…}`
   *  in the row line, the panel and the copy export. */
  it("an agent-origin round shows the human display, not the envelope", () => {
    const base = roundRow(3, "r1");
    const peer: RoundItem = {
      ref: REF1,
      roundRow: {
        ...base,
        meta: { ...base.meta, opened_new: true, round_name: "审计 usecase 分层" },
      },
      showUserLine: false,
      questionOnTranscript: true,
    };
    const { container } = renderBlock(
      {
        [REF1]: entryOf({
          projection: {
            round_id: "r1",
            terminal: true,
            status: "completed",
            user: {
              body: '[intent:inst-a:analyze] {"title":"审计 usecase 分层"}',
              ts: "1",
              display: {
                summary: "审计 usecase 分层",
                body: "### 审计 usecase 分层\n\n检查接口分层",
              },
            },
            answer: { body: "done", ts: "2" },
            card: null,
          },
        }),
      },
      {},
      blockOf([peer]),
    );
    // The newest round opens by default, so the question panel is on screen.
    // The human rendering went through the Markdown renderer (the question panel
    // is the first `md` slot; the answer panel follows it)...
    expect(screen.getAllByTestId("md")[0]!.textContent).toContain("检查接口分层");
    // ...the raw envelope is a disclosure, closed by default, not the panel...
    expect(screen.getByText("chatView.block.rawEnvelope")).toBeTruthy();
    const details = container.querySelector("details");
    expect(details?.textContent).toContain("[intent:inst-a:analyze]");
    expect(details?.hasAttribute("open")).toBe(false);
    // ...and the round's line names the work, not the payload.
    expect(container.textContent).toContain("审计 usecase 分层");
  });

  /** A display with a summary and no body is the producer's honest shape for
   *  a payload with no words (every field is `serde(default)`). The panel must
   *  show that summary — falling through to `user.body` would paint the machine
   *  envelope into the one surface the display exists to replace. */
  it("a display with no body falls back to its own summary, never to the envelope", () => {
    const base = roundRow(3, "r1");
    const peer: RoundItem = {
      ref: REF1,
      roundRow: { ...base, meta: { ...base.meta, opened_new: true } },
      showUserLine: false,
      questionOnTranscript: true,
    };
    const { container } = renderBlock(
      {
        [REF1]: entryOf({
          projection: {
            round_id: "r1",
            terminal: true,
            status: "completed",
            user: {
              body: '[intent:inst-a:notify] {"status":"done"}',
              ts: "1",
              display: { summary: "收尾完成", body: "" },
            },
            answer: { body: "done", ts: "2" },
            card: null,
          },
        }),
      },
      {},
      blockOf([peer]),
    );
    expect(screen.getAllByTestId("md")[0]!.textContent).toContain("收尾完成");
    // The envelope stays reachable, folded — and out of the panel.
    const details = container.querySelector("details");
    expect(details?.textContent).toContain("[intent:inst-a:notify]");
    expect(container.querySelector('pre[data-seq="1"]')).toBeNull();
  });

  it("a legacy round without a display still renders its stored row", () => {
    // Rows written before the projection existed carry no display: the fallback
    // is the stored body, so old transcripts keep rendering exactly as they did.
    const base = roundRow(3, "r1");
    const peer: RoundItem = {
      ref: REF1,
      roundRow: base,
      showUserLine: false,
      questionOnTranscript: true,
    };
    const { container } = renderBlock(
      {
        [REF1]: entryOf({
          projection: {
            round_id: "r1",
            terminal: true,
            status: "completed",
            user: { body: "[intent:inst-a:analyze] {}", ts: "1" },
            answer: { body: "done", ts: "2" },
            card: null,
          },
        }),
      },
      {},
      blockOf([peer]),
    );
    // No display → no panel and no disclosure chrome; the row line falls back to
    // the stored body (truncated by the row, as before).
    expect(screen.queryByText("chatView.block.rawEnvelope")).toBeNull();
    expect(container.textContent).toContain("[intent:inst-a:analyze]");
  });

  it("a viewer who cannot answer sees the block without the question's buttons", () => {
    const ask: ChatMessageRow = {
      seq: 9,
      ts: 9,
      from: "ag",
      kind: "system_notice",
      body: "",
      to: "someone-else",
      meta: { message_id: "confirm_continue:u1", notice_type: "confirm_continue" },
      delivery: {
        answered: false,
        question: {
          answered: false,
          options: [{ session_id: "s1", label: "fix pagination" }],
        },
      },
    };
    renderBlock(
      { [REF1]: entryOf({}) },
      { canAnswer: false },
      { ...blockOf([roundOf("r1", 3)]), pendingAsk: ask },
    );
    // D10's read/write split, same as the standalone card row: the question is
    // visible to anyone looking at the block, only the answerer may take it.
    expect(screen.getByText("chatView.block.confirmSession")).toBeTruthy();
    expect(screen.getByText("chatView.block.answeredByOwner")).toBeTruthy();
  });
});
