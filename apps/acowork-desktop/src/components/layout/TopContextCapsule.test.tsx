/**
 * The title bar's centre capsule.
 *
 * What this pins: the capsule names whatever the middle pane is showing —
 * the selected bot (face + name), the selected group (group glyph + name),
 * or the section being browsed (its icon + its word). The wiring mistakes it
 * guards against are the silent ones: a capsule that keeps saying "Chat"
 * because the agent selection is read from the wrong slice of the store, a
 * Projects view that shows the Workflows word (they share one NavView — the
 * pane decides), and a Docs/Apps view that renders no capsule at all.
 */
import { describe, expect, it, beforeEach, vi } from "vitest";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { TopContextCapsule } from "./TopContextCapsule";
import { useAgentStore } from "../../stores/agentStore";
import { useProjectGroupStore } from "../../stores/projectGroupStore";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { useDocEditorStore } from "../../stores/doc/editorStore";
import { useAuthStore } from "../../stores/authStore";
import { useLayoutStore } from "../../stores/layoutStore";
import * as pmApi from "../../lib/pm-api";

// The avatar's custom-image path fetches bytes; the capsule only needs the
// deterministic fallback in tests.
vi.mock("../common/AgentAvatar", () => ({
  AgentAvatar: ({ displayName }: { displayName?: string }) => (
    <span data-testid="capsule-avatar" aria-label={displayName} />
  ),
}));

// 待审批红点自己取数：PM 服务 + 门铃事件，测试里都换成假的。
vi.mock("../../lib/pm-api", () => ({
  PM_TASKS_REVIEWED: "acowork:pm-tasks-reviewed",
  listPendingReviews: vi.fn(async () => [] as Array<{ assignee: string | null; status: string }>),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: () => Promise.resolve(() => {}),
}));

const capsule = () => screen.getByTestId("top-context-capsule");

describe("TopContextCapsule", () => {
  beforeEach(() => {
    useAgentStore.setState({ agents: {}, selectedAgentId: null });
    useProjectGroupStore.setState({ groups: [], dms: [], activeGroupId: null });
    usePmWorkflowStore.setState({ activePane: "projects" });
    useLayoutStore.setState({ chatGridOpen: false });
  });

  it("says nothing while the multi-chat grid owns the pane", () => {
    // The grid already names every chat; a capsule pointing at whichever bot
    // was selected last would name a chat the reader is not in.
    useAgentStore.setState({
      selectedAgentId: "agent-1",
      agents: { "agent-1": { meta: { name: "Ponytail.Rel" }, sessions: [] } as never },
    });
    useLayoutStore.setState({ chatGridOpen: true });
    render(<TopContextCapsule view="chat" />);
    expect(screen.queryByTestId("top-context-capsule")).toBeNull();
  });

  it("names the selected bot with its avatar and name", () => {
    useAgentStore.setState({
      selectedAgentId: "agent-1",
      agents: {
        "agent-1": {
          meta: { name: "Ponytail.Rel" },
          sessions: [],
        } as never,
      },
    });
    render(<TopContextCapsule view="chat" />);
    expect(capsule().textContent).toContain("Ponytail.Rel");
    expect(screen.getByTestId("capsule-avatar").getAttribute("aria-label")).toBe(
      "Ponytail.Rel",
    );
  });

  it("is the button that opens the agent-panels dialog — and keeps the pill shape", () => {
    useAgentStore.setState({
      selectedAgentId: "agent-1",
      agents: { "agent-1": { meta: { name: "Ponytail.Rel" }, sessions: [] } as never },
    });
    useLayoutStore.setState({ panelsDialogOpen: false });
    render(<TopContextCapsule view="chat" />);
    // A real <button>, not a div with a click handler: the title bar's
    // drag-region layer only lets clickable elements through.
    expect(capsule().tagName).toBe("BUTTON");
    // The pill's chrome — one border, one background, `rounded-full` — lives on
    // the row that holds BOTH segments (the capsule and the fold button), so the
    // pair reads as one control. `fixed-radius` opts that row out of the
    // pill-mode `:has(> img)` rule that squares off a button wrapping an avatar:
    // the regression it pins is the capsule turning into a rounded rectangle.
    const pill = capsule().parentElement!;
    expect(pill.className).toContain("rounded-full");
    expect(pill.className).toContain("fixed-radius");
    expect(capsule().className).toContain("rounded-full");
    fireEvent.click(capsule());
    expect(useLayoutStore.getState().panelsDialogOpen).toBe(true);
  });

  it("puts the collapse button beside the capsule, and it folds back to the grid", () => {
    useAgentStore.setState({
      selectedAgentId: "agent-1",
      agents: { "agent-1": { meta: { name: "Ponytail.Rel" }, sessions: [] } as never },
    });
    render(<TopContextCapsule view="chat" />);
    const collapse = screen.getByTestId("chat-minimize");
    // A sibling segment, never a child: the capsule is a button itself
    // (buttons do not nest), and the pair shares the one pill around them.
    expect(collapse.contains(capsule())).toBe(false);
    expect(collapse.parentElement).toBe(capsule().parentElement);
    fireEvent.click(collapse);
    expect(useLayoutStore.getState().chatGridOpen).toBe(true);
  });

  it("names the selected group and shows the composite member grid", () => {
    useProjectGroupStore.setState({
      activeGroupId: "g1",
      groups: [
        {
          session_id: "g1",
          kind: "user_group",
          title: "Team",
          created_at: 0,
          last_active_at: 0,
          message_count: 0,
          participants: [{ id: "agent-1", identity: "agent" }],
        },
      ] as never,
    });
    render(<TopContextCapsule view="chat" />);
    expect(capsule().textContent).toContain("Team");
    // The group branch gets the same pair — a capsule with no way back to the
    // grid is the regression this pins.
    expect(screen.getByTestId("chat-minimize")).toBeTruthy();
    // The group's face is the member grid, not a generic glyph: it is a square
    // box sized to the avatar slot (24px) inside the pill.
    const grid = capsule().querySelector("div[aria-hidden]");
    expect(grid?.getAttribute("style")).toContain("24px");
  });

  it("shows the peer's own face and name for a 1:1 DM", () => {
    useAgentStore.setState({
      selectedAgentId: null,
      agents: {
        "agent-1": { meta: { name: "Ponytail.Rel" }, sessions: [] } as never,
      },
    });
    useAuthStore.setState({ account: { user_id: "me" } as never });
    useProjectGroupStore.setState({
      activeGroupId: "dm1",
      dms: [
        {
          session_id: "dm1",
          kind: "user_user",
          title: "",
          created_at: 0,
          last_active_at: 0,
          message_count: 0,
          participants: [
            { id: "me", identity: "human" },
            { id: "agent-1", identity: "agent" },
          ],
        },
      ] as never,
    });
    render(<TopContextCapsule view="chat" />);
    expect(capsule().textContent).toContain("Ponytail.Rel");
    // The peer's own face (a single avatar), not the group's member grid.
    expect(screen.getByTestId("capsule-avatar").getAttribute("aria-label")).toBe(
      "Ponytail.Rel",
    );
    expect(capsule().querySelector("div[aria-hidden]")).toBeNull();
  });

  it("separates Projects from Workflows by the pm pane", () => {
    usePmWorkflowStore.setState({ activePane: "projects" });
    const { unmount } = render(<TopContextCapsule view="projects" />);
    expect(capsule().textContent).toContain("Projects");
    unmount();

    usePmWorkflowStore.setState({ activePane: "workflows" });
    render(<TopContextCapsule view="projects" />);
    expect(capsule().textContent).toContain("Workflows");
  });

  it("names the Docs and Apps sections", () => {
    const { unmount } = render(<TopContextCapsule view="docs" />);
    expect(capsule().textContent).toContain("Docs");
    unmount();

    render(<TopContextCapsule view="extensions" />);
    expect(capsule().textContent).toContain("Apps");
  });

  it("goes back to the project card list from a project page", () => {
    usePmProjectStore.setState({ selected: { id: "p1" } as never });
    render(<TopContextCapsule view="projects" />);
    fireEvent.click(capsule());
    expect(usePmProjectStore.getState().selected).toBeNull();
  });

  it("goes back to the workflow card list from a workflow page", () => {
    usePmWorkflowStore.setState({ activePane: "workflows", selected: { id: "w1" } as never });
    render(<TopContextCapsule view="projects" />);
    fireEvent.click(capsule());
    expect(usePmWorkflowStore.getState().selected).toBeNull();
  });

  it("goes back to the doc library from an open document", () => {
    useDocEditorStore.setState({
      doc: { meta: { doc_id: "d1", name: "Doc" } } as never,
      activeTabId: "d1",
    });
    render(<TopContextCapsule view="docs" />);
    fireEvent.click(capsule());
    expect(useDocEditorStore.getState().doc).toBeNull();
    expect(useDocEditorStore.getState().activeTabId).toBeNull();
  });

  it("goes back to the Apps shelves from an app page", () => {
    useLayoutStore.setState({ hostedAppId: "wordcraft" });
    render(<TopContextCapsule view="app" />);
    fireEvent.click(capsule());
    expect(useLayoutStore.getState().hostedAppId).toBeNull();
    expect(useLayoutStore.getState().navViewRequest).toBe("extensions");
    expect(useLayoutStore.getState().extensionsHomeRequestSeq).toBeGreaterThan(0);
  });

  it("renders nothing in a view with no middle pane", () => {
    const { container } = render(<TopContextCapsule view="settings" />);
    expect(container.querySelector('[data-testid="top-context-capsule"]')).toBeNull();
  });
});

describe("TopContextCapsule 待审批红点", () => {
  beforeEach(() => {
    useAgentStore.setState({
      selectedAgentId: "agent-1",
      agents: { "agent-1": { meta: { name: "Ponytail.Rel" }, sessions: [] } as never },
    });
    vi.mocked(pmApi.listPendingReviews).mockResolvedValue([]);
  });

  it("dots the capsule while this bot has a task waiting for a human", async () => {
    vi.mocked(pmApi.listPendingReviews).mockResolvedValue([
      { assignee: "agent-1", status: "submitted" },
    ] as never);
    render(<TopContextCapsule view="chat" />);
    expect(await screen.findByTestId("top-capsule-review-dot")).toBeTruthy();
  });

  it("leaves the capsule clean when the waiting task belongs to another bot", async () => {
    vi.mocked(pmApi.listPendingReviews).mockResolvedValue([
      { assignee: "agent-2", status: "submitted" },
    ] as never);
    render(<TopContextCapsule view="chat" />);
    await waitFor(() => expect(pmApi.listPendingReviews).toHaveBeenCalled());
    expect(screen.queryByTestId("top-capsule-review-dot")).toBeNull();
  });

  // 换 bot 时新数字要等一次往返：那之前不能把上一位的旧数画在新 bot 名下。
  it("does not carry the previous bot's dot onto the next bot", async () => {
    const list = vi.mocked(pmApi.listPendingReviews);
    list.mockReset();
    list.mockResolvedValueOnce([{ assignee: "agent-1", status: "submitted" }] as never);
    // 第二位 bot 的那次请求故意挂着 —— 此刻若还有红点，只可能来自旧数。
    list.mockImplementationOnce(() => new Promise(() => {}));
    render(<TopContextCapsule view="chat" />);
    expect(await screen.findByTestId("top-capsule-review-dot")).toBeTruthy();

    act(() => {
      useAgentStore.setState({
        selectedAgentId: "agent-2",
        agents: { "agent-2": { meta: { name: "Other" }, sessions: [] } as never },
      });
    });
    expect(screen.queryByTestId("top-capsule-review-dot")).toBeNull();
  });

  // 批准/驳回不产生聊天门铃，红点得靠审批自己的门铃当场消失。
  it("drops the dot as soon as a review lands", async () => {
    vi.mocked(pmApi.listPendingReviews).mockResolvedValue([
      { assignee: "agent-1", status: "submitted" },
    ] as never);
    render(<TopContextCapsule view="chat" />);
    expect(await screen.findByTestId("top-capsule-review-dot")).toBeTruthy();

    vi.mocked(pmApi.listPendingReviews).mockResolvedValue([]);
    act(() => {
      window.dispatchEvent(new Event(pmApi.PM_TASKS_REVIEWED));
    });
    await waitFor(() =>
      expect(screen.queryByTestId("top-capsule-review-dot")).toBeNull(),
    );
  });
});
