import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ChatNoticeEventRow } from "./ChatNoticeEventRow";
import type { ChatMessageRow } from "../../stores/chatSessionStore";
import { AVATAR_CSS } from "../../lib/ui-styles";

// The gutter spacer carries the shared avatar token as an inline width, so the
// selector follows the token instead of pinning a class no one would update.
const GUTTER_SEL = `[style*="width: ${AVATAR_CSS}"]`;

// `t` echoes the key (plus its interpolated params) so assertions read against
// the i18n vocabulary directly.
vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({
    t: (key: string, options?: Record<string, unknown>) =>
      options ? `${key}:${Object.values(options).map(String).join(",")}` : key,
  }),
}));

function noticeRow(noticeType: string, body = ""): ChatMessageRow {
  return {
    seq: 1,
    ts: 1,
    from: "ag",
    kind: "system_notice",
    body,
    to: "u",
    meta: {
      message_id: `n:${noticeType}`,
      notice_type: noticeType,
      in_reply_to: "u1",
      agent_session_id: "exec-1",
    },
  };
}

describe("ChatNoticeEventRow", () => {
  it.each(["turn_dispatched", "turn_started"])(
    "paints nothing for the retired %s row, even in an old transcript",
    (noticeType) => {
      // ADR-100 revision: history records conversation, not progress. An old
      // transcript still carrying a milestone must not put it back on screen.
      const { container } = render(<ChatNoticeEventRow row={noticeRow(noticeType)} identity="own" />);
      expect(container.innerHTML).toBe("");
    },
  );

  it("hides EVERY retired milestone the mobile surface hides, body or not", () => {
    // Design 27 §5.5.4: Desktop's two views and Mobile share one hidden set. The
    // routing reaction and the card-resolution receipt are on it too — an old
    // transcript that carries them must not narrate a routing decision or a
    // decision card the reference row and the block now own (D8/D12). Asserted
    // WITH a body, because a bodyless row would fall through to nothing anyway.
    for (const noticeType of [
      "turn_dispatched",
      "turn_started",
      "turn_routed",
      "router_fallback",
      "interaction_resolved",
      // ADR-105 D5 rev. 2026-11-06: the failed-send receipt is not stored any
      // more — it is a live `delivery.alert`. The rows history holds are the
      // retracted kind, so they must disappear with the rest of the milestones.
      "delivery_failed",
    ]) {
      const { container, unmount } = render(
        <ChatNoticeEventRow row={noticeRow(noticeType, "Routed to a new task")} identity="own" />,
      );
      expect(container.innerHTML, noticeType).toBe("");
      unmount();
    }
  });

  it("paints nothing for a card with no options to offer", () => {
    // A card whose projection carries no options is retired chrome: nothing to
    // choose, nothing chosen. Painting it as a centered "Continue this task?"
    // put a question into the transcript that the agent never asked and nobody
    // could answer — the naked line was the most visible thing on the screen.
    const { container } = render(<ChatNoticeEventRow row={noticeRow("confirm_continue")} identity="own" />);
    expect(container.innerHTML).toBe("");
    const { container: choice } = render(<ChatNoticeEventRow row={noticeRow("session_choice")} identity="own" />);
    expect(choice.innerHTML).toBe("");
  });

  it("paints nothing once the question has been answered", () => {
    // A card is a question, and an answered question is an intermediate state of
    // that turn — ADR-106 D14 keeps it on disk and hides it at render time. What
    // a receipt would repeat ("handed to <task>"), the round's block already
    // says with more: rounds, state, and a way in. Three test messages used to
    // stack three identical receipt lines here.
    const row = noticeRow("confirm_continue");
    row.delivery = {
      answered: false,
      question: {
        answered: true,
        options: [
          { session_id: "exec-7", label: "整理报表", why: "最近活跃" },
          { session_id: "exec-8", label: "另一条线索" },
        ],
        allow_new_task: true,
      },
    };
    const { container } = render(<ChatNoticeEventRow row={row} identity="own" onChoose={() => {}} />);
    expect(container.innerHTML).toBe("");
  });

  it("paints nothing for a card nothing could ever answer", () => {
    // The 2026-11-06 defect, as a rule: a group `@` fan-out wrote the card under
    // the per-target delivery uuid instead of the human's row, so the card named
    // a coordinate the log never holds. It can never be answered — every click
    // came back `origin_gone`/422 — and a question that cannot be asked is no
    // more a conversation record than an answered one (ADR-106 D14). The log is
    // append-only, so those rows stay on disk and leave at render time.
    const row = noticeRow("session_choice");
    row.delivery = {
      answered: false,
      question: {
        answered: false,
        answerable: false,
        options: [
          { session_id: "exec-1", label: "优化 chat_prompt 的长度" },
          { session_id: "exec-2", label: "untitled" },
        ],
        allow_new_task: true,
      },
    };
    const { container } = render(<ChatNoticeEventRow row={row} identity="own" onChoose={() => {}} />);
    expect(container.innerHTML).toBe("");
  });

  it("shows a viewer who may not answer the options without the buttons (D10)", () => {
    // Only the person who spoke may decide where their words go. A read-only
    // viewer still gets the question — it is a fact about the channel — and the
    // reason it is not theirs to answer, rather than a dead button.
    const row = noticeRow("session_choice");
    row.delivery = {
      answered: false,
      question: {
        answered: false,
        options: [
          { session_id: "exec-7", label: "整理报表", status: "idle" },
          { session_id: "exec-8", label: "另一条线索", status: "working" },
        ],
        allow_new_task: true,
      },
    };
    render(<ChatNoticeEventRow row={row} identity="own" />);
    expect(screen.queryByRole("button")).toBeNull();
    expect(screen.getByText("整理报表")).toBeTruthy();
    expect(screen.getByText("chatView.block.answeredByOwner")).toBeTruthy();
  });

  it("makes every candidate row a button and the escape a footer action", () => {
    // A bordered box holding two lines of text reads as a disabled field: the
    // row has to BE the button, and "new task" is the way out of the
    // suggestion — never a second candidate of equal weight.
    const row = noticeRow("session_choice");
    row.delivery = {
      answered: false,
      question: {
        answered: false,
        options: [
          { session_id: "exec-7", label: "整理报表", why: "你刚说的那个" },
          { session_id: "exec-8", label: "另一条线索" },
        ],
        allow_new_task: true,
      },
    };
    render(<ChatNoticeEventRow row={row} identity="own" onChoose={() => {}} />);
    const buttons = screen.getAllByRole("button");
    expect(buttons).toHaveLength(3); // two candidates + the escape
    expect(buttons[0].textContent).toContain("整理报表");
    expect(buttons[0].textContent).toContain("你刚说的那个");
    expect(buttons[2].textContent).toContain("chatView.block.newTask");
    // The header states that the question still wants an answer.
    expect(screen.getByText("chatView.block.unanswered")).toBeTruthy();
  });

  it("names the session a `confirm_continue` card would continue (D6 level 5)", () => {
    // The card offers exactly one candidate, so the button IS the answer. It used
    // to read a fixed "Continue this one" and drop the candidate's title and the
    // router's reason (both of which the payload carries) — the human was asked
    // to pick a task they could not identify.
    const row = noticeRow("confirm_continue");
    row.delivery = {
      answered: false,
      question: {
        answered: false,
        options: [
          {
            session_id: "exec-7",
            label: "发了个用户消息给SSE.kevin的chat session",
            why: "这是最近活跃的执行 session（4 分钟前刚收尾）",
          },
        ],
        allow_new_task: true,
      },
    };
    render(<ChatNoticeEventRow row={row} identity="own" onChoose={() => {}} />);
    expect(screen.getByText("发了个用户消息给SSE.kevin的chat session")).toBeTruthy();
    expect(screen.getByText("这是最近活跃的执行 session（4 分钟前刚收尾）")).toBeTruthy();
    // The blind wording is gone from the labelled case.
    expect(screen.queryByText("chatView.block.chooseThis")).toBeNull();
  });

  it("falls back to the generic wording only when the option carries no label", () => {
    // An option that arrived without a title still has to be clickable and
    // nameable: the short session id is the last honest handle, and the fixed
    // wording stands in when even that is absent.
    const row = noticeRow("confirm_continue");
    row.delivery = {
      answered: false,
      question: {
        answered: false,
        options: [{ session_id: "exec-7" }],
        allow_new_task: false,
      },
    };
    render(<ChatNoticeEventRow row={row} identity="own" onChoose={() => {}} />);
    // The session id is the last honest handle before the generic wording.
    expect(screen.getByText("exec-7")).toBeTruthy();
  });

  it("folds a retired card-resolution receipt into nothing (the block paints it)", () => {
    // ADR-106 D12: no writer for this notice is left, and an old transcript must
    // not narrate a card that is now shown inside the round's block.
    const { container } = render(<ChatNoticeEventRow row={noticeRow("interaction_resolved")} identity="own" />);
    expect(container.innerHTML).toBe("");
  });

  it("still renders a genuine channel receipt's body", () => {
    render(<ChatNoticeEventRow row={noticeRow("budget_exhausted", "Out of budget")} identity="own" />);
    expect(screen.getByText("Out of budget")).toBeTruthy();
  });

  it("renders a doc review receipt from the notice type and the body, not from a sentence on the wire", () => {
    // The row carries the FACTS — the type says which verdict, the body names
    // the document — so the line reads in the reader's own language. A body
    // that already contains a verdict is the wire's old English sentence: it
    // must not be what the surface shows.
    render(
      <ChatNoticeEventRow
        row={noticeRow("doc_review_approved", "测试/banner验证doc.md")}
        identity="own"
      />,
    );
    expect(screen.getByText("chatView.notice.docReviewApproved · 测试/banner验证doc.md")).toBeTruthy();

    render(
      <ChatNoticeEventRow
        row={noticeRow("doc_review_rejected", "测试/banner验证doc.md")}
        identity="own"
      />,
    );
    expect(screen.getByText("chatView.notice.docReviewRejected · 测试/banner验证doc.md")).toBeTruthy();
  });

  it("falls back to the status field when the body is empty", () => {
    const row = noticeRow("unavailable");
    row.meta = { ...row.meta, status: "agent unavailable" };
    render(<ChatNoticeEventRow row={row} identity="own" />);
    expect(screen.getByText("agent unavailable")).toBeTruthy();
  });

  it("paints no hole when there is neither text nor status", () => {
    const { container } = render(<ChatNoticeEventRow row={noticeRow("")} identity="own" />);
    expect(container.innerHTML).toBe("");
  });

  // ── The card wears the agent's identity ─────────────────────────────

  /** A `confirm_continue` card with one candidate and the "new task" escape. */
  function answerableCard(noticeType = "confirm_continue"): ChatMessageRow {
    const row = noticeRow(noticeType);
    row.delivery = {
      answered: false,
      question: {
        answered: false,
        options: [{ session_id: "exec-7", label: "整理报表", why: "最近活跃" }],
        allow_new_task: true,
      },
    };
    return row;
  }

  it("speaks as the agent on its OWN line: avatar, name and role above the question", () => {
    // Standing alone in the transcript, the card is the agent's own question
    // about its own runs, not a channel receipt, so it is painted as that
    // agent's message — same header, same offsets as the execution block that
    // replaces it once the human picks. Anything else made the answer arrive
    // under a name that had never spoken.
    //
    // `identity` is what states that: the identity belongs to the thing that
    // OWNS the line, and a card hung at a block's tail inherits the block's
    // (case below). Painting it unconditionally is what put two avatars over
    // one question and pushed the card 64px right of the block it belonged to.
    const { container } = render(
      <ChatNoticeEventRow
        row={answerableCard()}
        authorName="SSE"
        identity="own"
        onChoose={() => {}}
      />,
    );
    expect(screen.getByText("SSE")).toBeTruthy();
    // An avatar, in the header, before the card.
    const avatar = container.querySelector(
      `img, span.rounded-full, div[style*='${AVATAR_CSS}']`,
    );
    expect(avatar).toBeTruthy();
    expect(screen.getByTestId("chat-card-author")).toBeTruthy();
    const card = screen.getByTestId("chat-card-options");
    // The card sits in the same avatar gutter the agent bubble and the
    // execution block use, so the question and the run that follows start on
    // one line.
    expect(card.querySelector(GUTTER_SEL)).toBeTruthy();
    // The author is the row's `from` — the agent instance the projection named.
    expect(container.textContent).toContain("SSE");
  });

  it("inherits the host's identity when it is hung at a run's tail", () => {
    // ADR-106 D6 level 5 puts the question under the block it asks about. The
    // block already wears the agent's header, so the card must add no second
    // avatar, no second name, and no second 40px gutter — that is exactly the
    // "neither fish nor fowl" card: one question, two faces, indented into the
    // middle of the block's own column.
    render(
      <ChatNoticeEventRow
        row={answerableCard()}
        authorName="SSE"
        identity="inherited"
        onChoose={() => {}}
      />,
    );
    // The name is passed in and still must NOT be painted: the block above it
    // is the line that owns this identity.
    expect(screen.queryByTestId("chat-card-author")).toBeNull();
    const card = screen.getByTestId("chat-card-options");
    expect(card.textContent).not.toContain("SSE");
    // No gutter of its own: the host's column already positioned the card.
    expect(card.querySelector(GUTTER_SEL)).toBeNull();
    // ...and no horizontal column padding either — the block's `px-4` is the
    // one gutter both the card and the rounds share.
    expect(card.className).not.toContain("px-4");
  });

  it("keeps the card busy from the click until the answer lands", async () => {
    // "Click did nothing" was the complaint that a fire-and-forget click
    // produced: no state change, no visible reaction. The card now holds the
    // decision open — the pressed row spins, every other row and the escape go
    // dead — and leaves only when the projection says the question was answered.
    const row = answerableCard();
    let release: (v: boolean) => void = () => {};
    const onChoose = vi.fn(() => new Promise<boolean>((r) => (release = r)));
    render(<ChatNoticeEventRow row={row} identity="own" onChoose={onChoose} />);

    const buttons = screen.getAllByRole("button");
    fireEvent.click(buttons[0]);
    expect(onChoose).toHaveBeenCalledWith({ sessionId: "exec-7" });
    // In flight: everything disabled, and the header says what is happening.
    for (const b of screen.getAllByRole("button")) {
      expect((b as HTMLButtonElement).disabled).toBe(true);
    }
    expect(screen.getByText("chatView.block.choosing")).toBeTruthy();

    // A landed delivery does NOT release the buttons: the card is answered away
    // by the projection, and a live question under the human's pointer after
    // they already decided is the flash this holds down.
    release(true);
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.getByText("chatView.block.choosing")).toBeTruthy();
  });

  it("re-opens the card when the click delivered nothing", async () => {
    // A refused click (a card that is already gone, a send the Gateway would not
    // take) must not leave a dead question behind: `false` is the surface saying
    // "nothing was delivered", and the buttons come back.
    const row = answerableCard();
    const onChoose = vi.fn(async () => false);
    render(<ChatNoticeEventRow row={row} identity="own" onChoose={onChoose} />);
    fireEvent.click(screen.getAllByRole("button")[1]); // the "new task" escape
    expect(onChoose).toHaveBeenCalledWith({ forceNew: true });
    await waitFor(() => {
      for (const b of screen.getAllByRole("button")) {
        expect((b as HTMLButtonElement).disabled).toBe(false);
      }
    });
    expect(screen.getByText("chatView.block.unanswered")).toBeTruthy();
  });

  it("re-opens the card when the click throws", async () => {
    const row = answerableCard();
    render(
      <ChatNoticeEventRow
        row={row}
        identity="own"
        onChoose={() => Promise.reject(new Error("gateway down"))}
      />,
    );
    fireEvent.click(screen.getAllByRole("button")[0]);
    await waitFor(() => {
      expect(
        (screen.getAllByRole("button")[0] as HTMLButtonElement).disabled,
      ).toBe(false);
    });
  });
});

/** ADR-137 D7: the routing card — the platform's proposal for an un-addressed
 *  message, handed to its author. */
describe("ChatNoticeEventRow — routing card", () => {
  function routeCard(over: Partial<ChatMessageRow["delivery"]> = {}): ChatMessageRow {
    return {
      seq: 3,
      ts: 1,
      from: "system",
      kind: "system_notice",
      body: "",
      to: "u",
      meta: {
        message_id: "route:u1",
        notice_type: "route_suggestion",
        in_reply_to: "u1",
        why: "这是数据口径的问题",
        options: [{ agent_instance_id: "ag-2", label: "Analyst" }],
      },
      delivery: {
        answered: false,
        question: {
          answered: false,
          answerable: true,
          options: [{ session_id: "", agent_instance_id: "ag-2", label: "Analyst" }],
          expires_in: 900,
        },
        ...over,
      },
    };
  }

  it("offers the proposed bot with the judgement's reason, and the don't", async () => {
    // Each click re-opens the card (nothing was delivered in this test), so
    // both buttons can be pressed in turn.
    const onChoose = vi.fn().mockResolvedValue(false);
    render(<ChatNoticeEventRow row={routeCard()} identity="own" onChoose={onChoose} />);
    const card = screen.getByTestId("route-suggestion-card");
    expect(card.textContent).toContain("chatView.routeCard.title");
    expect(card.textContent).toContain("这是数据口径的问题");
    expect(card.textContent).toContain("chatView.routeCard.deliverTo:Analyst");
    // The judgement only advises — the header says so.
    expect(card.textContent).toContain("chatView.routeCard.advisory");

    fireEvent.click(screen.getByTestId("route-suggestion-target"));
    expect(onChoose).toHaveBeenCalledWith({ targetAgentId: "ag-2" });
    // Busy until the click settles; re-opened because nothing was delivered.
    expect((screen.getByTestId("route-suggestion-dismiss") as HTMLButtonElement).disabled).toBe(true);
    await waitFor(() =>
      expect((screen.getByTestId("route-suggestion-dismiss") as HTMLButtonElement).disabled).toBe(false),
    );
    fireEvent.click(screen.getByTestId("route-suggestion-dismiss"));
    expect(onChoose).toHaveBeenCalledWith({ dismiss: true });
  });

  it("shows the option without buttons to a viewer who may not decide", () => {
    render(<ChatNoticeEventRow row={routeCard()} identity="own" />);
    expect(screen.getByTestId("route-suggestion-card").textContent).toContain("Analyst");
    expect(screen.queryByTestId("route-suggestion-target")).toBeNull();
    expect(screen.queryByTestId("route-suggestion-dismiss")).toBeNull();
  });

  it("paints nothing once spent: answered, closed, or out of time", () => {
    const spent: Array<Partial<ChatMessageRow["delivery"]>> = [
      { answered: true },
      { question: { answered: false, answerable: false, options: [] } },
      { question: { answered: false, answerable: true, options: [], expires_in: 0 } },
    ];
    for (const over of spent) {
      const { container, unmount } = render(
        <ChatNoticeEventRow row={routeCard(over)} identity="own" />,
      );
      expect(container.innerHTML).toBe("");
      unmount();
    }
  });

  it("never paints the closure row", () => {
    const closed = noticeRow("route_suggestion_closed");
    const { container } = render(<ChatNoticeEventRow row={closed} identity="own" />);
    expect(container.innerHTML).toBe("");
  });
});
