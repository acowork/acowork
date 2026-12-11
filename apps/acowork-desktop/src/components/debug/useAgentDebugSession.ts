/**
 * useAgentDebugSession — keeps the debug store attached to the selected agent
 * while that agent is in DevMode.
 *
 * The attach/detach pair used to live in `RightPanel.tsx`, back when the debug
 * tab was one of its own tabs. It is not a pane concern: the debug state the
 * store holds feeds several surfaces at once (`AgentDebugPanel`, the chat's
 * `DebugPausedBanner`), so a session must stay live while NO debug surface is
 * on screen. Hence one app-wide mount (AppLayout), and the panel is free to
 * mount/unmount with the dialog.
 *
 * Two facts, two effects — the direction of each is what makes them separate:
 *
 *   - attach:    `debug_state === "enabled"` and the store is not attached to
 *                this agent yet (switch, restart, or a page that appeared
 *                after DevMode was already on).
 *   - detach:    the agent left DevMode or stopped, and the store still holds
 *                an attach.
 *
 * ADR-048 D6: debug RPC goes through the Gateway HTTP reverse proxy and debug
 * events ride the shared MQTT subscription — the broker host is derived from
 * the Gateway URL, so remote mode (Gateway on another host) is fully
 * supported. No local-only guard.
 */
import { useEffect, useRef } from "react";
import { useAgentStore } from "../../stores/agentStore";
import { useDebugStore } from "../../stores/debugStore";

export function useAgentDebugSession(): void {
  const selectedAgentId = useAgentStore((s) => s.selectedAgentId);
  const debugState = useAgentStore((s) =>
    s.selectedAgentId ? s.agents[s.selectedAgentId]?.meta.debug_state : undefined,
  );
  const alive = useAgentStore((s) =>
    s.selectedAgentId ? s.agents[s.selectedAgentId]?.meta.alive : undefined,
  );
  const connected = useDebugStore((s) => s.connected);
  const debugAgentId = useDebugStore((s) => s.debugAgentId);
  const connect = useDebugStore((s) => s.connect);
  const disconnect = useDebugStore((s) => s.disconnect);

  const prevAgentId = useRef<string | null>(null);

  // `debug_state === "enabled"` covers both startup `--dev-mode` and the
  // runtime enable (dev_mode stays false after
  // POST /api/agents/{id}/debug/enable).
  useEffect(() => {
    if (!selectedAgentId) return;
    const agentChanged = selectedAgentId !== prevAgentId.current;
    if (debugState === "enabled" && alive) {
      if (agentChanged || !connected || debugAgentId !== selectedAgentId) {
        connect(selectedAgentId);
      }
    }
    if (agentChanged) prevAgentId.current = selectedAgentId;
  }, [selectedAgentId, debugState, alive, connected, debugAgentId, connect]);

  useEffect(() => {
    if (connected && (debugState !== "enabled" || !alive)) disconnect();
  }, [debugState, alive, connected, disconnect]);
}
