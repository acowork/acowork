// @vitest-environment jsdom
/**
 * GroupChatPanel — the citation chip is the bot owner's entry (ADR-135
 * §9.10 R2 #7, §9.8 #29).
 *
 * Why this test exists:
 *   A group answer written by the chat agent names the chat transcript row it
 *   came from, and the chip on that row opens that transcript. D22 puts that
 *   transcript with the bot, not with the chat it spoke in — so the way in is
 *   offered to whoever may manage the bot (owner ∨ admin) and to nobody else.
 *   The Gateway refuses the read as well (`subagents/chat/sessions/…/messages`
 *   is a `manage` route); this pins that the entry is not even painted.
 *
 * Mock harness mirrors `GroupChatPanel.agentBubbleFold.test.tsx`.
 */
import { render } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { GroupChatPanel } from "./GroupChatPanel";
import type { ChatMessageRow } from "../../stores/chatSessionStore";

const AGENT = "agent-1";
const ME = "user-me";
const GROUP = "group-1";

let tail: ChatMessageRow[];
/** What `/api/agents` said about the caller's rights on AGENT. */
let canManage: boolean | undefined;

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
    {
      getState: () => ({
        openSession: vi.fn(),
        // The host resolve hydrates the cited session through the ADR-047
        // cold-load (`useChatHostSessionId` → `fetchSessionState`); the chip
        // case here never asserts on it, it only must not throw.
        fetchSessionState: vi.fn().mockResolvedValue(undefined),
      }),
    },
  ),
}));

vi.mock("../../stores/agentStore", () => ({
  useAgentStore: Object.assign(
    (selector: (state: unknown) => unknown) =>
      selector({
        agents: { [AGENT]: { meta: { name: "Agent A", can_manage: canManage } } },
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
            { id: AGENT, identity: "agent" },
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
  fetchDirectory: vi.fn().mockResolvedValue([]),
}));
vi.mock("../../lib/config", () => ({ getGatewayUrl: () => "http://127.0.0.1:1" }));
vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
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

/** An agent answer that cites the chat transcript row it came from. */
function citingAnswer(seq: number): ChatMessageRow {
  return {
    seq,
    ts: seq,
    from: AGENT,
    kind: "agent_message",
    body: "都看完了",
    to: ME,
    meta: {
      message_id: `a${seq}`,
      in_reply_to: `u${seq}`,
      status: "completed",
      chat_session_id: "chat-1",
      chat_seq: 3,
    },
  };
}

describe("GroupChatPanel citation chip", () => {
  beforeEach(() => {
    tail = [citingAnswer(1)];
    canManage = true;
  });

  it("offers the entry to whoever may manage the bot", async () => {
    const { findByTestId } = render(<GroupChatPanel chatSessionId={GROUP} />);
    expect(await findByTestId("chat-source-chip")).toBeTruthy();
  });

  it("does not offer it to a plain group member", async () => {
    canManage = false;
    const { findByText, queryByTestId } = render(
      <GroupChatPanel chatSessionId={GROUP} />,
    );
    // Wait for the transcript to paint before asserting on what it lacks.
    await findByText("都看完了");
    expect(queryByTestId("chat-source-chip")).toBeNull();
  });
});
