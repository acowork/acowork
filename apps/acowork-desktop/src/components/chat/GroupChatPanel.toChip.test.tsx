// @vitest-environment jsdom
/**
 * Every group row bound to an execution session paints a "TO <name>" capsule
 * naming its counterparty, so the reader can pair a user message with the
 * agent it reaches (and an agent reply with the initiator it answers) without
 * digging through history. The target is read straight off the durable row:
 *   1. `user_message` → `to` (PM dispatch, pinned execution-session turn);
 *   2. an @-fan-out broadcast leaves `to` empty and lists the woken agents in
 *      `meta.mentions` → one capsule per target;
 *   3. `agent_message` → `to` (the initiator it answers);
 *   4. no address (empty `to`, no mentions) → no capsule.
 *
 * Mock harness mirrors `GroupChatPanel.taskChip.test.tsx`.
 *
 * Virtualization contract (this file's transcript is real, not stubbed):
 * `VirtualRowList` mounts only the rows the viewport can hold, and the
 * viewport is the scroll container the surface captures through
 * `useStickToBottom`'s callback ref, merged into a stable `setViewport`.
 * Two rules follow. (1) jsdom has no layout, so geometry comes from
 * `src/test/setup.ts` (600x800 on every element) — the virtualizer then
 * behaves as it does in the browser. (2) `lib/stickToBottom` is NOT mocked
 * here: a stub that hands back a fresh `{ current: null }` (or a new arrow)
 * on every render changes `setViewport`'s identity, React detaches and
 * re-attaches the viewport node on each commit, and the virtualizer's
 * `_willUpdate` only ever observes `null` — zero rows, and every `findBy…`
 * below fails on an empty transcript. Row CONTENT stubs (avatars, tooltips,
 * markdown, CodeBlock, ModelMenu) stay exactly as they were.
 */
import { render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { GroupChatPanel } from "./GroupChatPanel";
import type { ChatMessageRow } from "../../stores/chatSessionStore";

const AGENT_A = "agent-a";
const AGENT_B = "agent-b";
const ME = "user-me";
const GROUP = "group-1";

let tail: ChatMessageRow[];

vi.mock("@tauri-apps/api/core", () => ({ convertFileSrc: (x: string) => x }));

vi.mock("../../stores/chatSessionStore", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../stores/chatSessionStore")>();
  return {
    ...actual,
    useChatSessionStore: Object.assign(
      (selector: (state: unknown) => unknown) =>
        selector({
          windows: {
            [GROUP]: { older: [], tail, tailLoaded: tail.length, total: tail.length, loadingOlder: false },
          },
          sending: {},
          inflight: {},
        }),
      {
        getState: () => ({
          setMode: vi.fn(),
          sendGroupText: vi.fn().mockResolvedValue(true),
          loadOlder: vi.fn().mockResolvedValue(undefined),
          upload: vi.fn().mockResolvedValue({ id: "a1", filename: "f", mime: "image/png", size: 1 }),
        }),
      },
    ),
  };
});

vi.mock("../../stores/chatStore", () => ({
  useChatStore: Object.assign(
    (selector: (state: unknown) => unknown) => selector({ agentStates: {} }),
    { getState: () => ({ openSession: vi.fn() }) },
  ),
}));

vi.mock("../../stores/agentStore", () => ({
  useAgentStore: Object.assign(
    (selector: (state: unknown) => unknown) =>
      selector({
        agents: {
          [AGENT_A]: { meta: { name: "Agent A" } },
          [AGENT_B]: { meta: { name: "Agent B" } },
        },
      }),
    { getState: () => ({ selectAgent: vi.fn() }) },
  ),
}));

vi.mock("../../stores/projectGroupStore", () => ({
  useProjectGroupStore: (selector: (state: unknown) => unknown) =>
    selector({
      activeGroupId: GROUP,
      groups: [
        {
          session_id: GROUP,
          kind: "project_group",
          title: "Group",
          participants: [
            { id: ME, identity: "human" },
            { id: AGENT_A, identity: "agent" },
            { id: AGENT_B, identity: "agent" },
          ],
        },
      ],
    }),
}));

vi.mock("../../stores/authStore", () => ({
  useAuthStore: Object.assign(
    (selector: (state: unknown) => unknown) => selector({ account: { user_id: ME } }),
    { getState: () => ({ accessToken: "tok" }) },
  ),
}));

vi.mock("../../stores/userProfileStore", () => ({
  useUserProfileStore: (selector: (state: unknown) => unknown) =>
    selector({ profile: { displayName: "You", backendAvatarUrl: null, backendBuiltinAvatarId: null } }),
}));

vi.mock("../../lib/auth-api", () => ({
  // The human participant resolves through the account directory, same as prod.
  fetchDirectory: vi
    .fn()
    .mockResolvedValue([{ user_id: "user-me", username: "you", display_name: "You" }]),
}));
vi.mock("../../lib/config", () => ({ getGatewayUrl: () => "http://127.0.0.1:1" }));
// Echo the key and the interpolated name so assertions see both.
vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({
    t: (key: string, opts?: Record<string, unknown>) =>
      opts && "name" in opts ? `${key}:${opts.name}` : key,
  }),
}));

vi.mock("../common/AgentAvatar", () => ({ AgentAvatar: () => <div /> }));
vi.mock("../common/UserAvatar", () => ({ UserAvatar: () => <div /> }));
vi.mock("../common/Tooltip", () => ({
  Tooltip: ({ children }: { children?: React.ReactNode }) => <>{children}</>,
}));
vi.mock("./CodeBlock", () => ({ CodeBlock: () => <div /> }));
vi.mock("../editor/markdownLinkResolver", () => ({
  handleChatMarkdownLinkClick: vi.fn(),
  markdownUrlTransform: (x: string) => x,
}));

function row(seq: number, over: Partial<ChatMessageRow>): ChatMessageRow {
  return {
    seq,
    ts: seq,
    from: ME,
    kind: "user_message",
    body: "hello",
    to: "",
    meta: { message_id: `m${seq}` },
    ...over,
  };
}

describe("GroupChatPanel TO capsule", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new Error("no network in test")));
  });

  it("user_message addresses the target in `to` (PM dispatch / pinned turn)", () => {
    tail = [row(1, { to: AGENT_A })];
    render(<GroupChatPanel />);
    expect(screen.getByText("groupChat.toChip")).toBeTruthy();
    expect(screen.getByText("Agent A")).toBeTruthy();
  });

  it("@-fan-out broadcast shows one capsule per mentioned agent", () => {
    tail = [row(1, { to: "", meta: { message_id: "m1", mentions: [AGENT_A, AGENT_B] } })];
    render(<GroupChatPanel />);
    expect(screen.getByText("Agent A")).toBeTruthy();
    expect(screen.getByText("Agent B")).toBeTruthy();
    expect(screen.getAllByText("groupChat.toChip").length).toBe(2);
  });

  it("agent_message addresses the initiator it answers in `to`", () => {
    tail = [row(1, { from: AGENT_A, kind: "agent_message", to: AGENT_B })];
    render(<GroupChatPanel />);
    expect(screen.getByText("Agent B")).toBeTruthy();
  });

  it("agent_message addresses me by my profile name, not my raw id", () => {
    // The directory endpoint excludes the caller, so a reply addressed to me
    // must resolve through the live profile, never the uuid fallback.
    tail = [row(1, { from: AGENT_A, kind: "agent_message", to: ME })];
    render(<GroupChatPanel />);
    expect(screen.getByText("You")).toBeTruthy();
  });

  it("execution-session echo row (empty `to`) names the trigger's sender", () => {
    tail = [
      row(1, { from: ME, kind: "user_message", to: AGENT_A, meta: { message_id: "u1" } }),
      row(2, {
        from: AGENT_A,
        kind: "agent_message",
        to: "",
        body: "answer",
        meta: { message_id: "exec:a1", in_reply_to: "u1" },
      }),
    ];
    render(<GroupChatPanel />);
    // The echo row's chip resolves the trigger (u1)'s sender — me — by name.
    expect(screen.getAllByText("You").length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText("groupChat.toChip").length).toBeGreaterThanOrEqual(2);
  });

  it("paints no capsule when the row carries no address", () => {
    tail = [row(1, { to: "" })];
    render(<GroupChatPanel />);
    expect(screen.queryByText(/groupChat\.toChip/)).toBeNull();
  });

  it("agent_message with mentions paints one capsule per mention, not only `to`", () => {
    // ADR-138 §8 #1 (plan §10-6): a collaboration-topic row names everybody it
    // addressed in `mentions` and ALSO carries `to` — the row answers the human
    // who opened the topic. Reading `to` first paints one capsule and throws
    // the rest of the roster away, which is exactly the regression this pins.
    tail = [
      row(1, {
        from: AGENT_A,
        kind: "agent_message",
        to: ME,
        meta: { message_id: "m1", mentions: [AGENT_A, AGENT_B] },
      }),
    ];
    render(<GroupChatPanel />);
    // `Agent A` is both the sender's name and a capsule — the capsule count is
    // what proves the roster survived.
    expect(screen.getAllByText("Agent A").length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText("Agent B")).toBeTruthy();
    expect(screen.getAllByText("groupChat.toChip").length).toBe(2);
  });
});

/**
 * ADR-138 §8: a collaboration topic is drawn from the transcript alone
 * (`meta.panel_root` / `meta.panel_close`) — the host is the opening row's
 * first mention, the round is a count of the host's own rows, and the close
 * control belongs to the topic's initiator only. Every label here is derived,
 * so this pins the derivation: nothing is stored and nothing is fetched.
 */
describe("GroupChatPanel collaboration topic", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new Error("no network in test")));
  });

  const root = (seq = 1) =>
    row(seq, {
      from: ME,
      to: "",
      meta: { message_id: "m1", panel_root: "m1", mentions: [AGENT_A, AGENT_B] },
    });
  const hostRow = (seq: number, over: Partial<ChatMessageRow> = {}) =>
    row(seq, {
      from: AGENT_A,
      kind: "agent_message",
      to: ME,
      body: "这是主持人的话",
      meta: { message_id: `m${seq}`, panel_root: "m1", mentions: [] },
      ...over,
    });

  it("labels the topic, marks the host row and counts its rounds", () => {
    tail = [root(), hostRow(2)];
    render(<GroupChatPanel />);
    // The topic pill names the host, so two interleaved topics stay readable —
    // every row of the topic carries it (both rows here).
    expect(screen.getAllByText("groupChat.panelTopic:Agent A").length).toBe(2);
    // The host badge sits by the name; the round is derived from the host's
    // own rows (there is no cap to reach).
    expect(screen.getAllByTestId("panel-host-badge").length).toBe(1);
    expect(screen.getAllByText("groupChat.panelRound").length).toBe(1);
    // §8 #4: the sender must SEE that only the first name hosts — one capsule
    // says 主持, the others say 参与, and the host row's badge says 主持 too.
    expect(screen.getAllByText("groupChat.panelHost").length).toBe(2);
    expect(screen.getAllByText("groupChat.panelParticipant").length).toBe(1);
    // The opening row is mine and the topic is open → the close control exists.
    expect(screen.getAllByTestId("panel-close-button").length).toBe(1);
  });

  it("disables the close control while the request it wrote is unanswered", () => {
    // The request is a durable row of its own (ADR-138 D3): once it is in the
    // transcript the host is already answering it, so a second click must not
    // look like it asks anything new.
    tail = [
      root(),
      hostRow(2),
      row(3, {
        from: ME,
        to: "",
        body: "请给最终结论",
        meta: { message_id: "c1", panel_root: "m1", panel_close: true, mentions: [AGENT_A] },
      }),
    ];
    render(<GroupChatPanel />);
    const button = screen.getByTestId("panel-close-button") as HTMLButtonElement;
    expect(button.disabled).toBe(true);
  });

  it("marks the conclusion and withdraws the close control once it landed", () => {
    tail = [root(), hostRow(2), hostRow(3, { meta: { message_id: "m3", panel_root: "m1", panel_close: true } })];
    render(<GroupChatPanel />);
    expect(screen.getAllByText("groupChat.panelConclusion").length).toBe(1);
    // Two host rows → two rounds, and the conclusion's host badge is one of them.
    expect(screen.getAllByTestId("panel-host-badge").length).toBe(2);
    expect(screen.queryAllByTestId("panel-close-button").length).toBe(0);
  });
});