import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AgentChatView } from "./AgentChatView";
import { AVATAR_CSS } from "../../lib/ui-styles";

// The gutter spacer carries the shared avatar token as an inline width, so the
// selector follows the token instead of pinning a class no one would update.
const GUTTER_SEL = `[style*="width: ${AVATAR_CSS}"]`;
import type { ChatDeliveryView, ChatMessageRow } from "../../stores/chatSessionStore";
import type { RunBlock } from "../../lib/chatTranscript";
import { openAttachedRef } from "../../lib/openWorkspaceRef";

const AGENT = "agent-1";
const SESSION = "chat-1";

// Drill collaborators — Chat → Execute asserts setMode + openSession.
let setModeMock: ReturnType<typeof vi.fn>;
let openSessionMock: ReturnType<typeof vi.fn>;
let seedTitleMock: ReturnType<typeof vi.fn>;

// ── chat-session store ────────────────────────────────────────────────
// `windows` / `sending` / `draft` are read through the hook; the composer
// actions through `getState`. The transcript no longer derives any card/turn
// state client-side (ADR-106 D8/D9), so what is left to pin here is routing:
// which row becomes a block, and what the surface hands it.
let windows: Record<string, unknown>;
// `sending` is the in-flight HTTP window; the view reads one flag per session.
let sendingMap: Record<string, unknown> = {};
// The turn this device sent and has not seen an outcome for (ADR-106 D9). The
// real store writes it from the send's response and clears it on the deadline;
// here it is set directly, because the claim's SHAPE is the store's contract and
// what this file pins is what the surface does with it.
let inflightMap: Record<string, unknown> = {};
let settleTurnMock: ReturnType<typeof vi.fn> = vi.fn();
let drafts: Record<string, unknown> = {};
let availableModels: unknown[] = [];
let sendTextMock: ReturnType<typeof vi.fn> = vi.fn();
let saveDraftMock: ReturnType<typeof vi.fn> = vi.fn();
// Pending "Add to Chat" references the spill landed on the composer, in call
// order (`addAttachedContext(chatSessionId, ref)`).
let attachedRefCalls: unknown[][] = [];

// The chip's click is the dispatcher under test in the attachment case below;
// every other case here never clicks one.
vi.mock("../../lib/openWorkspaceRef", () => ({ openAttachedRef: vi.fn() }));

vi.mock("../../stores/chatSessionStore", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../stores/chatSessionStore")>();
  return {
    ...actual,
    useChatSessionStore: Object.assign(
      (selector: (state: unknown) => unknown) =>
        selector({
          windows,
          sending: sendingMap,
          inflight: inflightMap,
          draft: drafts,
          attachedContext: {},
        }),
      {
        getState: () => ({
          sendText: (...a: unknown[]) => sendTextMock(...(a as [])),
          // The oversize-composer spill reads the surface's own attached-ref
          // list and lands its reference there (`lib/composerSpillSend`);
          // `byAgent` is the surface/mode lookup that picks the workspace.
          byAgent: {},
          addAttachedContext: (...a: unknown[]) => attachedRefCalls.push(a),
          loadOlder: vi.fn().mockResolvedValue(undefined),
          loadNewer: vi.fn().mockResolvedValue(undefined),
          clearLocate: vi.fn(),
          setMode: (...a: unknown[]) => setModeMock(...(a as [])),
          saveDraft: (...a: unknown[]) => saveDraftMock(...(a as [])),
          settleTurn: (...a: unknown[]) => settleTurnMock(...(a as [])),
          upload: vi.fn().mockResolvedValue({ id: "a1", filename: "f", mime: "image/png", size: 1 }),
        }),
      },
    ),
  };
});

// The pushed `session_state` per execution session (design 27 §5.3.2: the
// Runtime owns it, the surface only reads it). The wait line's activity word
// comes from here, so a case that wants the agent to look busy sets it.
let chatStates: Record<string, unknown> = {};

// The host resolve is pinned in its own suite; here it is a plain knob —
// a case sets `hostSessionId` to stand in for "this Chat is bound to that
// execution session" without the hook's HTTP round-trips.
let hostSessionId: string | null = null;
// The Gateway connection state the cold-boot retries arm on; cases flip it
// to "connecting" to stand in for a boot before the Gateway answers.
let gatewayStatus = "connected";
// ADR-085 lifecycle of the mocked agent; the model reads arm on
// "sessions_ready". Cases drop it to "starting" to stand in for the
// bot auto-opened at boot, before its Runtime answers.
let agentLifecycle = "sessions_ready";
vi.mock("../../hooks/useChatHostSessionId", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../hooks/useChatHostSessionId")>();
  return {
    ...actual,
    useChatHostSession: () => ({
      hostSessionId,
      subagentHostId: hostSessionId,
    }),
  };
});

// The agent-config read is gated on the Gateway being up; the cases below
// that exercise the draft-less chip need it connected (the real store's
// initial status is not, and no MQTT lands in a unit test).
vi.mock("../../stores/gatewayStore", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../stores/gatewayStore")>();
  return {
    ...actual,
    useGatewayStore: Object.assign(
      (selector: (s: unknown) => unknown) => selector({ status: gatewayStatus }),
      { getState: () => actual.useGatewayStore.getState() },
    ),
  };
});

// The agent-config read behind the draft-less chip (ADR-110 defaults). The
// real transport is pinned nowhere else; a case sets `agentModelDefaults` to
// stand in for "the agent's config names a new-session model".
let agentModelDefaults:
  | { model: string; provider: string; reasoningEffort?: string }
  | null = null;
let fetchSessionConfigMock: ReturnType<typeof vi.fn> = vi.fn().mockResolvedValue(undefined);
vi.mock("../../lib/session-control", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../lib/session-control")>();
  return {
    ...actual,
    getAgentModelDefaults: () => Promise.resolve(agentModelDefaults),
  };
});

vi.mock("../../stores/chatStore", () => ({
  useChatStore: Object.assign(
    (selector: (state: unknown) => unknown) =>
      selector({ availableModels, providerAccounts: [], agentStates: chatStates }),
    {
      getState: () => ({
        openSession: (...a: unknown[]) => openSessionMock(...(a as [])),
        // No execution session in these cases: the spill's workspace falls back
        // to agent home, which is what a Chat session with no draft pick uses.
        getActiveSessionId: () => null,
        // The host session's config pull the composer fires when the bound
        // execution session's model has not landed in the store yet.
        fetchSessionConfig: (...a: unknown[]) => fetchSessionConfigMock(...(a as [])),
        // Optimistic-title seed (ADR-099): the event-row effect calls this once
        // per resolved exec session; stubbed here — the store's own suite
        // (chatStore.sessionTitle.test.ts) covers its real behaviour.
        seedOptimisticTitle: (...a: unknown[]) => seedTitleMock(...(a as [])),
        resolveQuestion: vi.fn(),
      }),
    },
  ),
}));

// The registry meta the surface reads a responder's face, name and role from.
// `role` is mutable per case: it is what the turn header paints under the name
// (ADR-106 rev. 2026-11-08), and losing it on the way to the header is exactly
// the defect the case below pins.
let agentRole: string | undefined;
vi.mock("../../stores/agentStore", () => ({
  useAgentStore: (selector: (state: unknown) => unknown) =>
    selector({
      agents: {
        [AGENT]: {
          meta: { name: "Agent A", role: agentRole, lifecycle: agentLifecycle },
        },
      },
    }),
}));

vi.mock("../../stores/authStore", () => ({
  useAuthStore: Object.assign(
    (selector: (state: unknown) => unknown) => selector({ accessToken: "tok" }),
    { getState: () => ({ accessToken: "tok" }) },
  ),
}));

vi.mock("../../stores/userProfileStore", () => ({
  useUserProfileStore: (selector: (state: unknown) => unknown) =>
    selector({
      profile: { displayName: "You", backendAvatarUrl: null, backendBuiltinAvatarId: null },
    }),
}));

vi.mock("../../lib/config", () => ({ getGatewayUrl: () => "http://127.0.0.1:1" }));

vi.mock("../../i18n/useTranslation", () => ({
  // Echo keys (with interpolated values appended) so assertions read against
  // the i18n vocabulary directly.
  useTranslation: () => ({
    t: (key: string, vars?: Record<string, unknown>) =>
      vars && Object.keys(vars).length ? `${key}|${Object.values(vars).join("|")}` : key,
    // The real hook returns `{ t, i18n }`; the turn header reads the locale to
    // join a multi-responder name chain, so the fake has to carry it.
    i18n: { language: "zh-CN" },
  }),
}));

// Toolbar / editor deps that pull unrelated stores — neutral stubs.
vi.mock("./ChatPanel", () => ({
  // The reasoning depth now travels WITH the model menu (second-level row), so
  // the stub surfaces it as an attribute — that is what the effort tests read.
  // `data-model` is surfaced for the same reason: which model the chip
  // resolved (draft > bound session > agent config) decides the levels shown.
  ModelMenu: ({ effort, currentModel }: { effort?: string | null; currentModel?: string | null }) => (
    <div data-testid="model-menu" data-effort={effort ?? ""} data-model={currentModel ?? ""} />
  ),
}));
vi.mock("./CodeBlock", () => ({ CodeBlock: () => <div /> }));
vi.mock("../common/UserAvatar", () => ({ UserAvatar: () => <div /> }));
vi.mock("../common/AgentAvatar", () => ({ AgentAvatar: () => <div /> }));
vi.mock("../common/Tooltip", () => ({
  Tooltip: ({ children }: { children?: React.ReactNode }) => <>{children}</>,
}));
// The task list reads the agent store's paging state; its own behaviour is
// pinned in ChatAddressPicker.test.tsx. Here it is a marker so the cases below
// stay about one thing: does the gesture open it.
vi.mock("./ChatAddressPicker", () => ({
  ChatAddressPicker: () => <div data-testid="address-picker" />,
}));
vi.mock("../editor/markdownLinkResolver", () => ({
  handleChatMarkdownLinkClick: vi.fn(),
  markdownUrlTransform: (x: string) => x,
}));


// ADR-135 D25: a run is a delegation bubble — state word + latest answer, no
// fold, no drill, no composer. What the bubble draws is pinned in
// DelegationBubble.test.tsx; here it is a stub that records the wiring this
// file owns: which rows fold into which run, and what the surface hands it.
vi.mock("./ChatRunBubble", () => ({
  ChatRunBubble: (props: {
    block: RunBlock;
    entries: Record<string, unknown>;
    onOpen?: (instanceId: string, execSessionId: string, label?: string) => void;
  }) => (
    <div
      data-testid="run-bubble"
      data-session={`${props.block.instanceId}|${props.block.execSessionId}`}
      data-row={props.block.anchorRow.meta?.message_id}
      data-refs={props.block.rounds.map((r) => r.ref).join(",")}
    >
      <button
        data-testid="bubble-open"
        onClick={() =>
          props.onOpen?.(props.block.instanceId, props.block.execSessionId, "final answer")
        }
      >
        open
      </button>
    </div>
  ),
}));

/** The one row shape a round leaves in the chat: a bodyless pointer (D3). */
function roundRow(
  seq: number,
  execSid = "exec-9",
  round = `r${seq}`,
  inReplyTo = "u1",
): ChatMessageRow {
  return {
    seq,
    ts: seq,
    from: "agent",
    kind: "execution_round",
    body: "",
    to: "user",
    meta: {
      message_id: `round:${execSid}|${round}`,
      agent_instance_id: AGENT,
      agent_session_id: execSid,
      round_id: round,
      in_reply_to: inReplyTo,
    },
  };
}

function notice(
  seq: number,
  meta: Record<string, unknown>,
  delivery?: ChatDeliveryView,
): ChatMessageRow {
  return {
    seq,
    ts: seq,
    from: "agent",
    kind: "system_notice",
    body: "",
    to: "user",
    meta: { message_id: `n${seq}`, ...meta },
    ...(delivery ? { delivery } : {}),
  };
}

/** What the service projects onto an addressing card (design 31 §6): the
 *  answers it offers and whether a round already answered the message it asked
 *  about. The surface renders this verbatim — the raw `meta.options` are no
 *  longer read by any component. */
function cardDelivery(
  options: Array<{ session_id: string; label?: string; status?: string; origin?: string; why?: string }>,
  answered = false,
  allowNewTask = true,
): ChatDeliveryView {
  return {
    answered: false,
    question: { answered, options, ...(allowNewTask ? { allow_new_task: true } : {}) },
  };
}

function windowOf(...rows: ChatMessageRow[]) {
  return {
    [SESSION]: {
      older: [],
      tail: rows,
      tailLoaded: rows.length,
      total: rows.length,
      loadingOlder: false,
    },
  };
}

function userRow(seq: number, body: string, extra?: Record<string, unknown>): ChatMessageRow {
  return {
    seq,
    ts: seq,
    from: "user",
    kind: "user_message",
    body,
    to: "agent",
    meta: { message_id: `u${seq}`, ...(extra ?? {}) },
  };
}

function askCardRow(seq: number): ChatMessageRow {
  const row: ChatMessageRow = {
    seq,
    ts: seq,
    from: "agent",
    // The retired kind: a pre-ADR-106 transcript held the decision card as its
    // own chat row.
    kind: "interaction_request",
    body: "",
    to: "user",
    meta: { message_id: `card${seq}`, agent_session_id: "exec-9" },
  };
  // The card payload rode `meta.interaction`, which the wire type no longer
  // names — so the legacy row is assembled the way the store used to deliver it.
  (row.meta as Record<string, unknown>).interaction = {
    kind: "ask_question",
    request_id: "q1",
    question: "Pick one",
    options: ["A", "B"],
  };
  return row;
}

/** The composer's send button, disabled or not. No `@testing-library/jest-dom`
 *  in this project, so the `disabled` property is read directly (the idiom
 *  `SplashScreen.candidate.test.tsx` uses too). */
function sendDisabled(): boolean {
  return (
    screen.getByRole("button", {
      name: "chatPanel.sendMessage",
    }) as HTMLButtonElement
  ).disabled;
}

describe("AgentChatView event-log wiring", () => {
  beforeEach(() => {
    chatStates = {};
    vi.clearAllMocks();
    sendingMap = {};
    inflightMap = {};
    agentRole = undefined;
    hostSessionId = null;
    gatewayStatus = "connected";
    agentLifecycle = "sessions_ready";
    agentModelDefaults = null;
    setModeMock = vi.fn();
    openSessionMock = vi.fn().mockResolvedValue(undefined);
    seedTitleMock = vi.fn();
    sendTextMock = vi.fn().mockResolvedValue(undefined);
    saveDraftMock = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal(
      "fetch",
      vi.fn().mockRejectedValue(new Error("no network in test")),
    );
  });

  it("renders an execution_round row as a run bubble, addressed to its session (D3/D10)", () => {
    windows = windowOf(userRow(1, "hello there"), roundRow(2));
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);

    // The pointer becomes exactly one bubble carrying the session it belongs to
    // and the round triple it names — D10 makes the chat part of the address,
    // not a filter.
    const block = screen.getByTestId("run-bubble");
    expect(block.getAttribute("data-session")).toBe(`${AGENT}|exec-9`);
    expect(block.getAttribute("data-refs")).toBe(`${AGENT}|exec-9|r2`);
    // ADR-135 D25: a run is a bubble, not a container for the question. The
    // human's row stands on the transcript in its own right — once, and NOT
    // swallowed by the run.
    expect(screen.getAllByText("hello there")).toHaveLength(1);
    expect(
      screen.getByText("hello there").closest('[data-testid="run-bubble"]'),
    ).toBeNull();
  });

  it("the rounds of ONE execution session fold into a single bubble (D3/D4)", () => {
    // A long-lived run leaves a reference row per round in the chat. Those rows
    // are one session's work, so they are one run.
    windows = windowOf(
      userRow(1, "first ask"),
      roundRow(2, "exec-9", "r2", "u1"),
      userRow(3, "second ask"),
      roundRow(4, "exec-9", "r4", "u3"),
    );
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);

    const blocks = screen.getAllByTestId("run-bubble");
    expect(blocks).toHaveLength(1);
    // Both rounds are in it, oldest first, and the bubble sits where the session
    // FIRST appeared: a continuation adds a round without moving the bubble, so
    // the exchange keeps reading as question-then-answer.
    expect(blocks[0]!.getAttribute("data-refs")).toBe(
      `${AGENT}|exec-9|r2,${AGENT}|exec-9|r4`,
    );
    expect(blocks[0]!.getAttribute("data-row")).toBe(`round:exec-9|r2`);
    // Both questions stand on the transcript in their own right.
    expect(screen.getAllByText("first ask")).toHaveLength(1);
    expect(screen.getAllByText("second ask")).toHaveLength(1);
  });

  it("two execution sessions in one chat stay two bubbles, not one merged run", () => {
    // Folding is per SESSION, not per surface: two execution sessions in one chat
    // are two runs and must not merge into one bubble.
    windows = windowOf(
      userRow(1, "to the bug"),
      roundRow(2, "exec-9", "r2", "u1"),
      userRow(3, "to the docs"),
      roundRow(4, "exec-10", "r2", "u3"),
    );
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);

    const blocks = screen.getAllByTestId("run-bubble");
    expect(blocks).toHaveLength(2);
    expect(blocks.map((b) => b.getAttribute("data-session"))).toEqual([
      `${AGENT}|exec-9`,
      `${AGENT}|exec-10`,
    ]);
  });

  it("no chat row paints a decision card or a resolution receipt any more (D8/D12)", () => {
    windows = windowOf(
      userRow(1, "hello there"),
      askCardRow(2),
      userRow(3, "B", { in_reply_to: "card2" }),
      notice(4, { notice_type: "interaction_resolved", in_reply_to: "card2", resolution: "answered" }),
    );
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);

    // The card belongs to the run (the dock carries it). A legacy transcript
    // must not resurrect an actionable card, a quote of the question, or the
    // two receipts that used to narrate the answer.
    expect(screen.queryByText("Pick one")).toBeNull();
    expect(screen.queryByText(/chatView\.(cardAnswered|cardUnanswered)/)).toBeNull();
    expect(document.querySelectorAll('[data-testid="run-bubble"]')).toHaveLength(0);
    // The answer row is a plain human turn — a bubble, not an event line.
    expect(screen.getByText("B")).toBeTruthy();
  });

  it("retired milestones stay history: no line, no bubble, no invented wait (D9/D12)", () => {
    windows = windowOf(
      userRow(1, "hello there"),
      notice(2, { notice_type: "turn_dispatched", in_reply_to: "u1", agent_session_id: "exec-9" }),
      notice(3, { notice_type: "turn_started", in_reply_to: "u1", agent_session_id: "exec-9" }),
      notice(4, {
        notice_type: "turn_routed",
        in_reply_to: "u1",
        agent_session_id: "exec-9",
        turn_mode: "new",
      }),
    );
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);

    expect(screen.queryAllByText(/chatView\.notice\./)).toHaveLength(0);
    // The routing reaction used to be synthesized into an attributed bubble —
    // a milestone is not speech, so nothing re-attributes and no line appears.
    expect(document.querySelector('[data-event-text="turn"]')).toBeNull();
    // D9: an unanswered human row is not evidence that the agent is busy.
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("keeps the blank under the last row INSIDE the scroll container", () => {
    windows = windowOf(userRow(1, "hello there"));
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);

    const space = screen.getByTestId("transcript-bottom-space");
    // The blank is CONTENT: it has to live in the element that scrolls, or
    // the bottom every anchor writes to stays the bottom of the last bubble.
    const viewport = space.closest(".overlay-scrollbar-viewport");
    expect(viewport).toBeTruthy();
    // ...and it must come AFTER the transcript, not before it.
    expect(viewport!.lastElementChild).toBe(space);
  });

  it("an empty chat has no blank to keep", () => {
    windows = windowOf();
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(screen.queryByTestId("transcript-bottom-space")).toBeNull();
  });

  it("the wait line rides this device's in-flight send and nothing else (D9)", () => {
    windows = windowOf(userRow(1, "hello there"), roundRow(2));
    sendingMap = {};
    const { unmount } = render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(screen.queryByRole("status")).toBeNull();
    unmount();

    sendingMap = { [SESSION]: true };
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(screen.getByRole("status")).toBeTruthy();
    // 1:1 names the agent the human is talking to (ADR-100 Rev.2's wording);
    // only the group surface has to stay generic.
    expect(screen.getByText("chatView.notice.pendingTurn|Agent A")).toBeTruthy();
  });

  describe("the wait line says what the agent is doing", () => {
    // Rev. (2026-11-12, the activity word). One sentence for the whole turn is
    // what made a busy agent look slow; the runtime has always pushed the live
    // phase, so the line now reads it. What these cases pin is the honesty
    // rule under the improvement: the word may only come from the run this
    // Chat's own transcript anchors, and never from a session that merely
    // belongs to the same agent.
    const busy = (status: Record<string, unknown>, sid = "exec-9") => ({
      [AGENT]: { sessionStates: { [sid]: { sessionStatus: status } } },
    });

    it("a named dispatch replaces the generic sentence, on the header", () => {
      windows = windowOf(userRow(1, "hello there"), roundRow(2));
      inflightMap = { [SESSION]: { messageId: "u1", at: 1, responders: [AGENT] } };
      chatStates = busy({
        status: "tool_executing",
        detail: { tools: ["memory_recall"] },
      });
      render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
      const header = document.querySelector("[data-turn-header]");
      expect(header).toBeTruthy();
      expect(header!.textContent).toContain("tools.memory_recall.running");
      expect(header!.textContent).not.toContain("chatView.notice.pendingTurnGeneric");
    });

    it("and on the centered line, when no identity resolved", () => {
      windows = windowOf(userRow(1, "hello there"), roundRow(2));
      sendingMap = { [SESSION]: true };
      chatStates = busy({ status: "llm_streaming", detail: { message_id: null } });
      render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
      expect(screen.getByRole("status").textContent).toContain(
        "chatView.activity.composing",
      );
    });

    it("the router-deciding window has no anchor, so it keeps the generic line", () => {
      // The transcript holds no run row yet — the turn may go to a session
      // that does not exist. A word from any other session would be invented.
      windows = windowOf(userRow(1, "hello there"));
      inflightMap = { [SESSION]: { messageId: "u1", at: 1, responders: [AGENT] } };
      chatStates = busy(
        { status: "tool_executing", detail: { tools: ["memory_recall"] } },
        "exec-somewhere-else",
      );
      render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
      const header = document.querySelector("[data-turn-header]");
      expect(header!.textContent).toContain("chatView.notice.pendingTurnGeneric");
      expect(header!.textContent).not.toContain("tools.memory_recall.running");
    });

    it("a session the agent runs for other work is not this turn's activity", () => {
      // The agent's own list can hold a task dispatched from a project group.
      // That run's tool call is a fact about a different conversation, and
      // borrowing its word here would report work this turn never did.
      windows = windowOf(userRow(1, "hello there"), roundRow(2));
      inflightMap = { [SESSION]: { messageId: "u1", at: 1, responders: [AGENT] } };
      chatStates = {
        [AGENT]: {
          sessionStates: {
            "exec-9": { sessionStatus: { status: "idle" } },
            "exec-other": {
              sessionStatus: {
                status: "tool_executing",
                detail: { tools: ["memory_recall"] },
              },
            },
          },
        },
      };
      render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
      const header = document.querySelector("[data-turn-header]");
      expect(header!.textContent).toContain("chatView.notice.pendingTurnGeneric");
      expect(header!.textContent).not.toContain("tools.memory_recall.running");
    });

    it("a dispatch that names nothing falls back without dropping the name", () => {
      // Resume-after-approval cannot say which calls are still in flight. The
      // line must not reuse the previous dispatch's tool, and the 1:1 surface
      // keeps its named sentence.
      windows = windowOf(userRow(1, "hello there"), roundRow(2));
      sendingMap = { [SESSION]: true };
      chatStates = busy({ status: "tool_executing" });
      render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
      expect(screen.getByRole("status").textContent).toContain(
        "chatView.notice.pendingTurn|Agent A",
      );
    });
  });

  it("the claim outliving the POST keeps the line up AND locks the composer (D9)", () => {
    // The window this exists for: the send has returned, the router is still
    // deciding, the Runtime has written nothing. Nothing in the transcript says
    // "busy" — only this device's own send does — and a second send here would
    // race the first turn with no Chat-side queue to absorb it.
    windows = windowOf(userRow(1, "hello there"));
    inflightMap = { [SESSION]: { messageId: "u1", at: 1 } };
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(screen.getByRole("status")).toBeTruthy();
    expect(sendDisabled()).toBe(true);
  });

  it("a claim naming its responder wears the turn header (ADR-106 rev 2026-11-08)", () => {
    // The 1:1 peer is a delivery-decision input, not a transcript inference:
    // once the claim carries it, the wait wears the peer's face and name, and
    // the named centered line steps back — one statement, one shape.
    windows = windowOf(userRow(1, "hello there"));
    inflightMap = { [SESSION]: { messageId: "u1", at: 1, responders: [AGENT] } };
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    const header = document.querySelector("[data-turn-header]");
    expect(header).toBeTruthy();
    expect(header!.textContent).toContain("Agent A");
    expect(header!.textContent).toContain("chatView.notice.pendingTurnGeneric");
    expect(screen.queryByText("chatView.notice.pendingTurn|Agent A")).toBeNull();
    // The lock is the header's to keep — the upgrade changes the shape, not
    // the claim's teeth.
    expect(sendDisabled()).toBe(true);
  });

  it("the turn header carries the agent's role, as the block header will", () => {
    // Same registry meta, same field: the wait line and the block that takes
    // it over must agree on who is speaking, or the role appears only after
    // the handover and the reader sees the header change, not just settle.
    agentRole = "资深工程师";
    windows = windowOf(userRow(1, "hello there"));
    inflightMap = { [SESSION]: { messageId: "u1", at: 1, responders: [AGENT] } };
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    const header = document.querySelector("[data-turn-header]")!;
    expect(header.textContent).toContain("资深工程师");
  });

  it("an unresolvable responder degrades the header to the centered line", () => {
    // A face without a name guesses louder than no face at all: the registry
    // not knowing the id puts the surface back on the old line.
    windows = windowOf(userRow(1, "hello there"));
    inflightMap = { [SESSION]: { messageId: "u1", at: 1, responders: ["ghost-x"] } };
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(document.querySelector("[data-turn-header]")).toBeNull();
    expect(screen.getByRole("status")).toBeTruthy();
  });

  it("the round's reference row settles the claim: line gone, composer live", () => {
    // From here the block narrates the run (D3/D9), so a follow-up is allowed —
    // the execution side has a queue for it, the Chat does not need one.
    // The service answered the human's row with a round: that is the fact the
    // wait line ends on, projected onto the row itself (design 31 §6).
    windows = windowOf(
      {
        ...userRow(1, "hello there"),
        delivery: {
          answered: true,
          answered_by: { message_id: "round:exec-9|r2", kind: "execution_round" },
          target: {
            agent_instance_id: AGENT,
            agent_session_id: "exec-9",
            round_id: "r2",
          },
        },
      },
      roundRow(2, "exec-9", "r2", "u1"),
    );
    inflightMap = { [SESSION]: { messageId: "u1", at: 1 } };
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(screen.queryByRole("status")).toBeNull();
    expect(sendDisabled()).toBe(false);
    // The surface hands the claim back rather than carrying an id the transcript
    // has already answered.
    expect(settleTurnMock).toHaveBeenCalledWith(SESSION, "u1");
  });

  it("a live delivery alert settles the claim too — it is the outcome the human sees", () => {
    // ADR-105 D5 rev. 2026-11-06: a failed send is no longer a receipt ROW, so
    // nothing in the transcript answers the human's message. The failure is
    // served live on that row (`delivery.alert`) and it IS the answer: the send
    // bounced, and leaving the composer locked on it would read as still in
    // flight.
    windows = windowOf({
      ...userRow(1, "hello there"),
      delivery: {
        answered: false,
        alert: { target: AGENT, error_code: "target_not_installed", expires_in: 600 },
      },
    });
    inflightMap = { [SESSION]: { messageId: "u1", at: 1 } };
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(screen.queryByRole("status")).toBeNull();
    expect(sendDisabled()).toBe(false);
  });

  it("a turn whose outcome never lands stops being claimed (deadline)", () => {
    // The store's deadline is what unlocks the composer when a Runtime died
    // between delivery and round open; by then the surface has no claim left,
    // so it must show neither the line nor the lock (pinned store-side in
    // chatSessionStore.test.ts).
    windows = windowOf(userRow(1, "hello there"));
    inflightMap = { [SESSION]: { messageId: "u1", at: 1 } };
    const { rerender } = render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(screen.getByRole("status")).toBeTruthy();
    inflightMap = {};
    rerender(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(screen.queryByRole("status")).toBeNull();
    expect(sendDisabled()).toBe(false);
  });

  it("an addressing question is a card with a header, buttons and one escape (D7)", () => {
    windows = windowOf(
      userRow(1, "which one"),
      notice(
        2,
        { notice_type: "session_choice", in_reply_to: "u1" },
        cardDelivery([
          { session_id: "exec-9", label: "Fix the bug", status: "idle", origin: "existing", why: "same task" },
        ]),
      ),
    );
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    const card = screen.getByTestId("chat-card-options");
    // The question is the card's HEADER, and the candidates below it are
    // buttons — not a bordered box of two text lines, which reads as a disabled
    // field and leaves the human unsure what is clickable.
    expect(card.textContent).toContain("chatView.block.chooseSession");
    expect(card.textContent).toContain("chatView.block.unanswered");
    const option = screen.getByRole("button", { name: /Fix the bug/ });
    expect(option.textContent).toContain("same task");
    // The identity above a standalone card is the ROW's author, never the
    // Chat's peer: this row's `from` carries no catalog metadata in this
    // fixture, so it paints the raw id — what it must not do is borrow the
    // Chat agent's face and speak under a name that never asked.
    expect(screen.queryByText("Agent A")).toBeNull();
    // D6's cheap escape rides in the same card, as a footer action rather than a
    // second candidate of equal weight.
    expect(screen.getByRole("button", { name: "chatView.block.newTask" })).toBeTruthy();
  });

  it("answering the card re-delivers the human's own words with the chosen address (D6)", async () => {
    windows = windowOf(
      { ...userRow(1, "which one"), attachment_ids: ["f1"] },
      notice(
        2,
        { notice_type: "session_choice", in_reply_to: "u1" },
        cardDelivery([{ session_id: "exec-9", label: "Fix the bug", status: "idle", origin: "existing" }]),
      ),
    );
    // The words and the files come from the SERVICE now (design 31 §6): the
    // surface no longer rebuilds them from the rows it happens to have loaded,
    // which is what made a card older than the window unanswerable.
    vi.stubGlobal(
      "fetch",
      // Only the card-answer route answers; everything else keeps the file's
      // default "no network in test" so an unrelated background read stays
      // inconclusive rather than parsing a card answer as its own payload.
      vi.fn().mockImplementation((url: string) =>
        String(url).endsWith("/answer")
          ? Promise.resolve({
              status: 200,
              ok: true,
              json: async () => ({
                agent_id: "agent",
                message_id: "u1",
                text: "which one",
                attachment_ids: ["f1"],
                refs: [],
              }),
            })
          : Promise.reject(new Error("no network in test")),
      ),
    );
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    fireEvent.click(screen.getByRole("button", { name: "Fix the bug" }));
    await waitFor(() => expect(sendTextMock).toHaveBeenCalled());
    // One message, not two: the re-delivery carries the ORIGINAL row id, so the
    // store dedupes it instead of narrating the decision as a new utterance.
    // The trailing list is the claim's expected responders — in a 1:1 chat
    // that is its peer (ADR-106 revision 2026-11-08, the turn header).
    expect(sendTextMock).toHaveBeenCalledWith(SESSION, "which one", undefined, undefined, ["f1"], {
      targetSession: "exec-9",
      messageId: "u1",
    }, [AGENT]);
  });

  it("docks the run's question at the bottom, over the composer's edge (ADR-106 rev 2026-11-11)", () => {
    // The run is anchored where its exchange STARTED, so a question drawn at
    // its tail could sit hundreds of rows above the composer, in a transcript
    // that does not scroll on its own: the human typed at the bottom and saw
    // nothing happen. The dock parks the question over the composer's edge —
    // the bubble itself never draws it (D25: a bubble is state + answer only).
    windows = windowOf(
      userRow(1, "继续刚才那个"),
      roundRow(2),
      notice(
        3,
        { notice_type: "confirm_continue" },
        cardDelivery([{ session_id: "exec-9", label: "Fix the bug", status: "idle" }]),
      ),
    );
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    const dock = screen.getByTestId("chat-ask-dock");
    expect(dock.textContent).toContain("chatView.block.confirmSession");
    // The card in the dock is the shared one, with its own answer path.
    expect(dock.querySelector('[data-testid="chat-card-options"]')).not.toBeNull();
    expect(screen.getByRole("button", { name: /Fix the bug/ })).toBeTruthy();
    // The dock is not a transcript line: it names the agent asking, but wears
    // no 40px gutter of its own.
    expect(dock.querySelector('[data-testid="chat-card-author"]')).not.toBeNull();
    expect(dock.querySelector(GUTTER_SEL)).toBeNull();
  });

  it("a standalone question card stays a transcript line — the dock is for the run's own question", () => {
    // The multi-candidate card (D6 level 3) has no one run to belong to, so it
    // keeps standing where it arrived, with the agent's face over it. Only the
    // run's own question (level 5) is docked.
    windows = windowOf(
      userRow(1, "which one"),
      notice(
        2,
        { notice_type: "session_choice", in_reply_to: "u1" },
        cardDelivery([{ session_id: "exec-9", label: "Fix the bug", status: "idle" }]),
      ),
    );
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(screen.queryByTestId("chat-ask-dock")).toBeNull();
    expect(screen.getByTestId("chat-card-options")).toBeTruthy();
  });

  it("an answered card leaves the transcript to the round's block", () => {
    // The round IS the answer (D3), and the SERVICE says so through
    // `question.answered`. The card then paints nothing: it was a question, and
    // the block below already names the session, its rounds and a way in. A
    // disabled row of buttons kept the offer on screen; a receipt line repeated
    // the block. Neither is a record of the conversation.
    windows = windowOf(
      userRow(1, "which one"),
      notice(
        2,
        { notice_type: "session_choice", in_reply_to: "u1" },
        {
          answered: false,
          question: {
            answered: true,
            options: [
              { session_id: "exec-9", label: "Fix the bug", status: "idle", origin: "existing" },
            ],
            allow_new_task: true,
          },
        },
      ),
      roundRow(3),
    );
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(screen.queryByTestId("chat-card-options")).toBeNull();
    expect(screen.queryByTestId("chat-card-answered")).toBeNull();
    expect(screen.queryByRole("button", { name: /Fix the bug/ })).toBeNull();
    expect(sendTextMock).not.toHaveBeenCalled();
  });

  it("the Router's own answer is an attributed bubble (D12)", () => {
    // Only a reply that opened no run is written as `agent_message` now, so it
    // is the agent's speech: avatar, name, bubble.
    windows = windowOf(
      userRow(1, "do the thing"),
      {
        seq: 2,
        ts: 2,
        from: "agent",
        kind: "agent_message",
        body: "here you go",
        to: "user",
        meta: { message_id: "a2", in_reply_to: "u1" },
      },
    );
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);

    expect(screen.getByText("here you go")).toBeTruthy();
    expect(screen.getByText("Agent A")).toBeTruthy();
    expect(screen.queryAllByTestId("run-bubble")).toHaveLength(0);
  });

  it("a bodyless Router answer still states something, not a blank bubble", () => {
    windows = windowOf(
      userRow(1, "do the thing"),
      {
        seq: 2,
        ts: 2,
        from: "agent",
        kind: "agent_message",
        body: "",
        to: "user",
        meta: { message_id: "a2", in_reply_to: "u1" },
      },
    );
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(screen.getByText("chatView.emptyAnswer")).toBeTruthy();
  });

  it("a run is exactly one bubble — no drill, no milestone line (D3/D8/D25)", () => {
    windows = windowOf(
      userRow(1, "fix this bug"),
      notice(2, { notice_type: "turn_started", in_reply_to: "u1", agent_session_id: "exec-9" }),
      roundRow(3),
    );
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);

    // The answer is not a chat row any more: it is the bubble's summary, read
    // off the projection. One run, one bubble — the way in is a click on the
    // bubble itself, not an action row beside it.
    expect(screen.getAllByTestId("run-bubble")).toHaveLength(1);
    expect(screen.getAllByTestId("bubble-open")).toHaveLength(1);
    expect(screen.queryByText("chatView.notice.turnStarted")).toBeNull();
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("clicking a run bubble jumps to the primary Execute Session tab", () => {
    windows = windowOf(userRow(1, "fix this bug"), roundRow(2));
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);

    fireEvent.click(screen.getByTestId("bubble-open"));
    // Same path as clicking an exec tab in SessionTabBar — not a RO capsule.
    expect(setModeMock).toHaveBeenCalledWith(AGENT, "exec");
    expect(openSessionMock).toHaveBeenCalledWith(AGENT, "exec-9");
  });

  it("seeds the optimistic exec title off the round's trigger row (ADR-099)", async () => {
    // The reference row is the first durable place the exec session id appears,
    // and its `in_reply_to` names the human message that opened the run.
    windows = windowOf(userRow(1, "fix this bug"), roundRow(2));
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    await waitFor(() =>
      expect(seedTitleMock).toHaveBeenCalledWith(AGENT, "exec-9", "fix this bug"),
    );
  });
});

// Regression: the composer used to resolve the effort label inline as
// `draft.reasoning_effort ?? default_reasoning_effort ?? null`, skipping the
// "reasoning-capable -> auto" level that resolveDefaultReasoningEffort (and
// the backend) apply. A custom-provider model with capabilities but no
// configured default therefore showed no toggle on the Chat surface while
// the execution surface showed one.
describe("AgentChatView reasoning-effort toggle", () => {
  beforeEach(() => {
    windows = {};
    drafts = { [SESSION]: { model: "qwen3.8-flash", provider: "custom-loostone" } };
    availableModels = [];
    setModeMock = vi.fn();
    openSessionMock = vi.fn().mockResolvedValue(undefined);
    sendTextMock = vi.fn().mockResolvedValue(undefined);
    hostSessionId = null;
    gatewayStatus = "connected";
    agentLifecycle = "sessions_ready";
    agentModelDefaults = null;
    chatStates = {};
    fetchSessionConfigMock = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new Error("no network in test")));
  });

  it("shows the depth for a reasoning-capable model with no default effort", () => {
    availableModels = [{ name: "qwen3.8-flash", provider: "custom-loostone", reasoning: true }];
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(screen.getByTestId("model-menu").getAttribute("data-effort")).toBe("auto");
  });

  it("shows the depth when the model has a configured default effort", () => {
    availableModels = [
      { name: "qwen3.8-flash", provider: "custom-loostone", reasoning: true, default_reasoning_effort: "medium" },
    ];
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(screen.getByTestId("model-menu").getAttribute("data-effort")).toBe("medium");
  });

  // Field regression (Ponytail.TB.Dev): the chat draft still named the model
  // id the provider had before the rename (`deepseek-v4.1-flash`, no
  // inventory entry). It shadowed the agent default and — capability lookup
  // keyed on the name — the reasoning control vanished entirely: the chat
  // menu showed a model with no slider while the execution menu showed one.
  it("ignores a draft model the inventory no longer lists", async () => {
    drafts = {
      [SESSION]: {
        model: "deepseek-v4.1-flash",
        provider: "custom-qwenai",
        reasoning_effort: "high",
        workspace: "/w",
      },
    };
    agentModelDefaults = {
      model: "deepseek-v4.1-flash-1214",
      provider: "custom-qwenai",
      reasoningEffort: "medium",
    };
    availableModels = [
      {
        name: "deepseek-v4.1-flash-1214",
        provider: "custom-qwenai",
        reasoning: true,
        default_reasoning_effort: "medium",
      },
    ];
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    await waitFor(() =>
      expect(screen.getByTestId("model-menu").getAttribute("data-model")).toBe(
        "deepseek-v4.1-flash-1214",
      ),
    );
    expect(screen.getByTestId("model-menu").getAttribute("data-effort")).toBe(
      "medium",
    );
    // And the stale pick is written back, not only hidden: the session row's
    // `session_config`, the chips and the seed a turn carries stay one fact.
    await waitFor(() =>
      expect(saveDraftMock).toHaveBeenCalledWith(AGENT, { workspace: "/w" }),
    );
    expect(saveDraftMock).toHaveBeenCalledTimes(1);
  });

  it("shows no depth for a model that does not support reasoning", () => {
    availableModels = [{ name: "qwen3.8-flash", provider: "custom-loostone", reasoning: false }];
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(screen.getByTestId("model-menu").getAttribute("data-effort")).toBe("");
  });

  // Regression: with no draft pick the chip resolved its model from
  // `GET /api/agents/{id}/model`, a stub empty since ADR-033 — so a fresh
  // Chat session showed a plain model list while its own execution session
  // showed the reasoning slider. The chip now mirrors the bound session's
  // live config first, then the agent's ADR-110 new-session defaults.
  it("mirrors the bound execution session's model and depth with no draft", () => {
    drafts = {};
    hostSessionId = "exec-9";
    chatStates = {
      [AGENT]: {
        sessionStates: {
          "exec-9": {
            model: "glm-5.4",
            provider: "custom-loostone",
            reasoningEffort: "high",
          },
        },
      },
    };
    availableModels = [{ name: "glm-5.4", provider: "custom-loostone", reasoning: true }];
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    const menu = screen.getByTestId("model-menu");
    expect(menu.getAttribute("data-model")).toBe("glm-5.4");
    expect(menu.getAttribute("data-effort")).toBe("high");
  });

  it("pulls the bound session's config once when it has not landed", () => {
    drafts = {};
    hostSessionId = "exec-9";
    chatStates = { [AGENT]: { sessionStates: { "exec-9": {} } } };
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(fetchSessionConfigMock).toHaveBeenCalledWith(AGENT, "exec-9");
  });

  it("re-arms the host config fetch when the agent reaches sessions_ready", () => {
    // Fresh boot with this bot auto-opened: the mount-time pull fires while
    // its lifecycle is still `starting` and fails; without re-arming on the
    // ADR-085 flip, the reasoning row stayed hidden until an
    // execution-surface visit happened to hydrate the same session.
    drafts = {};
    agentLifecycle = "starting";
    hostSessionId = "exec-9";
    chatStates = { [AGENT]: { sessionStates: { "exec-9": {} } } };
    const { rerender } = render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(fetchSessionConfigMock).not.toHaveBeenCalled();
    agentLifecycle = "sessions_ready";
    rerender(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(fetchSessionConfigMock).toHaveBeenCalledWith(AGENT, "exec-9");
  });

  it("uses the agent's new-session defaults when there is no host session", async () => {
    drafts = {};
    agentModelDefaults = {
      model: "qwen3.8-flash",
      provider: "custom-loostone",
      reasoningEffort: "medium",
    };
    availableModels = [{ name: "qwen3.8-flash", provider: "custom-loostone", reasoning: true }];
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    // The config read resolves asynchronously, like the HTTP it replaces.
    await waitFor(() =>
      expect(screen.getByTestId("model-menu").getAttribute("data-effort")).toBe("medium"),
    );
    expect(screen.getByTestId("model-menu").getAttribute("data-model")).toBe("qwen3.8-flash");
  });

  it("a draft model pick does not inherit the host session's depth", () => {
    // The draft names a different model; `high` was the level of the model
    // the host session runs, and may not exist on the picked one.
    hostSessionId = "exec-9";
    chatStates = {
      [AGENT]: {
        sessionStates: {
          "exec-9": { model: "glm-5.4", provider: "custom-loostone", reasoningEffort: "high" },
        },
      },
    };
    availableModels = [
      { name: "glm-5.4", provider: "custom-loostone", reasoning: true },
      { name: "qwen3.8-flash", provider: "custom-loostone", reasoning: true },
    ];
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    const menu = screen.getByTestId("model-menu");
    expect(menu.getAttribute("data-model")).toBe("qwen3.8-flash");
    expect(menu.getAttribute("data-effort")).toBe("auto");
  });

  it("a non-reasoning host model shows no depth even if the agent config has one", () => {
    drafts = {};
    hostSessionId = "exec-9";
    chatStates = {
      [AGENT]: {
        sessionStates: {
          "exec-9": { model: "plain-chat", provider: "custom-loostone", reasoningEffort: null },
        },
      },
    };
    agentModelDefaults = { model: "x", provider: "y", reasoningEffort: "medium" };
    availableModels = [{ name: "plain-chat", provider: "custom-loostone", reasoning: false }];
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(screen.getByTestId("model-menu").getAttribute("data-effort")).toBe("");
  });
});

// The `@` gesture on the 1:1 composer (ADR-106 D7). It used to advertise
// "Enter to send, Shift+Enter for a new line" — mechanics every IM user already
// knows — while the one thing this surface actually offers (name the task the
// message continues) was reachable only through an unlabeled toolbar glyph.
// That glyph is gone: typing `@` is the gesture, and the composer hint is
// where it is advertised.
describe("AgentChatView `@` composer gesture", () => {
  beforeEach(() => {
    windows = {};
    drafts = {};
    availableModels = [];
    setModeMock = vi.fn();
    openSessionMock = vi.fn().mockResolvedValue(undefined);
    sendTextMock = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new Error("no network in test")));
  });

  const composer = () =>
    screen.getByPlaceholderText("chatView.address.composerHint") as HTMLTextAreaElement;

  it("advertises the `@` gesture where the Enter hint used to be", () => {
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(composer()).toBeTruthy();
  });

  // Regression: the text row was flipped to `items-center`, so a wrapped draft
  // floated `+` and send into the middle of the block. The field is one line
  // tall when empty, so the flip is invisible at rest and nothing else catches
  // it — the row must stay bottom-aligned (`items-end`) for the circles to hold
  // their place while the field grows upward.
  it("pins the + / send circles to the row's bottom edge", () => {
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    expect(composer().closest(".items-end")).toBeTruthy();
  });

  it("typing `@` opens the task list and writes nothing into the draft", () => {
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    const ta = composer();
    expect(screen.queryByTestId("address-picker")).toBeNull();
    // `fireEvent` returns false once a handler cancels the default action —
    // here that cancellation IS the contract: the `@` must not land in the body,
    // because the address rides the chip above the composer instead.
    expect(fireEvent.keyDown(ta, { key: "@" })).toBe(false);
    expect(screen.getByTestId("address-picker")).toBeTruthy();
    expect(ta.value).toBe("");
  });

  it("leaves a mid-word `@` alone, so an email address stays an email", () => {
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    const ta = composer();
    fireEvent.change(ta, { target: { value: "mail me at nick" } });
    ta.setSelectionRange(ta.value.length, ta.value.length);
    expect(fireEvent.keyDown(ta, { key: "@" })).toBe(true);
    expect(screen.queryByTestId("address-picker")).toBeNull();

    // Same key after a space is a word opening, so it is the gesture again.
    fireEvent.change(ta, { target: { value: "mail me at " } });
    ta.setSelectionRange(ta.value.length, ta.value.length);
    expect(fireEvent.keyDown(ta, { key: "@" })).toBe(false);
    expect(screen.getByTestId("address-picker")).toBeTruthy();
  });

  it("does not hijack `@` while an IME is still composing it", () => {
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    const ta = composer();
    expect(
      fireEvent.keyDown(ta, { key: "@", isComposing: true }),
    ).toBe(true);
    expect(screen.queryByTestId("address-picker")).toBeNull();
  });

  it("no longer offers a toolbar button for it", () => {
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    // One gesture only: typing `@`. The button was removed with its label.
    expect(screen.queryByLabelText("chatView.address.pick")).toBeNull();
  });

  it("anchors the list to the composer, not the toolbar", () => {
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    fireEvent.keyDown(screen.getByRole("textbox"), {
      key: "@",
      target: { selectionStart: 0 },
    });
    const typed = screen.getByTestId("address-picker");
    expect(typed.closest('[data-toolbar-cluster="right"]')).toBeNull();
  });

  it("the composer's left control is the `+` menu, and it has no Skills entry", () => {
    // One menu, two surfaces: the Chat composer shows the exec composer's
    // `+`, but every switch in it edits the AGENT layer (there is no session
    // tool policy on a Chat surface), and skills have no agent-level setting
    // at all — so that row must not be offered.
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    fireEvent.click(screen.getByLabelText("chatPanel.plusMenu"));
    expect(screen.queryByText("chatPanel.plusSkills")).toBeNull();
    expect(screen.getByText("chatPanel.plusBuiltinTools")).toBeTruthy();
    expect(screen.getByText("chatPanel.plusMcp")).toBeTruthy();
    expect(screen.getByText("chatPanel.plusAttachments")).toBeTruthy();
    expect(screen.getByText("chatPanel.plusNewSession")).toBeTruthy();
  });

  it("the workspace-ref banner a turn carried opens its file (D12 Rev. 2026-11)", () => {
    // The reported defect: in the execution session the banner hanging off a
    // message opened the file, in the Chat session it only painted. Same chip
    // frame, same glyph, same dispatcher — the difference was that the label
    // had no path to resolve. It has one now.
    windows = windowOf(
      userRow(1, "look at this", {
        exec_attachments: [
          { filename: "src/main.rs", kind: "attached_file", absPath: "E:/ws/src/main.rs" },
        ],
      }),
    );
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    fireEvent.click(screen.getByRole("button", { name: "src/main.rs" }));
    expect(openAttachedRef).toHaveBeenCalledWith({
      item: { type: "attached_file", absPath: "E:/ws/src/main.rs", name: "src/main.rs" },
      agentId: AGENT,
      currentWorkspaceId: "",
    });
  });
});

describe("AgentChatView oversize composer text", () => {
  // 400 lines of "log line" is ~3.6 KB — a paste, not an instruction. The bug
  // behind this suite: the composer handed it to the turn verbatim and the
  // model's context was gone before the agent answered.
  const big = "log line\n".repeat(400);

  beforeEach(() => {
    windows = {};
    drafts = {};
    availableModels = [];
    attachedRefCalls = [];
    setModeMock = vi.fn();
    openSessionMock = vi.fn().mockResolvedValue(undefined);
    sendTextMock = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new Error("no network in test")));
  });

  const composer = () =>
    screen.getByPlaceholderText("chatView.address.composerHint") as HTMLTextAreaElement;

  const send = () =>
    fireEvent.click(screen.getByRole("button", { name: "chatPanel.sendMessage" }));

  it("sends an ordinary message exactly as typed — no file, no reference", async () => {
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    fireEvent.change(composer(), { target: { value: "跑一下测试" } });
    send();

    await waitFor(() => expect(sendTextMock).toHaveBeenCalled());
    expect(sendTextMock.mock.calls[0][1]).toBe("跑一下测试");
    expect(attachedRefCalls).toHaveLength(0);
    // No workspace write was attempted. (`fetch` itself is also used by the
    // usage badge, so the assertion is about THIS route, not the stub.)
    expect(fetch).not.toHaveBeenCalledWith(
      expect.stringContaining("/workspaces/file"),
      expect.anything(),
    );
  });

  it("a message past the threshold becomes a .tmp workspace file the turn references", async () => {
    // Route-aware: only the workspace write answers (the usage badge reads
    // `fetch` too, and feeding it a create payload breaks its own parser).
    vi.stubGlobal(
      "fetch",
      vi.fn().mockImplementation((url: string) =>
        String(url).includes("/workspaces/file")
          ? Promise.resolve({
              ok: true,
              status: 200,
              json: async () => ({ created: true, absPath: "E:/ws/.tmp/chat-input-x.md" }),
            })
          : Promise.reject(new Error("no network in test")),
      ),
    );
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    fireEvent.change(composer(), { target: { value: big } });
    send();

    await waitFor(() => expect(sendTextMock).toHaveBeenCalled());
    // The file carries the words; the turn carries a line telling the agent to
    // read it. Nothing of the paste rides the message.
    const sent = sendTextMock.mock.calls[0][1] as string;
    expect(sent).not.toContain("log line");
    expect(sent).toContain(".tmp/chat-input-");
    // ... and the reference is the ordinary "Add to Chat" arm, so the chip on
    // the row can open the file and the agent can read it with its own tools.
    expect(attachedRefCalls).toHaveLength(1);
    const [refSessionId, ref] = attachedRefCalls[0] as [
      string,
      { type: string; absPath: string; name: string },
    ];
    expect(refSessionId).toBe(SESSION);
    expect(ref.type).toBe("file");
    expect(ref.absPath).toBe("E:/ws/.tmp/chat-input-x.md");
    expect(ref.name).toMatch(/\.md$/);
  });

  it("fails open: a refused workspace write still sends the human's words", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockImplementation((url: string) =>
        String(url).includes("/workspaces/file")
          ? Promise.resolve({ ok: false, status: 500, text: async () => "boom" })
          : Promise.reject(new Error("no network in test")),
      ),
    );
    render(<AgentChatView agentId={AGENT} sessionId={SESSION} />);
    fireEvent.change(composer(), { target: { value: big } });
    send();

    await waitFor(() => expect(sendTextMock).toHaveBeenCalled());
    // The composer trims; everything the human typed still arrives.
    expect(sendTextMock.mock.calls[0][1]).toBe(big.trim());
    expect(attachedRefCalls).toHaveLength(0);
  });
});
