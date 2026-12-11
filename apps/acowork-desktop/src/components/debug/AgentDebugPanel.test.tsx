//! The bot's Debug page: OFF by default, and only the switch while it is off.
//!
//! Two facts are worth pinning, because both used to be implicit in the right
//! pane's debug tab and neither is obvious from the markup:
//!
//!   1. DevMode off ⇒ the page is the SWITCH alone. The state card, the
//!      context snapshots and the compression log are debug-session output;
//!      showing them for an agent that is not being debugged is noise.
//!   2. The switch is the way in. Flipping it drives the runtime
//!      (`enable_agent_debug`), refreshes the agent list and attaches the debug
//!      store — a door that does not open is exactly the bug this page fixed.
//!
//! Everything below the switch is mocked: `CompressionHistoryCard` and the
//! snapshot tree need the Gateway and Tauri, neither of which exists here.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import i18n from "../../i18n";
import { useAgentStore, type AgentStorage } from "../../stores/agentStore";
import { useChatStore } from "../../stores/chatStore";
import { useDebugStore } from "../../stores/debugStore";
import { useSettingsStore } from "../../stores/settingsStore";
import type { AgentInfo } from "../../lib/types";
import { AgentDebugPanel } from "./AgentDebugPanel";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => ({})) }));
vi.mock("./CompressionHistoryCard", () => ({
  CompressionHistoryCard: () => <div data-testid="compression-history" />,
}));

const AGENT = "agent-1";
const SESSION = "sess-1";

function meta(over: Partial<AgentInfo> = {}): AgentInfo {
  return {
    instance_id: "inst-1",
    agent_id: AGENT,
    name: "Tester",
    version: "1.0.0",
    alive: true,
    dev_mode: false,
    debug_state: "disabled",
    debug_port: null,
    ...over,
  } as AgentInfo;
}

/** The page's one toggle. Read `.checked` directly — this suite has no
 *  jest-dom matchers, and the native input is what the DOM actually carries. */
const debugSwitch = () => screen.getByRole("switch") as HTMLInputElement;

const connect = vi.fn();
const disconnect = vi.fn();
const disableDebugMode = vi.fn(async () => {});
const resume = vi.fn(async () => {});
const pause = vi.fn(async () => {});
const step = vi.fn(async () => {});
const stop = vi.fn(async () => {});
const restart = vi.fn(async () => {});
const fetchAgents = vi.fn(async () => {});

function seed(opts: { debugState?: "enabled" | "disabled"; connected?: boolean } = {}) {
  useAgentStore.setState({
    agents: {
      [AGENT]: { meta: meta({ debug_state: opts.debugState ?? "disabled" }), profile: {}, sessions: [] },
    } as unknown as Record<string, AgentStorage>,
    selectedAgentId: AGENT,
    fetchAgents,
  });
  useChatStore.setState({
    agentStates: { [AGENT]: { activeSessionId: SESSION, sessionStates: {} } },
  } as never);
  useDebugStore.setState({
    connected: opts.connected ?? false,
    debugAgentId: opts.connected ? AGENT : null,
    sessionStates: {
      [SESSION]: {
        iteration: 7,
        phase: "CallingModel",
        debugState: "Stepping",
        paused: false,
        promptTokens: 120,
        completionTokens: 30,
        snapshots: [],
        sectionCache: new Map(),
        hasPendingPatches: false,
        requestParams: null,
      },
    },
    connect,
    disconnect,
    disableDebugMode,
    resume,
    pause,
    step,
    stop,
    restart,
  } as never);
  useSettingsStore.setState({ gatewayMode: "local" } as never);
}

describe("AgentDebugPanel", () => {
  beforeEach(() => {
    vi.mocked(invoke).mockResolvedValue({ enabled: true, already_enabled: false, debug_port: 0 });
    seed();
  });

  afterEach(() => {
    vi.clearAllMocks();
  });

  it("shows the switch alone while DevMode is off", () => {
    render(<AgentDebugPanel />);
    expect(debugSwitch().checked).toBe(false);
    // No session output before the operator commits to a debug session.
    expect(screen.queryByTestId("compression-history")).toBeNull();
    expect(
      screen.queryByText(i18n.t("rightPanel.contextSnapshots", { count: 0 })),
    ).toBeNull();
  });

  it("turns DevMode on from the switch, at the runtime and in the store", async () => {
    render(<AgentDebugPanel />);
    fireEvent.click(debugSwitch());
    await waitFor(() => expect(fetchAgents).toHaveBeenCalled());
    expect(vi.mocked(invoke).mock.calls[0][0]).toBe("enable_agent_debug");
    expect(vi.mocked(invoke).mock.calls[0][1]).toEqual({ agentId: AGENT, debugPort: 0 });
    // Attached synchronously — waiting for the refreshed `debug_state` would
    // flash "connection lost" for a frame.
    expect(connect).toHaveBeenCalledWith(AGENT);
  });

  it("renders the session state and the snapshot card once DevMode is on and attached", () => {
    seed({ debugState: "enabled", connected: true });
    render(<AgentDebugPanel />);
    expect(debugSwitch().checked).toBe(true);
    expect(screen.getByText("#7")).toBeTruthy();
    expect(screen.getByText("CallingModel")).toBeTruthy();
    expect(screen.getByTestId("compression-history")).toBeTruthy();
    expect(
      screen.getByText(i18n.t("rightPanel.contextSnapshots", { count: 0 })),
    ).toBeTruthy();
  });

  it("says so when DevMode is on but the session is not attached", () => {
    seed({ debugState: "enabled", connected: false });
    render(<AgentDebugPanel />);
    expect(screen.getByText(i18n.t("rightPanel.debugConnectionLost"))).toBeTruthy();
    expect(screen.queryByTestId("compression-history")).toBeNull();
  });

  it("turns DevMode off through the store, no agent restart", async () => {
    seed({ debugState: "enabled", connected: true });
    render(<AgentDebugPanel />);
    fireEvent.click(debugSwitch());
    await waitFor(() => expect(disableDebugMode).toHaveBeenCalled());
  });

  it("refuses to switch on where the debug RPC cannot reach (relay mode)", () => {
    useSettingsStore.setState({ gatewayMode: "relay" } as never);
    render(<AgentDebugPanel />);
    expect(debugSwitch().disabled).toBe(true);
    expect(screen.getByText(i18n.t("rightPanel.debugRemoteUnavailable"))).toBeTruthy();
  });
});
