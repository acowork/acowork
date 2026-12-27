/**
 * The agent-panels dialog: the nav it offers, the panel it renders, and the
 * remembered-tab fallback.
 *
 * The bodies are mocked — `RightPanel` needs the Gateway, the Runtime and
 * Tauri, none of which exist here. What this file pins is the wiring that
 * would otherwise fail silently: the workspace must NOT be offered (it stayed
 * in the right pane), the debug page is offered only while the agent is in
 * DevMode — last in the nav when it shows — the Memory page only while the
 * agent's memory MCP is on, and a store tab the dialog does
 * not carry must land on a real one instead of rendering an empty body.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen } from "@testing-library/react";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { AgentPanelsDialog } from "./AgentPanelsDialog";
import { useAgentStore } from "../../stores/agentStore";
import { useGatewayStore } from "../../stores/gatewayStore";
import { useMcpStore } from "../../stores/mcpStore";
import { MEMORY_MCP_SERVER } from "../../lib/toolInventory";
import { useLayoutStore, SETUP_SECTION_TABS } from "../../stores/layoutStore";

const __dirname = dirname(fileURLToPath(import.meta.url));


vi.mock("../debug/AgentDebugPanel", () => ({
  AgentDebugPanel: () => <div data-testid="debug-panel-body" />,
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

/** Flip the selected agent's DevMode, which is what offers the Debug page. */
function seedAgentDebugState(state: "enabled" | "disabled") {
  useAgentStore.setState((s) => {
    const id = s.selectedAgentId;
    const current = id ? s.agents[id] : undefined;
    if (!id || !current) return {};
    return {
      agents: { ...s.agents, [id]: { ...current, meta: { ...current.meta, debug_state: state } } },
    };
  });
}

describe("AgentPanelsDialog", () => {
  beforeEach(() => {
    useAgentStore.setState({
      selectedAgentId: "agent-1",
      agents: {
        "agent-1": {
          meta: { instance_id: "inst-1", agent_id: "agent-1", name: "Tester", alive: true, debug_state: "disabled" },
          profile: {},
          sessions: [],
        },
      },
    } as never);
    useLayoutStore.setState({
      panelsDialogOpen: true,
      activePanelTab: "status",
    });
    // The Memory entry is gated (see `panelsDialogTabs`): service up + this
    // agent's memory MCP switch on. Seed both so the other cases describe the
    // full list, and turn them off in the case that pins the gate.
    useGatewayStore.setState({ memoryService: { ready: true } as never });
    useMcpStore.setState({ activeServers: { "agent-1": [MEMORY_MCP_SERVER] } });
  });

  it("renders nothing while closed", () => {
    useLayoutStore.setState({ panelsDialogOpen: false });
    render(<AgentPanelsDialog />);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("offers every Setup page and the agent panels, never the workspace", () => {
    render(<AgentPanelsDialog />);
    // + 2 panels + the Reset entry at the end of the nav.
    expect(navButtons()).toHaveLength(
      SETUP_SECTION_TABS.length + 3,
    );
    // Tasks is NOT a dialog page — it lives in the right panel's
    // Workspace | Docs | Tasks switch.
    expect(body().getAttribute("data-tabs")).toBe(
      [...SETUP_SECTION_TABS, "status", "memory"].join(","),
    );
  });

  it("hides Host product pages for external agents via capabilities", () => {
    useAgentStore.setState({
      selectedAgentId: "ext-1",
      agents: {
        "ext-1": {
          meta: {
            instance_id: "inst-ext",
            agent_id: "com.acowork.external.dsh",
            name: "DSH",
            alive: true,
            track: "external",
            capabilities_json: JSON.stringify({
              shell_approval: true,
              usage: true,
              mcp: false,
              host_llm: false,
            }),
          },
          profile: {},
          sessions: [],
        },
      },
    } as never);
    render(<AgentPanelsDialog />);
    const tabs = body().getAttribute("data-tabs") ?? "";
    expect(tabs).toContain("setup");
    expect(tabs).toContain("permissions");
    expect(tabs).toContain("status");
    expect(tabs).not.toContain("modelParams");
    expect(tabs).not.toContain("mcpServers");
    expect(tabs).not.toContain("builtinTools");
    expect(tabs).not.toContain("schedules");
  });

  it("drops the Memory entry when the agent's memory MCP is off", () => {
    // The Bug: the nav listed Memory unconditionally, so with the switch off on
    // the MCP Servers page the row was still there — and clicking it set the
    // tab, which `AppLayout`'s fall-back effect bounced back to Status. A dead
    // row in the nav.
    useMcpStore.setState({ activeServers: { "agent-1": ["pm", "workflow"] } });
    render(<AgentPanelsDialog />);
    expect(body().getAttribute("data-tabs")).toBe(
      [...SETUP_SECTION_TABS, "status"].join(","),
    );
    expect(navButtons()).toHaveLength(SETUP_SECTION_TABS.length + 2);
  });

  it("keeps the Memory entry while the switch has not been read yet", () => {
    // `undefined` is an unanswered question, not a "no": reading it as off
    // would blink the entry out on every agent switch, before the read lands.
    useMcpStore.setState({ activeServers: {} });
    render(<AgentPanelsDialog />);
    expect(body().getAttribute("data-tabs")).toContain("memory");
  });

  it("renders the store's tab and follows a nav click", () => {
    render(<AgentPanelsDialog />);
    expect(body().getAttribute("data-active")).toBe("status");
    fireEvent.click(navButtons()[0]);
    expect(useLayoutStore.getState().activePanelTab).toBe("setup");
    expect(body().getAttribute("data-active")).toBe("setup");
  });

  it("offers the Debug page last — but only while the agent is in DevMode", () => {
    const { unmount } = render(<AgentPanelsDialog />);
    expect(body().getAttribute("data-tabs")).not.toContain("debug");
    unmount();

    // DevMode on: the entry appears, at the bottom of the page list.
    seedAgentDebugState("enabled");
    render(<AgentPanelsDialog />);
    expect(body().getAttribute("data-tabs")).toContain("debug");
    // Second to last nav button: Debug is the bottom page, Reset below it.
    fireEvent.click(navButtons()[navButtons().length - 2]);
    expect(useLayoutStore.getState().activePanelTab).toBe("debug");
    // The debug body is NOT a `RightPanel` page any more.
    expect(screen.queryByTestId("panel-body")).toBeNull();
    expect(screen.getByTestId("debug-panel-body")).toBeTruthy();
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

  it("lands a remembered workspace tab on a panel it actually carries", async () => {
    useLayoutStore.setState({ activePanelTab: "workspace" });
    await act(async () => {
      render(<AgentPanelsDialog />);
    });
    expect(body().getAttribute("data-active")).toBe("setup");
    expect(useLayoutStore.getState().activePanelTab).toBe("setup");
  });

  // ADR-135 D19: the chat agent's forbidden face wins over its own manifest
  // silently — a chat definition asking for `shell` runs without it and looks
  // merely broken. The catalog carries what the role took away; the dialog is
  // where the target was picked, so the warning lives there.
  it("warns about the tools the chat role dropped, and only for the chat target", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue({
        ok: true,
        json: async () => ({
          enabled: true,
          subagents: [
            {
              name: "chat",
              display_name: "Chat",
              origin: "package",
              agent_role: "chat",
              dropped_tools: ["shell", "file_write"],
            },
            { name: "researcher", origin: "package", agent_role: "worker" },
          ],
          errors: [],
        }),
      }),
    );
    useLayoutStore.setState({ setupTarget: "chat" });
    await act(async () => {
      render(<AgentPanelsDialog />);
    });
    await act(async () => {});
    expect(screen.getByTestId("chat-dropped-tools").textContent).toContain("shell, file_write");

    // A target the role takes nothing from says nothing.
    await act(async () => {
      useLayoutStore.setState({ setupTarget: "researcher" });
    });
    expect(screen.queryByTestId("chat-dropped-tools")).toBeNull();
    vi.unstubAllGlobals();
  });

  // The panel bodies are RightPanel's own and paint themselves
  // `bg-right-panel` — the rail tone, one step BELOW the plane a dialog's
  // content column sits on. Inside a dialog that body is content, so the
  // token is re-pointed at `page-bg`: the same plane Settings uses, so the
  // shared card (`bg-card-face` + `card-lift`) lifts the same two points in
  // both dialogs instead of sinking into the sheet.
  it("re-points the right-panel surface on the dialog body", () => {
    render(<AgentPanelsDialog />);
    const pane = body().parentElement!;
    expect(pane.className).toContain("dialog-panel-surface");
    expect(pane.className).toContain("bg-page-bg");

    const css = readFileSync(resolve(__dirname, "../../styles/globals.css"), "utf8");
    // Read the rule itself: the class on the div is only paint if the token
    // re-point ships with it.
    expect(css).toMatch(
      /\.dialog-panel-surface\s*\{\s*--color-right-panel:\s*var\(--color-page-bg\);\s*\}/,
    );
  });
});