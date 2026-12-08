/**
 * Shell sessions — which node has one, and what it is doing (ADR-130 §7.3).
 * This is the business layer: it owns the session table keyed by node and the
 * status machine, and it delegates every transport detail to
 * `lib/shellConnection`.
 *
 * Where a session is *shown* is deliberately not modelled here: ADR-130 §7.3
 * makes a shell a tab in the editor pane, so the tab model lives in
 * `fileEditorStore` and `lib/shellTabs.ts` welds the two together (open a tab
 * → start a session; close the tab → end it). This store knows nothing
 * about geometry, z-order or tabs — that is what makes the tab move cheap.
 *
 * Three deliberate boundaries:
 *
 * 1. **One session per node, desktop-side.** `openShell` is idempotent: a
 *    second call for the same node reuses the running session. The node's
 *    limit of 4 is a *server-side* safety ceiling for other devices, not a
 *    quota this UI is supposed to fill.
 * 2. **Terminal bytes never enter React state.** Output is pushed to whoever
 *    subscribed with `subscribeShellOutput` (one xterm per tab), so a
 *    `yes`-flooded terminal re-renders nothing. Chunks that arrive before the
 *    pane mounts are buffered, not dropped.
 * 3. **Nothing is persisted.** Sessions live in memory only: a shell session
 *    cannot survive a reload — the PTY is on the far side of a socket.
 */

import { create } from "zustand";
import { getGatewayUrl } from "../lib/config";
import { connectShell, type ShellConnection } from "../lib/shellConnection";
import { killShellSession, listShellSessions } from "../lib/shellApi";
import { acquire } from "../lib/session/tokens";
import { beginShellAttempt, noteShellStage } from "../lib/shellDiagnostics";
import type { ShellSessionState, ShellSessionView } from "../lib/types";
import { log } from "../lib/logger";

/** What the node is told before the pane has measured itself. */
const SEED_SIZE = { cols: 80, rows: 24 };
/** Cap on bytes buffered before a pane subscribes (one screen-ish worth). */
const PENDING_CHUNK_LIMIT = 64;

interface ShellStore {
  /** nodeId → session state. At most one entry per node. */
  sessions: Record<string, ShellSessionState>;
  /** nodeId → ids of the node's *other* sessions, refreshed on demand. */
  sessionLists: Record<string, ShellSessionView[]>;
  /**
   * Start (or reuse) this node's session. Idempotent.
   *
   * `cwd` is where the prompt should start (ADR-130 §7.1). It applies to a
   * **new** session only: the session table is keyed by node (ADR-130 §7.3,
   * one session per node desktop-side), so a second caller reuses whatever is
   * already running and its request is dropped — the user can `cd`.
   */
  openShell: (nodeId: string, nodeName: string, opts?: { cwd?: string }) => void;
  /** End the session and forget it: the tab that showed it is gone. */
  closeShell: (nodeId: string) => void;
  /** Reconnect after a lost transport or a shell that exited: fresh PTY. */
  reconnectShell: (nodeId: string) => void;
  refreshSessions: (nodeId: string) => Promise<void>;
  killSession: (nodeId: string, sessionId: string) => Promise<void>;
}

// ── module-level, deliberately outside React ──────────────────────────

const connections = new Map<string, ShellConnection>();
const outputListeners = new Map<string, Set<(bytes: Uint8Array) => void>>();
const pendingOutput = new Map<string, Uint8Array[]>();
/**
 * The geometry the pane last reported, per node.
 *
 * Kept outside React and outside the connection because it has to survive the
 * gap *before* there is a connection: the pane mounts, measures itself and
 * reports 120×44 while the socket is still handshaking. Seeding the handshake
 * with that number is what makes the first prompt the right shape — with the
 * old constant seed the node stayed 80×24 for the whole session and ConPTY
 * painted a narrow screen into a wide viewport.
 */
const lastSize = new Map<string, { cols: number; rows: number }>();

/**
 * The directory each node's session was asked to start in, per node.
 *
 * Outside React for the same reason as `lastSize`: it has to survive the gap
 * between the click and the handshake, and a **reconnect** is a new PTY that
 * belongs to the same tab — a workspace shell that came back in `$HOME` would
 * be a different thing than the one the user was in.
 */
const requestedCwd = new Map<string, string>();
/**
 * Keys typed while the session was still `connecting`, per node.
 *
 * The transport cannot help here: until `connectShell` resolves there is no
 * `ShellConnection` to hand bytes to, so `writeShellInput` used to drop them.
 * The window is small but real — acquring the token and the WS handshake both
 * happen inside it — and silently eating keystrokes is not acceptable when a
 * few bytes of buffer fixes it. Bounded so a dead connection cannot grow it.
 */
const pendingInput = new Map<string, Uint8Array[]>();
const PENDING_INPUT_LIMIT = 8192;

/**
 * Ceiling on the whole "click the icon → socket open" path: token acquisition
 * plus the WS handshake. Without it, a wedged token service leaves the tab at
 * `connecting` with no timer and no way out but closing it — the same silent
 * hang the transport-level clocks exist to prevent, one layer higher.
 */
const CONNECT_DEADLINE_MS = 20_000;

/**
 * A connect is a multi-await chain (token lease → socket upgrade → `ready`),
 * and the user can invalidate it halfway through by reconnecting or closing the
 * window. Each attempt therefore carries a generation: a connect that resolves
 * with a stale one closes its own socket instead of publishing it.
 *
 * Without this, "reconnect" clicked twice leaves the first socket open and
 * unreferenced — one of the node's four PTY slots held by a tab nobody can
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

/** Write stdin to the node's live session, or buffer it while connecting. */
export function writeShellInput(nodeId: string, bytes: Uint8Array): void {
  const conn = connections.get(nodeId);
  if (conn) {
    conn.send(bytes);
    return;
  }
  // No session at all means the user is not looking at a shell on this node
  // any more — drop rather than grow a buffer nobody will ever flush.
  if (!useShellStore.getState().sessions[nodeId]) return;
  const buffered = pendingInput.get(nodeId) ?? [];
  const total = buffered.reduce((n, b) => n + b.byteLength, 0);
  if (total + bytes.byteLength > PENDING_INPUT_LIMIT) return;
  buffered.push(bytes.slice());
  pendingInput.set(nodeId, buffered);
}

/** Tell the node the terminal became this size (it clamps). */
export function resizeShell(nodeId: string, cols: number, rows: number): void {
  const size = {
    cols: Math.max(1, Math.round(cols)),
    rows: Math.max(1, Math.round(rows)),
  };
  // Remembered even with no connection yet — see `lastSize`.
  lastSize.set(nodeId, size);
  connections.get(nodeId)?.resize(size);
}

/** Byte counters for the pane footer; `null` before the socket exists. */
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
  pendingInput.delete(nodeId);
  outputListeners.delete(nodeId);
}

export const useShellStore = create<ShellStore>((set, get) => {
  /** Patch one node's state if it still exists (frames land after close). */
  const patch = (nodeId: string, p: Partial<ShellSessionState>) =>
    set((s) => {
      const cur = s.sessions[nodeId];
      if (!cur) return s;
      return { sessions: { ...s.sessions, [nodeId]: { ...cur, ...p } } };
    });

  const openShell = (nodeId: string, nodeName: string, opts?: { cwd?: string }) => {
    // Idempotent: a second click (or a tab restored before its session) must
    // not spawn a second PTY on the machine.
    if (get().sessions[nodeId]) return;
    // The user's half of the timeline starts here — every stage below is
    // stamped against this instant, which is what makes "30 seconds" divisible
    // into "before the socket" and "after it".
    beginShellAttempt(nodeId);
    // Recorded before the socket exists: the connect below reads it, and so
    // does every later reconnect (see `requestedCwd`).
    if (opts?.cwd) requestedCwd.set(nodeId, opts.cwd);
    set((s) => ({
      sessions: {
        ...s.sessions,
        [nodeId]: {
          nodeId,
          nodeName,
          status: "connecting",
          sessionId: null,
          attempt: 0,
        },
      },
    }));
    void startSession(nodeId);
  };

  const startSession = async (nodeId: string) => {
    const generation = bumpGeneration(nodeId);
    /**
     * A connection's frames are only meaningful to the attempt that opened it.
     * After a reconnect the *old* socket can still deliver a queued frame (or
     * a close) while the new attempt is still connecting; patching the state
     * from it would show the new terminal as `open` on the old PTY's word.
     * Same reason `dispatchOutput` is gated: bytes from the dead PTY must not
     * land in the new xterm.
     */
    const owns = () => generation === (connectGeneration.get(nodeId) ?? 0);
    const patchOwn = (p: Partial<ShellSessionState>) => {
      if (!owns()) return;
      patch(nodeId, p);
    };
    const attempt = (async () => {
      const token = await acquire();
      // The timeline's second stage: everything the user waits for before the
      // socket even exists happens here and leaves no other trace.
      noteShellStage(nodeId, "token", get().sessions[nodeId]?.status);
      // Read the geometry as late as possible: the pane fits itself on mount,
      // which usually lands inside this gap, and the handshake URL is what the
      // node spawns the PTY with. Asking the store at the last moment is what
      // makes that first prompt the right shape instead of 80×24.
      const seed = lastSize.get(nodeId) ?? SEED_SIZE;
      noteShellStage(nodeId, "socket", get().sessions[nodeId]?.status);
      return connectShell({
        baseUrl: getGatewayUrl(),
        nodeId,
        token,
        // The pane reports its real geometry on mount; this is the seed both
        // sides agree on before the first pixel.
        size: seed,
        cwd: requestedCwd.get(nodeId),
        handlers: {
          onReady: (frame) => {
            noteShellStage(nodeId, "ready", "open");
            patchOwn({
              status: "open",
              sessionId: frame.session_id,
              shell: frame.shell,
              cwd: frame.cwd,
              error: undefined,
              exit: undefined,
              transportLost: false,
            });
          },
          onOutput: (bytes) => {
            // The stage the user actually sees: the first byte the node sent.
            // Whether it was *drawn* is the pane's half of the timeline.
            noteShellStage(nodeId, "firstByte", get().sessions[nodeId]?.status);
            if (owns()) dispatchOutput(nodeId, bytes);
          },
          onExit: (frame) =>
            patchOwn({
              status: "exited",
              exit: { code: frame.code, reason: frame.reason },
            }),
          onError: (frame) =>
            patchOwn({
              status: "error",
              error: { code: frame.code, message: frame.message },
            }),
          onTransportLost: (info) => {
            // ADR-130 §17.1③: a lost tunnel is not a resumable session. Keep
            // the scrollback, mark it lost, offer "reconnect" (new PTY).
            if (!owns()) return; // a stale socket dying is not news
            log.warn("[shell] transport lost", {
              nodeId,
              code: info.code,
              reason: info.reason,
            });
            patchOwn({
              status: "error",
              transportLost: true,
              // A refused upgrade arrives as a *policy* close, and its reason
              // is the only thing left of the HTTP answer: keep it so the pane
              // can say "four sessions are already running" instead of "the
              // channel dropped".
              error: info.reason
                ? { code: info.reason, message: info.reason }
                : undefined,
            });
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

    let deadline: ReturnType<typeof setTimeout> | undefined;
    const conn = await Promise.race([
      attempt,
      new Promise<null>((resolve) => {
        deadline = setTimeout(() => {
          log.warn("[shell] connect deadline expired", { nodeId });
          // Invalidate this attempt so the socket that may still arrive finds
          // itself an orphan (below) and closes instead of holding a PTY slot.
          bumpGeneration(nodeId);
          patch(nodeId, {
            status: "error",
            error: {
              code: "connect_timeout",
              message: "the shell connection did not open in time",
            },
          });
          resolve(null);
        }, CONNECT_DEADLINE_MS);
      }),
    ]);
    if (deadline !== undefined) clearTimeout(deadline);
    if (conn === null) {
      // The race was lost: whatever shows up later has no owner.
      void attempt.then(
        (late) => late?.close(),
        () => undefined,
      );
    }
    // The tab may have been closed, or another attempt started, while the
    // handshake was in flight: this socket is then an orphan that would hold a
    // server-side PTY slot, so it closes itself.
    if (!conn) return;
    if (generation !== (connectGeneration.get(nodeId) ?? 0) || !get().sessions[nodeId]) {
      conn.close();
      return;
    }
    connections.set(nodeId, conn);
    // Keys typed during the handshake are delivered now, in order, before
    // anything else can arrive.
    const queued = pendingInput.get(nodeId);
    if (queued) {
      pendingInput.delete(nodeId);
      for (const bytes of queued) conn.send(bytes);
    }
  };

  return {
    sessions: {},
    sessionLists: {},

    openShell,

    closeShell: (nodeId) => {
      dropRuntime(nodeId);
      // The tab is gone, so is the workspace it belonged to: a later session
      // must not inherit a directory nobody asked for this time.
      requestedCwd.delete(nodeId);
      set((s) => {
        if (!s.sessions[nodeId]) return s;
        const sessions = { ...s.sessions };
        delete sessions[nodeId];
        const sessionLists = { ...s.sessionLists };
        delete sessionLists[nodeId];
        return { sessions, sessionLists };
      });
    },

    reconnectShell: (nodeId) => {
      const cur = get().sessions[nodeId];
      if (!cur) return;
      // A reconnect is a fresh PTY on a fresh socket, so it gets its own
      // timeline rather than inheriting the first click's.
      beginShellAttempt(nodeId);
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
