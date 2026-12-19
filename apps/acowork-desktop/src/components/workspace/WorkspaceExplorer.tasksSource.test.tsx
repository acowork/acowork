/**
 * The right panel's source switcher is Workspace | Docs | Tasks, and the
 * waiting-for-a-human dot rides on the Tasks option.
 *
 * Tasks used to be a page of the agent-panels dialog (the title-bar capsule);
 * it now sits beside Workspace/Docs, so this pins the wiring that would
 * otherwise fail silently: the third tab exists, selecting it renders the
 * bot's task panel, and the dot only shows while that tab is NOT the one on
 * screen.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { WorkspaceExplorer } from "./WorkspaceExplorer";
import { useLayoutStore } from "../../stores/layoutStore";
import { useAgentStore } from "../../stores/agentStore";

let pendingReview = 1;

vi.mock("../../lib/config", () => ({ getGatewayUrl: () => "http://gw" }));
vi.mock("../common/SetiIcon", () => ({ SetiIcon: () => null }));
vi.mock("../layout/usePendingReviewCount", () => ({
  usePendingReviewCount: () => pendingReview,
}));
vi.mock("./WorkspaceSelector", () => ({ WorkspaceSelector: () => null }));
vi.mock("./git/GitStatusBar", () => ({ GitStatusBar: () => null }));
vi.mock("./git/GitStatusPanel", () => ({ GitStatusPanel: () => null }));
vi.mock("./FileTree/FileTree", () => ({
  FileTree: () => <div data-testid="file-tree" />,
  fileTreeViewKey: () => "k",
}));
vi.mock("../../views/doc/DocTreeSidebar", () => ({
  DocTreeSidebar: () => <div data-testid="doc-tree" />,
}));
vi.mock("../../views/pm/AgentTasksPanel", () => ({
  AgentTasksPanel: ({ agentId }: { agentId: string }) => (
    <div data-testid="agent-tasks-panel" data-agent={agentId} />
  ),
}));

const AGENT = "agent-1";

beforeEach(() => {
  pendingReview = 1;
  useAgentStore.setState({
    selectedAgentId: AGENT,
    agents: {
      [AGENT]: {
        meta: { agent_id: AGENT, instance_id: AGENT, name: "Bot", alive: true },
      },
    },
  } as never);
  useLayoutStore.setState({ explorerSource: "workspace" });
  vi.stubGlobal(
    "fetch",
    vi.fn(async () => ({ ok: true, json: async () => ({ entries: [] }) }) as never),
  );
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe("WorkspaceExplorer Tasks source", () => {
  it("offers Workspace | Docs | Tasks and renders the bot's tasks on Tasks", () => {
    render(<WorkspaceExplorer />);

    for (const id of ["workspace", "docs", "tasks"]) {
      expect(screen.getByTestId(`explorer-source-${id}`)).toBeTruthy();
    }

    fireEvent.click(screen.getByTestId("explorer-source-tasks"));

    expect(useLayoutStore.getState().explorerSource).toBe("tasks");
    expect(screen.getByTestId("agent-tasks-panel").getAttribute("data-agent")).toBe(AGENT);
    expect(screen.queryByTestId("file-tree")).toBeNull();
  });

  it("wears the review dot on Tasks, and drops it once Tasks is on screen", () => {
    render(<WorkspaceExplorer />);
    expect(screen.getByTestId("explorer-tasks-review-dot")).toBeTruthy();

    fireEvent.click(screen.getByTestId("explorer-source-tasks"));
    expect(screen.queryByTestId("explorer-tasks-review-dot")).toBeNull();
  });
});
