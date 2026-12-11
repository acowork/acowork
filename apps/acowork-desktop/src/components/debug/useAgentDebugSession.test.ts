//! The debug-session lifecycle: attached exactly while the selected agent is
//! in DevMode.
//!
//! It is mounted app-wide (`AppLayout`) rather than by the Debug page, because
//! more than one surface reads the debug store — the chat's `DebugPausedBanner`
//! is on screen while that page is closed. So "the panel is not open" must not
//! mean "the session is detached", and these cases pin the two directions of
//! the attach/detach pair plus the agent switch between them.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, renderHook } from "@testing-library/react";
import { useAgentStore, type AgentStorage } from "../../stores/agentStore";
import { useDebugStore } from "../../stores/debugStore";
import type { AgentInfo } from "../../lib/types";
import { useAgentDebugSession } from "./useAgentDebugSession";

const A = "agent-a";
const B = "agent-b";

const connect = vi.fn();
const disconnect = vi.fn();

function meta(instanceId: string, over: Partial<AgentInfo> = {}): AgentInfo {
  return {
    instance_id: instanceId,
    agent_id: instanceId,
    name: instanceId,
    version: "1.0.0",
    alive: true,
    dev_mode: false,
    debug_state: "disabled",
    debug_port: null,
    ...over,
  } as AgentInfo;
}

function seed(agents: Record<string, Partial<AgentInfo>>, selected: string | null) {
  const store: Record<string, AgentStorage> = {};
  for (const [id, over] of Object.entries(agents)) {
    store[id] = { meta: meta(id, over), profile: {}, sessions: [] } as unknown as AgentStorage;
  }
  useAgentStore.setState({ agents: store, selectedAgentId: selected });
}

function seedDebug(over: Partial<{ connected: boolean; debugAgentId: string | null }> = {}) {
  useDebugStore.setState({
    connected: false,
    debugAgentId: null,
    ...over,
    connect,
    disconnect,
  } as never);
}

describe("useAgentDebugSession", () => {
  beforeEach(() => {
    seedDebug();
  });

  afterEach(() => {
    vi.clearAllMocks();
  });

  it("attaches to a running agent that is already in DevMode", () => {
    seed({ [A]: { debug_state: "enabled" } }, A);
    renderHook(() => useAgentDebugSession());
    expect(connect).toHaveBeenCalledWith(A);
    expect(disconnect).not.toHaveBeenCalled();
  });

  it("stays out of the way while DevMode is off — the default", () => {
    seed({ [A]: { debug_state: "disabled" } }, A);
    renderHook(() => useAgentDebugSession());
    expect(connect).not.toHaveBeenCalled();
    expect(disconnect).not.toHaveBeenCalled();
  });

  it("detaches when the agent leaves DevMode", () => {
    seed({ [A]: { debug_state: "enabled" } }, A);
    seedDebug({ connected: true, debugAgentId: A });
    const { rerender } = renderHook(() => useAgentDebugSession());
    act(() => seed({ [A]: { debug_state: "disabled" } }, A));
    rerender();
    expect(disconnect).toHaveBeenCalled();
  });

  it("detaches when the agent stops, even with DevMode still flagged", () => {
    seed({ [A]: { debug_state: "enabled" } }, A);
    seedDebug({ connected: true, debugAgentId: A });
    const { rerender } = renderHook(() => useAgentDebugSession());
    act(() => seed({ [A]: { debug_state: "enabled", alive: false } }, A));
    rerender();
    expect(disconnect).toHaveBeenCalled();
  });

  it("follows the selection: attaches to the newly selected DevMode agent", () => {
    seed({ [A]: { debug_state: "enabled" }, [B]: { debug_state: "enabled" } }, A);
    const { rerender } = renderHook(() => useAgentDebugSession());
    expect(connect).toHaveBeenLastCalledWith(A);
    act(() => seed({ [A]: { debug_state: "enabled" }, [B]: { debug_state: "enabled" } }, B));
    rerender();
    expect(connect).toHaveBeenLastCalledWith(B);
  });

  it("does nothing at all with no agent selected", () => {
    seed({ [A]: { debug_state: "enabled" } }, null);
    renderHook(() => useAgentDebugSession());
    expect(connect).not.toHaveBeenCalled();
  });
});
