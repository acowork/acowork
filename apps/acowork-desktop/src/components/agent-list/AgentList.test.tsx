import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { useState } from "react";

vi.mock("../../i18n/useTranslation", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn().mockResolvedValue({ enrolled: true }) }));
vi.mock("../common/ToastProvider", () => ({ useToast: () => ({ addToast: vi.fn() }), showToast: vi.fn() }));
vi.mock("./AgentLibraryDialog", () => ({ AgentLibraryDialog: () => null }));
vi.mock("./CloneDialog", () => ({ CloneDialog: () => null }));
vi.mock("./PermissionDialog", () => ({ PermissionDialog: () => null }));
vi.mock("./PublishWizard", () => ({ PublishWizard: () => null }));
vi.mock("./CreateWizard", () => ({ CreateWizard: () => null }));
vi.mock("../user-list/UserList", () => ({ UserList: () => null }));
vi.mock("../chat/NewGroupDialog", () => ({ NewGroupDialog: () => null }));
vi.mock("../common/OverlayScrollbar", () => ({ OverlayScrollbar: ({ children }: { children: React.ReactNode }) => <div>{children}</div> }));
vi.mock("../common/AgentAvatar", () => ({ AgentAvatar: () => null }));

import { AgentList } from "./AgentList";
import { useAgentStore, type AgentStorage } from "../../stores/agentStore";
import { useSettingsStore } from "../../stores/settingsStore";
import { useProjectGroupStore } from "../../stores/projectGroupStore";
import type { ChatSessionInfo } from "../../stores/chatSessionStore";
import { useChatStore } from "../../stores/chatStore";
import { useAgentInboxStore } from "../../stores/agentInboxStore";
import { useAuthStore } from "../../stores/authStore";
import { CONVERSATION_PIN_MS, useLayoutStore } from "../../stores/layoutStore";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import { usePmApprovalStore } from "../../stores/pm/approvalStore";
import type { AgentInfo, NodeInfo, NavView } from "../../lib/types";

const node = (id: string): NodeInfo => ({ node_id: id, node_name: id, online: true, capabilities: [] });
const agent = (id: string, nodeId: string): AgentInfo => ({
  agent_id: id, instance_id: id, node_id: nodeId, name: id, running: false, installed: true,
});

const storage = (meta: AgentInfo): AgentStorage => ({
  meta, profile: {}, sessions: [], sessionTitle: null,
  pagination: { currentPage: 1, totalPages: 1, totalCount: 0, pageSize: 20 },
  isLoading: false, accessDenied: false,
});

beforeEach(() => {
  useAgentStore.setState({
    loading: false,
    // The foreground bot is pinned by definition now, so a leak between tests
    // would silently keep a row alive in the "no pin" cases.
    selectedAgentId: null,
    fetchAgents: vi.fn().mockResolvedValue(undefined),
    fetchNodes: vi.fn().mockResolvedValue(undefined),
  });
  useProjectGroupStore.setState({ fetchGroups: vi.fn().mockResolvedValue(undefined) });
  useChatStore.setState({ agentStates: {} });
  useAgentInboxStore.setState({
    unread: {},
    unreadBySession: {},
    visibleAgentId: null,
    visibleSessions: {},
    pairVisibility: null,
  });
  // The strip's unread rules key on the signed-in user (`unread[self]`).
  useAuthStore.setState({ account: { user_id: "u1" } as never });
  usePmApprovalStore.setState({
    approvals: [],
    reviewerId: null,
    loading: false,
    error: null,
    updatedAt: null,
    load: vi.fn(async () => {}),
  });
});
afterEach(cleanup);

describe("AgentList node groups", () => {
  it.each(["local", "remote", "relay"] as const)("shows and collapses node headers in %s mode", (mode) => {
    useSettingsStore.setState({ gatewayMode: mode });
    useAgentStore.setState({
      nodes: [node("Workstation")],
      agents: { Alice: storage(agent("Alice", "Workstation")) },
    });
    render(<AgentList />);
    expect(screen.getAllByTestId("node-group-header")).toHaveLength(1);
    expect(screen.getByText("Workstation")).toBeTruthy();
    // ADR-073 §4: an L2 node group starts COLLAPSED, so opening the Chat L1
    // does not dump every machine's agent list at once.
    expect(screen.queryByText("Alice")).toBeNull();
    fireEvent.click(screen.getByLabelText("Toggle node group: Workstation"));
    expect(screen.getByText("Alice")).toBeTruthy();
    fireEvent.click(screen.getByLabelText("Toggle node group: Workstation"));
    expect(screen.queryByText("Alice")).toBeNull();
  });

  it("shows each node including an empty node", () => {
    useSettingsStore.setState({ gatewayMode: "local" });
    useAgentStore.setState({ nodes: [node("Workstation"), node("Server")], agents: {
      Alice: storage(agent("Alice", "Workstation")),
    } });
    render(<AgentList />);
    const headers = screen.getAllByTestId("node-group-header");
    expect(headers).toHaveLength(2);
    expect(within(headers[1]).getByText("Server")).toBeTruthy();
    // The install affordance lives inside the expanded group body.
    fireEvent.click(screen.getByLabelText("Toggle node group: Server"));
    expect(screen.getByTestId("node-group-install")).toBeTruthy();
  });
});

describe("AgentList chat avatar strip", () => {
  it("shows an avatar only for the bots that are mid-turn", () => {
    useSettingsStore.setState({ gatewayMode: "local" });
    useAgentStore.setState({
      nodes: [node("Workstation")],
      agents: {
        Busy: storage(agent("Busy", "Workstation")),
        Idle: storage(agent("Idle", "Workstation")),
      },
    });
    // Idle keeps the default (no) status; Busy holds a live one.
    useChatStore.getState().updateSessionStatus("Busy", "s1", { status: "thinking" });
    render(<AgentList />);
    const strip = screen.getByTestId("tree-section-running");
    const avatars = within(strip).getAllByTestId("chat-strip-bot");
    expect(avatars).toHaveLength(1);
    // AgentAvatar is mocked away here, so the name rides the aria-label.
    expect(avatars[0].getAttribute("aria-label")).toContain("Busy");
  });
});describe("AgentList chat strip pins", () => {
  it("keeps a pinned idle bot in the Chat section", () => {
    useSettingsStore.setState({ gatewayMode: "local" });
    useAgentStore.setState({
      nodes: [node("Workstation")],
      agents: { Alice: storage(agent("Alice", "Workstation")), Bob: storage(agent("Bob", "Workstation")) },
    });
    // Alice was picked a moment ago; Bob was never touched. Neither is busy
    // and neither has unread — only the pin separates them.
    useLayoutStore.setState({ conversationPins: { "agent:Alice": Date.now() } });
    render(<AgentList currentView="chat" />);
    const strip = screen.getByTestId("tree-section-running");
    const avatars = within(strip).getAllByTestId("chat-strip-bot");
    expect(avatars).toHaveLength(1);
    expect(avatars[0]!.getAttribute("aria-label")).toContain("Alice");
    // Pinned-only must not borrow the unread label (nor, below, its dot).
    expect(avatars[0]!.getAttribute("aria-label")).toContain("agentList.recent");
    expect(avatars[0]!.getAttribute("aria-label")).not.toContain("navBar.unreadMessages");
  });

  it("puts the bot in the strip when it is picked from the add-conversation picker", async () => {
    // The end-to-end path the user takes: empty strip -> picker -> pick a
    // bot. Pins are what make the strip keep it, so a break anywhere in
    // "selection -> pin" shows up here as an empty strip.
    useSettingsStore.setState({ gatewayMode: "local" });
    useAgentStore.setState({
      nodes: [node("Workstation")],
      agents: { Alice: storage(agent("Alice", "Workstation")) },
      selectedAgentId: null,
    });
    useLayoutStore.setState({ treePalette: { open: false, mode: "search" }, conversationPins: {} });
    render(<AgentList currentView="chat" />);

    fireEvent.click(screen.getByTestId("chat-empty-add"));
    fireEvent.click(await screen.findByText("Alice"));

    expect(useLayoutStore.getState().conversationPins["agent:Alice"]).toBeGreaterThan(0);
    const strip = screen.getByTestId("tree-section-running");
    expect(within(strip).getAllByTestId("chat-strip-bot")).toHaveLength(1);
  });

  it("re-pins a bot that is ALREADY the foreground one", () => {
    // The regression that made the picker look broken: with the pin hung off
    // `useEffect([selectedAgentId])`, re-picking the bot that is already on
    // screen changed nothing, so the effect never re-ran and nothing was
    // pinned. `selectAgent` writes the pin unconditionally now — including for
    // the same id, which is what turns a re-pick into a fresh TTL.
    const stale = Date.now() - 10 * 60 * 1000;
    useLayoutStore.setState({ conversationPins: { "agent:Alice": stale } });
    useAgentStore.setState({ selectedAgentId: "Alice" });
    useAgentStore.getState().selectAgent("Alice");
    expect(useLayoutStore.getState().conversationPins["agent:Alice"]).toBeGreaterThan(stale);
  });

  it("keeps a bot that finished a long turn off screen for another TTL", () => {
    // The other half of the rule: the countdown needs BOTH "not in front" and
    // "idle". A bot working off screen refreshes its pin too, so the turn's end
    // starts the countdown instead of triggering the removal.
    useSettingsStore.setState({ gatewayMode: "local" });
    useAgentStore.setState({
      nodes: [node("Workstation")],
      agents: { Alice: storage(agent("Alice", "Workstation")) },
    });
    useChatStore.getState().updateSessionStatus("Alice", "s1", { status: "thinking" });
    const stale = Date.now() - 10 * 60 * 1000;
    useLayoutStore.setState({ conversationPins: { "agent:Alice": stale } });
    render(<AgentList currentView="chat" />);
    expect(useLayoutStore.getState().conversationPins["agent:Alice"]).toBeGreaterThan(stale);
    act(() => useChatStore.getState().updateSessionStatus("Alice", "s1", { status: "idle" }));
    expect(within(screen.getByTestId("tree-section-running")).getAllByTestId("chat-strip-bot")).toHaveLength(1);
  });

  it("drops the row once the pin has expired", () => {
    useSettingsStore.setState({ gatewayMode: "local" });
    useAgentStore.setState({
      nodes: [node("Workstation")],
      agents: { Alice: storage(agent("Alice", "Workstation")) },
    });
    useLayoutStore.setState({
      conversationPins: { "agent:Alice": Date.now() - CONVERSATION_PIN_MS - 1 },
    });
    render(<AgentList currentView="chat" />);
    expect(screen.queryAllByTestId("chat-strip-bot")).toHaveLength(0);
    // …and the way in comes back with it.
    expect(screen.getByTestId("chat-empty-add")).toBeTruthy();
  });

  it("keeps the bot on screen past the TTL and refreshes its pin while it is in front", () => {
    // The reported bug: a bot watched for longer than the TTL burned its pin
    // while on screen, so the instant its turn ended (busy -> idle) the row
    // disappeared. Foreground time must count as keep-alive, not as the
    // countdown — the clock starts when it stops being in front.
    useSettingsStore.setState({ gatewayMode: "local" });
    useAgentStore.setState({
      nodes: [node("Workstation")],
      agents: { Alice: storage(agent("Alice", "Workstation")) },
      selectedAgentId: "Alice",
    });
    const stale = Date.now() - 10 * 60 * 1000;
    useLayoutStore.setState({ conversationPins: { "agent:Alice": stale } });
    render(<AgentList currentView="chat" />);
    expect(within(screen.getByTestId("tree-section-running")).getAllByTestId("chat-strip-bot")).toHaveLength(1);
    expect(useLayoutStore.getState().conversationPins["agent:Alice"]).toBeGreaterThan(stale);
  });
});

describe("AgentList chat-section placeholder", () => {
  it("opens the conversation picker when nothing is in flight", () => {
    useSettingsStore.setState({ gatewayMode: "local" });
    useAgentStore.setState({
      nodes: [node("Workstation")],
      agents: { Alice: storage(agent("Alice", "Workstation")) },
    });
    useLayoutStore.setState({ treePalette: { open: false, mode: "search" }, conversationPins: {} });
    render(<AgentList currentView="chat" />);
    // Empty strip (no bot mid-turn, no unread group) -> one way in.
    fireEvent.click(screen.getByTestId("chat-empty-add"));
    expect(useLayoutStore.getState().treePalette).toEqual({ open: true, mode: "chat" });
  });
});

describe("AgentList L1 section focus", () => {
  it("lights exactly one L1 section header on the chat view", () => {
    useSettingsStore.setState({ gatewayMode: "local" });
    useAgentStore.setState({
      nodes: [node("Workstation")],
      agents: { Alice: storage(agent("Alice", "Workstation")) },
    });
    render(<AgentList currentView="chat" />);
    // The running list and "Bots & Users" both route to the chat pane; only the
    // one that owns the view may carry the active fill — the shared accent
    // selection tint (`listRowSelectedTint`), not a neutral grey.
    const lit = screen
      .getAllByTestId("tree-section-header")
      // Match the exact active pair, not the bare tint — every header also
      // carries `dark:hover:bg-[var(--color-accent)]/15`.
      .filter((el) =>
        el.className.includes(
          "bg-[var(--color-accent)]/20 dark:bg-[var(--color-accent)]/25",
        ),
      );
    expect(lit).toHaveLength(1);
    expect(lit[0].textContent).toContain("agentList.botsAndUsers");
  });
});

describe("AgentList PM root sections", () => {
  // Dashboard / Projects / Workflows share one NavView, so the tree must use the
  // PM pane to tell them apart — otherwise clicking one expands the others.
  const expanded = (testid: string) =>
    within(screen.getByTestId(testid)).getByTestId("tree-section-header").getAttribute("aria-expanded");

  it("expands only the clicked PM root", () => {
    useSettingsStore.setState({ gatewayMode: "local" });
    function Harness() {
      const [view, setView] = useState<NavView>("chat");
      return <AgentList currentView={view} onViewChange={(v) => setView(v)} />;
    }
    render(<Harness />);

    fireEvent.click(
      within(screen.getByTestId("tree-section-workflows")).getByTestId("tree-section-header"),
    );
    expect(expanded("tree-section-workflows")).toBe("true");
    expect(expanded("tree-section-projects")).toBe("false");
  });

  it("工作台 is a leaf: no chevron, no aria-expanded", () => {
    useSettingsStore.setState({ gatewayMode: "local" });
    render(<AgentList currentView="chat" />);
    const header = within(screen.getByTestId("tree-section-todos")).getByTestId(
      "tree-section-header",
    );
    // 没有子项可展开 —— `aria-expanded` 会说一件不成立的话，所以干脆没有。
    expect(header.getAttribute("aria-expanded")).toBeNull();
    // 「我的待办」原来的两行（项目任务 / 工作流任务）没有了。
    expect(screen.queryByText("pm.myTodoProjects")).toBeNull();
    expect(screen.queryByText("pm.myTodoWorkflows")).toBeNull();
  });

  it("shows a red attention dot on 工作台 when approvals are waiting", () => {
    useSettingsStore.setState({ gatewayMode: "local" });
    usePmApprovalStore.setState({
      approvals: [{ id: "t-1" } as never],
      load: vi.fn(async () => {}),
    });
    render(<AgentList currentView="chat" />);
    expect(
      within(screen.getByTestId("tree-section-todos")).getByTestId(
        "tree-dashboard-approval-dot",
      ),
    ).toBeTruthy();
  });

  it("hides the 工作台 attention dot when the approval queue is empty", () => {
    useSettingsStore.setState({ gatewayMode: "local" });
    usePmApprovalStore.setState({
      approvals: [],
      load: vi.fn(async () => {}),
    });
    render(<AgentList currentView="chat" />);
    expect(
      within(screen.getByTestId("tree-section-todos")).queryByTestId(
        "tree-dashboard-approval-dot",
      ),
    ).toBeNull();
  });

  it("trailing + raises the create dialog and takes the pane with it", () => {
    // The tree's `+` must do what pm's own `+` does: the create dialog is
    // hosted by ProjectsView (mounted only in the projects view), so the
    // click has to move the pane AND raise the store flag.
    useSettingsStore.setState({ gatewayMode: "local" });
    usePmProjectStore.setState({ creating: false });
    usePmWorkflowStore.setState({ creating: false, activePane: "dashboard" });
    function Harness() {
      const [view, setView] = useState<NavView>("chat");
      return <AgentList currentView={view} onViewChange={(v) => setView(v)} />;
    }
    render(<Harness />);

    fireEvent.click(
      within(screen.getByTestId("tree-section-projects")).getByTestId("tree-section-header"),
    );
    fireEvent.click(screen.getByTestId("tree-projects-new"));
    expect(usePmProjectStore.getState().creating).toBe(true);
    expect(usePmWorkflowStore.getState().activePane).toBe("projects");

    fireEvent.click(
      within(screen.getByTestId("tree-section-workflows")).getByTestId("tree-section-header"),
    );
    fireEvent.click(screen.getByTestId("tree-workflows-new"));
    expect(usePmWorkflowStore.getState().creating).toBe(true);
    expect(usePmWorkflowStore.getState().activePane).toBe("workflows");
  });
});

// ── Chat strip: who belongs in it (groups and DMs) ────────────────────────
//
// The strip answers "anything for me?" — working, unread, or a conversation
// just left. "It spoke recently" is NOT a reason: with a 24h window a busy
// deployment put every group it had read that day in the strip and the
// working bots drowned. Recent conversations are what "Bots & Users" lists in
// full.
const selfId = "u1";

const projectGroup = (
  sessionId: string,
  lastActiveAtSec: number,
  unread = 0,
): ChatSessionInfo => ({
  session_id: sessionId,
  kind: "project_group",
  title: sessionId,
  created_at: lastActiveAtSec,
  last_active_at: lastActiveAtSec,
  message_count: 3,
  participants: [{ id: selfId }],
  unread: unread > 0 ? { [selfId]: unread } : {},
});

/** A `user_user` pair session — the server never titles one, so the peer has
 *  to be resolved from `participants` (that is what the circle draws). */
const dmSession = (sessionId: string, unread = 0): ChatSessionInfo => ({
  session_id: sessionId,
  kind: "user_user",
  title: "",
  created_at: 1,
  last_active_at: 1,
  message_count: 1,
  participants: [{ id: selfId, identity: "human" }, { id: "peer-1", identity: "human" }],
  unread: unread > 0 ? { [selfId]: unread } : {},
});

const nowSec = () => Math.floor(Date.now() / 1000);

describe("AgentList chat strip membership", () => {
  beforeEach(() => {
    useSettingsStore.setState({ gatewayMode: "local" });
    useLayoutStore.setState({ conversationPins: {} });
    useAgentStore.setState({ nodes: [node("Workstation")], agents: {} });
  });

  it("leaves out a group with nothing unread, however recently it spoke", () => {
    useProjectGroupStore.setState({ groups: [projectGroup("grp-1", nowSec())], dms: [] });
    render(<AgentList currentView="chat" />);
    expect(screen.queryAllByTestId("chat-strip-group")).toHaveLength(0);
    // Nothing left at all, so the way in comes back.
    expect(screen.getByTestId("chat-empty-add")).toBeTruthy();
  });

  it("lists a group with unread and says so", () => {
    useProjectGroupStore.setState({ groups: [projectGroup("grp-1", nowSec(), 2)], dms: [] });
    render(<AgentList currentView="chat" />);
    const groups = within(screen.getByTestId("tree-section-running")).getAllByTestId("chat-strip-group");
    expect(groups).toHaveLength(1);
    expect(groups[0]!.getAttribute("aria-label")).toContain("grp-1");
    expect(groups[0]!.getAttribute("aria-label")).toContain("navBar.unreadMessages");
  });

  it("keeps a pinned group in the strip with no unread of its own", () => {
    // Picking a conversation from Bots & Users pins it — the strip must show
    // what the reader is in, not only what is shouting.
    useLayoutStore.setState({ conversationPins: { "group:grp-1": Date.now() } });
    useProjectGroupStore.setState({ groups: [projectGroup("grp-1", 1)], dms: [] });
    render(<AgentList currentView="chat" />);
    expect(within(screen.getByTestId("tree-section-running")).getAllByTestId("chat-strip-group"))
      .toHaveLength(1);
  });

  it("lists an unread DM as its own circle, not a member grid", () => {
    useProjectGroupStore.setState({ groups: [], dms: [dmSession("dm-1", 3)] });
    render(<AgentList currentView="chat" />);
    const strip = screen.getByTestId("tree-section-running");
    expect(within(strip).getAllByTestId("chat-strip-dm")).toHaveLength(1);
    expect(within(strip).queryAllByTestId("chat-strip-group")).toHaveLength(0);
    expect(within(strip).getByTestId("chat-strip-dm").getAttribute("aria-label"))
      .toContain("navBar.unreadMessages");
  });

  it("keeps bots and groups in one row, bots first", () => {
    useAgentStore.setState({
      nodes: [node("Workstation")],
      agents: { Alice: storage(agent("Alice", "Workstation")) },
    });
    useChatStore.getState().updateSessionStatus("Alice", "s1", { status: "thinking" });
    useProjectGroupStore.setState({ groups: [projectGroup("grp-1", nowSec(), 1)], dms: [] });
    render(<AgentList currentView="chat" />);

    const row = screen.getByTestId("chat-strip-row");
    expect(row.className).toContain("flex-wrap");
    // 8px both ways (6px read as one dense block, wrapped lines worst).
    expect(row.className).toContain("gap-2");
    const bot = within(row).getByTestId("chat-strip-bot");
    const group = within(row).getByTestId("chat-strip-group");
    // One shared wrap, bots ahead of groups — no wrapper per kind.
    expect(row.querySelectorAll("[data-testid^='chat-strip-row-']")).toHaveLength(0);
    expect(bot.compareDocumentPosition(group) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("right-clicking a strip bot opens the same menu as its full row", () => {
    useSettingsStore.setState({ gatewayMode: "local" });
    useAgentStore.setState({
      nodes: [node("Workstation")],
      agents: { Alice: storage(agent("Alice", "Workstation")) },
    });
    useChatStore.getState().updateSessionStatus("Alice", "s1", { status: "thinking" });
    render(<AgentList currentView="chat" />);

    fireEvent.contextMenu(
      within(screen.getByTestId("chat-strip-row")).getByTestId("chat-strip-bot"),
    );
    // One `agentMenu` for the whole sidebar: the item set the node group's
    // full rows show must be the one the strip shows.
    expect(screen.getByText("agentList.contextSetup")).toBeTruthy();
    expect(screen.getByText("agentList.contextUninstall")).toBeTruthy();
  });

  it("a strip group click leaves the multi-chat grid even when that group is already selected", () => {
    // Minimise while a group owns the pane: selection stays put, so MiddleChatPane's
    // agentId|groupId effect will not clear `chatGridOpen` on a re-pick. The strip
    // must close the grid itself.
    useLayoutStore.setState({
      conversationPins: { "group:grp-1": Date.now() },
      chatGridOpen: true,
    });
    useProjectGroupStore.setState({
      groups: [projectGroup("grp-1", nowSec())],
      dms: [],
      activeGroupId: "grp-1",
    });
    render(<AgentList currentView="chat" />);

    fireEvent.click(
      within(screen.getByTestId("chat-strip-row")).getByTestId("chat-strip-group"),
    );
    expect(useLayoutStore.getState().chatGridOpen).toBe(false);
    expect(useProjectGroupStore.getState().activeGroupId).toBe("grp-1");
  });
});

describe("AgentList latest-session title fetch", () => {
  // Regression: the sidebar fetched `/latest-session` for every alive agent
  // whose title it did not know yet, keyed on the ARRAY the memo rebuilt from
  // `agentsMap`. Any write to the agents map (a node presence heartbeat
  // re-asserts every agent's status every 5 s, and the fetch itself writes
  // back into the map) produced a fresh array and re-fired the effect: 551
  // requests a minute, 10 rounds a second, until something else stopped it.
  it("asks once per agent and does not re-ask on unrelated agent-map writes", async () => {
    useSettingsStore.setState({ gatewayMode: "local" });
    const fetchLatestSession = vi
      .fn()
      .mockResolvedValue({ status: "ok", session_id: "s1", title: "t" });
    const meta = { ...agent("Alice", "Workstation"), alive: true } as unknown as AgentInfo;
    useAgentStore.setState({
      nodes: [node("Workstation")],
      agents: { Alice: { ...storage(meta), sessionTitle: undefined } },
      fetchLatestSession,
    });

    render(<AgentList />);
    await act(async () => {});
    expect(fetchLatestSession).toHaveBeenCalledTimes(1);

    // Every one of these changes the agents-map identity (a heartbeat tick, a
    // profile patch) without changing the set of agents needing a title.
    for (let i = 0; i < 5; i++) {
      act(() => {
        useAgentStore.setState((s) => ({ agents: { ...s.agents } }));
      });
    }
    await act(async () => {});
    expect(fetchLatestSession).toHaveBeenCalledTimes(1);
  });
});
