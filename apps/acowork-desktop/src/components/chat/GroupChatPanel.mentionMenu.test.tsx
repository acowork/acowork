// @vitest-environment jsdom
/**
 * The group-chat "@agent" right-click menu: right-click an agent's avatar or
 * name → the menu offers one item → clicking it drops `@<name> ` into the
 * composer at the caret.
 *
 * The inserted text is the whole contract: `resolveMentions` matches
 * `@<display name>` to wake the agent, so the menu must insert exactly the
 * token the picker would have inserted.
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
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { GroupChatPanel } from "./GroupChatPanel";
import { clearAllComposerDrafts } from "../../lib/composerDraftCache";
import type { ChatMessageRow } from "../../stores/chatSessionStore";

const AGENT = "agent-a";
const ME = "user-me";
const GROUP = "group-1";
// Hoisted: the `vi.mock` factories run before the module body, so the id
// must live in a hoisted binding.
const HUMAN = vi.hoisted(() => "user-other");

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
            [GROUP]: {
              older: [],
              tail,
              tailLoaded: tail.length,
              total: tail.length,
              loadingOlder: false,
            },
          },
          sending: {},
          inflight: {},
        }),
      {
        getState: () => ({
          setMode: vi.fn(),
          sendGroupText: vi.fn().mockResolvedValue(true),
          loadOlder: vi.fn().mockResolvedValue(undefined),
          loadNewer: vi.fn().mockResolvedValue(undefined),
          clearLocate: vi.fn(),
          upload: vi.fn(),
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

// The agent record has the shape the store actually guarantees (`createStorage`
// always seeds `sessions` / `pagination`): it names the agent for the first
// level. The second level (`ChatAddressPicker`) reads its own chat-scoped
// listing slice, so the mock carries that too — including `chatListKey`, the one
// spelling of the key both writer and reader must agree on.
const AGENT_STORAGE = vi.hoisted(() => ({
  meta: { name: "Agent A" },
  sessions: [],
  pagination: { currentPage: 1, totalPages: 1, totalCount: 0, pageSize: 10 },
  isLoading: false,
}));

// Hoisted for the same reason: the mock factory is lifted above the module body,
// so the fakes it hands out cannot be created there.
const AGENT_STORE_MOCKS = vi.hoisted(() => ({
  fetchSessions: vi.fn(async () => {}),
  fetchChatSessions: vi.fn(async () => {}),
  selectAgent: vi.fn(),
}));

vi.mock("../../stores/agentStore", () => {
  // Built per call, not per factory: `AGENT` is a module-body const and the
  // factory runs before that line has executed.
  const agentStoreState = () => ({
    agents: { [AGENT]: AGENT_STORAGE },
    chatSessionLists: {},
    fetchSessions: AGENT_STORE_MOCKS.fetchSessions,
    fetchChatSessions: AGENT_STORE_MOCKS.fetchChatSessions,
  });
  return {
    chatListKey: (agentId: string, surface: string, chatSessionId: string) =>
      `${agentId}|${surface}|${chatSessionId}`,
    useAgentStore: Object.assign(
      (selector: (state: unknown) => unknown) => selector(agentStoreState()),
      { getState: () => ({ selectAgent: AGENT_STORE_MOCKS.selectAgent, ...agentStoreState() }) },
    ),
  };
});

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
            { id: HUMAN, identity: "human" },
            { id: AGENT, identity: "agent" },
          ],
        },
      ],
      dms: [],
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
    .mockResolvedValue([{ user_id: HUMAN, username: "other", display_name: "Other Human" }]),
}));
vi.mock("../../lib/config", () => ({ getGatewayUrl: () => "http://127.0.0.1:1" }));
vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({
    t: (key: string, vars?: Record<string, unknown>) =>
      vars && "name" in vars ? `${key}:${vars.name}` : key,
  }),
}));

vi.mock("../common/AgentAvatar", () => ({
  AgentAvatar: () => <div data-testid="agent-avatar" />,
}));
vi.mock("../common/UserAvatar", () => ({
  UserAvatar: () => <div data-testid="user-avatar" />,
}));
vi.mock("../common/Tooltip", () => ({
  Tooltip: ({ children }: { children?: React.ReactNode }) => <>{children}</>,
}));

function humanRow(seq: number): ChatMessageRow {
  return {
    seq,
    ts: seq,
    from: HUMAN,
    kind: "user_message",
    body: "hi all",
    to: "",
    meta: { message_id: `h${seq}` },
  };
}

function agentRow(seq: number): ChatMessageRow {
  return {
    seq,
    ts: seq,
    from: AGENT,
    kind: "agent_message",
    body: "answer",
    to: ME,
    meta: { message_id: `a${seq}` },
  };
}

function composer(): HTMLTextAreaElement {
  return screen.getByPlaceholderText(
    "groupChat.placeholderWithMentions",
  ) as HTMLTextAreaElement;
}

describe("GroupChatPanel @-mention right-click menu", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    // The composer draft survives a remount by design (composerDraftCache),
    // so a test that typed in the previous case would hand its text to the
    // next one. Parked drafts are per-session state, not fixtures.
    clearAllComposerDrafts();
    vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new Error("no network in test")));
    tail = [agentRow(1)];
  });

  it("right-clicking an agent's name opens a menu that fills @name into the composer", async () => {
    render(<GroupChatPanel />);

    fireEvent.contextMenu(screen.getByText("Agent A"));

    const item = await screen.findByText("groupChat.mentionMenu:Agent A");
    fireEvent.click(item);

    await waitFor(() => expect(composer().value).toBe("@Agent A "));
  });

  it("right-clicking the avatar opens the same menu", async () => {
    render(<GroupChatPanel />);

    fireEvent.contextMenu(screen.getByTestId("agent-avatar"));

    fireEvent.click(await screen.findByText("groupChat.mentionMenu:Agent A"));

    await waitFor(() => expect(composer().value).toBe("@Agent A "));
  });

  it("right-clicking another human member offers the same @ menu", async () => {
    tail = [humanRow(1)];
    render(<GroupChatPanel />);

    // The human's display name resolves through the account directory,
    // which the panel fetches on mount — wait for it to land.
    fireEvent.contextMenu(await screen.findByText("Other Human"));

    fireEvent.click(await screen.findByText("groupChat.mentionMenu:Other Human"));

    await waitFor(() => expect(composer().value).toBe("@Other Human "));
  });

  /**
   * Typing `@` is the only door to the picker (the toolbar glyph was removed):
   * the popup the token opens is the whole gesture — picking a name from it must
   * not ask the same question twice.
   */
  it("typing `@` opens the mention picker", async () => {
    render(<GroupChatPanel />);
    fireEvent.change(composer(), { target: { value: "@" } });

    const picker = await screen.findByRole("listbox");
    expect(within(picker).getByText("Agent A")).toBeTruthy();
  });

  it("picks a name straight from the typed picker, in one gesture", async () => {
    render(<GroupChatPanel />);

    fireEvent.change(composer(), { target: { value: "@" } });
    fireEvent.click(within(await screen.findByRole("listbox")).getByText("Agent A"));

    // The token lands at the caret without a second click, and the caret ends up
    // past it: left inside the token, the `select` the WebView fires on a
    // focused textarea's value change would re-open the picker on top.
    await waitFor(() => expect(composer().value).toBe("@Agent A "));
    expect(composer().selectionStart).toBe("@Agent A ".length);
    // ...and the next question is the agent's sessions, i.e. the second level —
    // not the first level asking "which agent?" all over again.
    expect(await screen.findByPlaceholderText("chatView.address.search")).toBeTruthy();
    expect(screen.getAllByRole("listbox")).toHaveLength(1);
  });

  it("inserts at the caret, keeping the text before it", async () => {
    render(<GroupChatPanel />);
    const ta = composer();
    fireEvent.change(ta, { target: { value: "hi " } });
    ta.setSelectionRange(3, 3);

    fireEvent.contextMenu(screen.getByText("Agent A"));
    fireEvent.click(await screen.findByText("groupChat.mentionMenu:Agent A"));

    await waitFor(() => expect(composer().value).toBe("hi @Agent A "));
  });
});
