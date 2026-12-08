/**
 * Shell windows — which node has one open, where it sits, and what it is
 * doing (ADR-129 §7.3). This is the business layer: it owns the session
 * table keyed by node, the window geometry, the z-order and the status
 * machine, and it delegates every transport detail to `lib/shellConnection`.
 *
 * Three deliberate boundaries:
 *
 * 1. **One session per node, desktop-side.** ADR-129 §7.3 (m1): `openShell`
 *    is idempotent and merely raises + focuses an existing window. The node's
 *    limit of 4 is a *server-side* safety ceiling for other devices, not a
 *    quota this UI is supposed to fill.
 * 2. **Terminal bytes never enter React state.** Output is pushed to whoever
 *    subscribed with `subscribeShellOutput` (one xterm per window), so a
 *    `yes`-flooded terminal re-renders nothing. Chunks that arrive before the
 *    pane mounts are buffered, not dropped.
 * 3. **Nothing is persisted.** Window geometry, z-order and sessions live in
 *    memory only: a shell session cannot survive a reload — the PTY is on the
 *    far side of a socket.
 */

import { create } from "zustand";
import { getGatewayUrl } from "../lib/config";
import { connectShell, type ShellConnection } from "../lib/shellConnection";
import { killShellSession, listShellSessions } from "../lib/shellApi";
import { acquire } from "../lib/session/tokens";
import type { ShellSessionState, ShellSessionView } from "../lib/types";
import { log } from "../lib/logger";

/** Geometry the first window opens at, and the floor it may shrink to. */
export const SHELL_DEFAULT_SIZE = { w: 720, h: 440 };
export const SHELL_MIN_SIZE = { w: 420, h: 240 };
/** Cascade step for a second, third… node's window, so they do not stack blind. */
const CASCADE_STEP = 28;
/** Cap on bytes buffered before a pane subscribes (one screen-ish worth). */
const PENDING_CHUNK_LIMIT = 64;

interface ShellStore {
  /** nodeId → window state. At most one entry per node. */
  sessions: Record<string, ShellSessionState>;
  /** nodeId → ids of the node's *other* sessions, refreshed on demand. */
  sessionLists: Record<string, ShellSessionView[]>;
  openShell: (nodeId: string, nodeName: string) => void;
  closeShell: (nodeId: string) => void;
  focusShell: (nodeId: string) => void;
  setWindow: (
    nodeId: string,
    patch: Partial<ShellSessionState["window"]>,
  ) => void;
  /** Reconnect after a lost transport or a shell that exited: fresh PTY. */
  reconnectShell: (nodeId: string) => void;
  refreshSessions: (nodeId: string) => Promise<void>;
  killSession: (nodeId: string, sessionId: string) => Promise<void>;
}

// ── module-level, deliberately outside React ──────────────────────────

const connections = new Map<string, ShellConnection>();
const outputListeners = new Map<string, Set<(bytes: Uint8Array) => void>>();
const pendingOutput = new Map<string, Uint8Array[]>();
let zCounter = 10;

/**
 * A connect is a multi-await chain (token lease → socket upgrade → `ready`),
 * and the user can invalidate it halfway through by reconnecting or closing the
 * window. Each attempt therefore carries a generation: a connect that resolves
 * with a stale one closes its own socket instead of publishing it.
 *
 * Without this, "reconnect" clicked twice leaves the first socket open and
 * unreferenced — one of the node's four PTY slots held by a window nobody can
 * see or close, until the 20-minute idle timeout reclaims it.
 */
const connectGeneration = new Map<string, number>();

function bumpGeneration(nodeId: string): number {
  const next = (connectGeneration.get(nodeId) ?? 0) + 1;
  connectGeneration.set(nodeId, next);
  return next;
}

/**
 * Subscribe to one node's terminal output. Returns the unsubscribe function;
 * bytes buffered before the first subscriber are flushed synchronously into
 * it, so a fast shell cannot lose its banner.
 */
export function subscribeShellOutput(
  nodeId: string,
  listener: (bytes: Uint8Array) => void,
): () => void {
  let set = outputListeners.get(nodeId);
  if (!set) {
    set = new Set();
    outputListeners.set(nodeId, set);
  }
  set.add(listener);
  const buffered = pendingOutput.get(nodeId);
  if (buffered) {
    pendingOutput.delete(nodeId);
    for (const chunk of buffered) listener(chunk);
  }
  return () => {
    const current = outputListeners.get(nodeId);
    if (!current) return;
    current.delete(listener);
    if (current.size === 0) outputListeners.delete(nodeId);
  };
}

function dispatchOutput(nodeId: string, bytes: Uint8Array): void {
  const listeners = outputListeners.get(nodeId);
  if (listeners && listeners.size > 0) {
    for (const listener of listeners) listener(bytes);
    return;
  }
  const buffered = pendingOutput.get(nodeId) ?? [];
  buffered.push(bytes.slice());
  // A shell that floods before the pane mounts loses its *oldest* bytes, not
  // the newest: the user is about to look at the bottom of the screen.
  if (buffered.length > PENDING_CHUNK_LIMIT) buffered.shift();
  pendingOutput.set(nodeId, buffered);
}

/** Write stdin to the node's live session. No-op when it is not open. */
export function writeShellInput(nodeId: string, bytes: Uint8Array): void {
  connections.get(nodeId)?.send(bytes);
}

/** Tell the node the terminal became this size (it clamps). */
export function resizeShell(nodeId: string, cols: number, rows: number): void {
  connections.get(nodeId)?.resize({ cols, rows });
}

/** Byte counters for the window footer; `null` before the socket exists. */
export function shellTraffic(nodeId: string): { bytesIn: number; bytesOut: number } | null {
  const conn = connections.get(nodeId);
  return conn ? conn.stats : null;
}

function dropRuntime(nodeId: string): void {
  // Invalidate any connect still in flight for this node.
  bumpGeneration(nodeId);
  connections.get(nodeId)?.close();
  connections.delete(nodeId);
  pendingOutput.delete(nodeId);
  outputListeners.delete(nodeId);
}

function cascadePosition(index: number): { x: number; y: number } {
  const baseX = 120 + index * CASCADE_STEP;
  const baseY = 96 + index * CASCADE_STEP;
  return { x: baseX, y: baseY };
}

export const useShellStore = create<ShellStore>((set, get) => {
  /** Patch one node's state if it still exists (frames land after close). */
  const patch = (nodeId: string, p: Partial<ShellSessionState>) =>
    set((s) => {
      const cur = s.sessions[nodeId];
      if (!cur) return s;
      return { sessions: { ...s.sessions, [nodeId]: { ...cur, ...p } } };
    });

  const openShell = (nodeId: string, nodeName: string) => {
    const existing = get().sessions[nodeId];
    if (existing) {
      get().focusShell(nodeId);
      return;
    }
    const index = Object.keys(get().sessions).length;
    const { x, y } = cascadePosition(index);
    zCounter += 1;
    set((s) => ({
      sessions: {
        ...s.sessions,
        [nodeId]: {
          nodeId,
          nodeName,
          status: "connecting",
          sessionId: null,
          attempt: 0,
          window: {
            x,
            y,
            w: SHELL_DEFAULT_SIZE.w,
            h: SHELL_DEFAULT_SIZE.h,
            minimized: false,
            z: zCounter,
          },
        },
      },
    }));
    void startSession(nodeId);
  };

  const startSession = async (nodeId: string) => {
    const generation = bumpGeneration(nodeId);
    const conn = await (async () => {
      const token = await acquire();
      return connectShell({
        baseUrl: getGatewayUrl(),
        nodeId,
        token,
        // The pane reports its real geometry on mount; this is the seed both
        // sides agree on before the first pixel.
        size: { cols: 80, rows: 24 },
        handlers: {
          onReady: (frame) =>
            patch(nodeId, {
              status: "open",
              sessionId: frame.session_id,
              shell: frame.shell,
              cwd: frame.cwd,
              error: undefined,
              exit: undefined,
              transportLost: false,
            }),
          onOutput: (bytes) => dispatchOutput(nodeId, bytes),
          onExit: (frame) =>
            patch(nodeId, {
              status: "exited",
              exit: { code: frame.code, reason: frame.reason },
            }),
          onError: (frame) =>
            patch(nodeId, {
              status: "error",
              error: { code: frame.code, message: frame.message },
            }),
          onTransportLost: () => {
            // ADR-129 §17.1③: a lost tunnel is not a resumable session. Keep
            // the scrollback, mark it lost, offer "reconnect" (new PTY).
            log.warn("[shell] transport lost", { nodeId });
            patch(nodeId, { status: "error", transportLost: true });
          },
        },
      });
    })()
      .then((c) => c)
      .catch((err: unknown) => {
        const message = err instanceof Error ? err.message : String(err);
        log.warn("[shell] connect failed", { nodeId, message });
        patch(nodeId, {
          status: "error",
          error: { code: "connect_failed", message },
        });
        return null;
      });
    // The window may have been closed, or another attempt started, while the
    // handshake was in flight: this socket is then an orphan that would hold a
    // server-side PTY slot, so it closes itself.
    if (!conn) return;
    if (generation !== (connectGeneration.get(nodeId) ?? 0) || !get().sessions[nodeId]) {
      conn.close();
      return;
    }
    connections.set(nodeId, conn);
  };

  return {
    sessions: {},
    sessionLists: {},

    openShell,

    closeShell: (nodeId) => {
      dropRuntime(nodeId);
      set((s) => {
        if (!s.sessions[nodeId]) return s;
        const sessions = { ...s.sessions };
        delete sessions[nodeId];
        const sessionLists = { ...s.sessionLists };
        delete sessionLists[nodeId];
        return { sessions, sessionLists };
      });
    },

    focusShell: (nodeId) =>
      set((s) => {
        const cur = s.sessions[nodeId];
        if (!cur) return s;
        zCounter += 1;
        return {
          sessions: {
            ...s.sessions,
            [nodeId]: { ...cur, window: { ...cur.window, minimized: false, z: zCounter } },
          },
        };
      }),

    setWindow: (nodeId, patchWindow) =>
      set((s) => {
        const cur = s.sessions[nodeId];
        if (!cur) return s;
        return {
          sessions: {
            ...s.sessions,
            [nodeId]: { ...cur, window: { ...cur.window, ...patchWindow } },
          },
        };
      }),

    reconnectShell: (nodeId) => {
      const cur = get().sessions[nodeId];
      if (!cur) return;
      dropRuntime(nodeId);
      patch(nodeId, {
        status: "connecting",
        sessionId: null,
        exit: undefined,
        error: undefined,
        transportLost: false,
        // A reconnect is a *new* PTY, so it gets a new terminal pane (the old
        // xterm's scrollback belongs to a process that no longer exists).
        attempt: (cur.attempt ?? 0) + 1,
      });
      void startSession(nodeId);
    },

    refreshSessions: async (nodeId) => {
      try {
        const list = await listShellSessions(nodeId);
        set((s) => ({ sessionLists: { ...s.sessionLists, [nodeId]: list } }));
      } catch (err) {
        log.warn("[shell] list sessions failed", {
          nodeId,
          message: err instanceof Error ? err.message : String(err),
        });
      }
    },

    killSession: async (nodeId, sessionId) => {
      try {
        await killShellSession(nodeId, sessionId);
      } catch (err) {
        log.warn("[shell] kill session failed", {
          nodeId,
          message: err instanceof Error ? err.message : String(err),
        });
      }
      await get().refreshSessions(nodeId);
    },
  };
});
