/**
 * The agent-panels dialog: the nav it offers, the panel it renders, and the
 * remembered-tab fallback.
 *
 * The bodies are mocked — `RightPanel` needs the Gateway, the Runtime and
 * Tauri, none of which exist here. What this file pins is the wiring that
 * would otherwise fail silently: the workspace must NOT be offered (it stayed
 * in the right pane), the debug tab must appear only in debug mode, and a
 * store tab the dialog does not carry must land on a real one instead of
 * rendering an empty body.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { AgentPanelsDialog } from "./AgentPanelsDialog";
import { useAgentStore } from "../../stores/agentStore";
import { useLayoutStore, SETUP_SECTION_TABS } from "../../stores/layoutStore";
import * as pmApi from "../../lib/pm-api";

const __dirname = dirname(fileURLToPath(import.meta.url));

// 待审批红点自己取数：PM 服务 + 门铃事件，测试里都换成假的。
vi.mock("../../lib/pm-api", () => ({
  PM_TASKS_REVIEWED: "acowork:pm-tasks-reviewed",
  listPendingReviews: vi.fn(async () => [] as Array<{ assignee: string | null; status: string }>),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: () => Promise.resolve(() => {}),
}));

vi.mock("./RightPanel", () => ({
  RightPanel: ({ activeTab, tabs }: { activeTab: string; tabs: readonly string[] }) => (
    <div data-testid="panel-body" data-active={activeTab} data-tabs={tabs.join(",")} />
  ),
}));

const body = () => screen.getByTestId("panel-body");
// The nav items carry no test id of their own; read them off the click order
// instead of the (translated) label, so the assertions stay locale-proof.
const navButtons = () =>
  Array.from(
    screen.getByRole("dialog").querySelectorAll<HTMLButtonElement>("nav button"),
  );

describe("AgentPanelsDialog", () => {
  beforeEach(() => {
    useAgentStore.setState({ selectedAgentId: "agent-1" });
    useLayoutStore.setState({
      panelsDialogOpen: true,
      activePanelTab: "status",
    });
  });

  it("renders nothing while closed", () => {
    useLayoutStore.setState({ panelsDialogOpen: false });
    render(<AgentPanelsDialog />);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("offers every Setup page and the agent panels, never the workspace", () => {
    render(<AgentPanelsDialog />);
    // + 3 panels + the Reset entry at the end of the nav.
    expect(navButtons()).toHaveLength(
      SETUP_SECTION_TABS.length + 4,
    );
    expect(body().getAttribute("data-tabs")).toBe(
      [...SETUP_SECTION_TABS, "status", "memory", "tasks"].join(","),
    );
  });

  it("renders the store's tab and follows a nav click", async () => {
    // The review count lands asynchronously; let it settle inside act so the
    // update is not reported as an unwrapped one.
    await act(async () => {
      render(<AgentPanelsDialog />);
    });
    expect(body().getAttribute("data-active")).toBe("status");
    fireEvent.click(navButtons()[0]);
    expect(useLayoutStore.getState().activePanelTab).toBe("setup");
    expect(body().getAttribute("data-active")).toBe("setup");
  });

  it("adds the debug tab in debug mode only", () => {
    const { unmount } = render(<AgentPanelsDialog />);
    expect(body().getAttribute("data-tabs")).not.toContain("debug");
    unmount();
    render(<AgentPanelsDialog isDebugMode />);
    expect(body().getAttribute("data-tabs")).toContain("debug");
  });

  it("keeps Reset as the last nav entry and asks the Setup panel for it", () => {
    render(<AgentPanelsDialog />);
    const buttons = navButtons();
    expect(buttons[buttons.length - 1].getAttribute("data-testid")).toBe(
      "panels-dialog-reset",
    );
    const before = useLayoutStore.getState().setupResetSeq;
    fireEvent.click(buttons[buttons.length - 1]);
    expect(useLayoutStore.getState().setupResetSeq).toBe(before + 1);
  });

  it("dots the Tasks nav row while this bot has a task waiting for a human", async () => {
    vi.mocked(pmApi.listPendingReviews).mockResolvedValue([
      { assignee: "agent-1", status: "submitted" },
    ] as never);
    render(<AgentPanelsDialog />);
    expect(await screen.findByTestId("panels-dialog-tasks-review-dot")).toBeTruthy();
  });

  it("leaves the Tasks nav row clean when the waiting task belongs to another bot", async () => {
    vi.mocked(pmApi.listPendingReviews).mockResolvedValue([
      { assignee: "agent-2", status: "submitted" },
    ] as never);
    render(<AgentPanelsDialog />);
    await waitFor(() => expect(pmApi.listPendingReviews).toHaveBeenCalled());
    expect(screen.queryByTestId("panels-dialog-tasks-review-dot")).toBeNull();
  });

  it("lands a remembered workspace tab on a panel it actually carries", async () => {
    useLayoutStore.setState({ activePanelTab: "workspace" });
    await act(async () => {
      render(<AgentPanelsDialog />);
    });
    expect(body().getAttribute("data-active")).toBe("setup");
    expect(useLayoutStore.getState().activePanelTab).toBe("setup");
  });

  // The panel bodies are RightPanel's own and paint themselves
  // `bg-right-panel` — one step BELOW page-bg, which is the wrong reading
  // inside a dialog (Settings' pane is `modal-surface`, one step above). The
  // body re-points the token so the same card grammar lands on the same
  // colour in both dialogs; without it every panel card is a shade bright.
  it("re-points the right-panel surface on the dialog body", () => {
    render(<AgentPanelsDialog />);
    const pane = body().parentElement!;
    expect(pane.className).toContain("dialog-panel-surface");
    expect(pane.className).toContain("bg-modal-surface");

    const css = readFileSync(resolve(__dirname, "../../styles/globals.css"), "utf8");
    // Read the rule itself: the class on the div is only paint if the token
    // re-point ships with it.
    expect(css).toMatch(
      /\.dialog-panel-surface\s*\{\s*--color-right-panel:\s*var\(--color-modal-surface\);\s*\}/,
    );
  });
});