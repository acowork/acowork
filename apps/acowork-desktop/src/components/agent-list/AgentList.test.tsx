import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { useState } from "react";

vi.mock("../../i18n/useTranslation", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn().mockResolvedValue({ enrolled: true }) }));
vi.mock("../common/ToastProvider", () => ({ useToast: () => ({ addToast: vi.fn() }), showToast: vi.fn() }));
vi.mock("./AgentLibraryDialog", () => ({ AgentLibraryDialog: () => null }));
vi.mock("./AgentDetailDialog", () => ({ AgentDetailDialog: () => null }));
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
import { useChatStore } from "../../stores/chatStore";
import { useAgentInboxStore } from "../../stores/agentInboxStore";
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
    fetchAgents: vi.fn().mockResolvedValue(undefined),
    fetchNodes: vi.fn().mockResolvedValue(undefined),
  });
  useProjectGroupStore.setState({ fetchGroups: vi.fn().mockResolvedValue(undefined) });
  useChatStore.setState({ agentStates: {} });
  useAgentInboxStore.setState({ unread: {}, visibleAgentId: null });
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
    expect(screen.getByText("Alice")).toBeTruthy();
    fireEvent.click(screen.getByLabelText("Toggle node group: Workstation"));
    expect(screen.queryByText("Alice")).toBeNull();
  });

  it("shows each node including an empty node and filters headers when searching", () => {
    useSettingsStore.setState({ gatewayMode: "local" });
    useAgentStore.setState({ nodes: [node("Workstation"), node("Server")], agents: {
      Alice: storage(agent("Alice", "Workstation")),
    } });
    render(<AgentList />);
    const headers = screen.getAllByTestId("node-group-header");
    expect(headers).toHaveLength(2);
    expect(within(headers[1]).getByText("Server")).toBeTruthy();
    expect(screen.getByTestId("node-group-install")).toBeTruthy();
    fireEvent.change(screen.getByLabelText("agentList.searchPlaceholder"), { target: { value: "Alice" } });
    expect(screen.getAllByTestId("node-group-header")).toHaveLength(1);
    expect(screen.queryByText("Server")).toBeNull();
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
});describe("AgentList L1 section focus", () => {
  it("lights exactly one L1 section header on the chat view", () => {
    useSettingsStore.setState({ gatewayMode: "local" });
    useAgentStore.setState({
      nodes: [node("Workstation")],
      agents: { Alice: storage(agent("Alice", "Workstation")) },
    });
    render(<AgentList currentView="chat" />);
    // The running list and "Bots & Users" both route to the chat pane; only the
    // one that owns the view may carry the active fill.
    const lit = screen
      .getAllByTestId("tree-section-header")
      .filter((el) => el.className.includes("bg-black/[0.06]"));
    expect(lit).toHaveLength(1);
    expect(lit[0].textContent).toContain("agentList.botsAndUsers");
  });
});

describe("AgentList PM root sections", () => {
  // My Todos / Projects / Workflows share one NavView, so the tree must use the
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
    expect(expanded("tree-section-todos")).toBe("false");
  });
});
