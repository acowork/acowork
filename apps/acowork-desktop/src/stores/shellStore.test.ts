/**
 * `shellStore` is the business layer, so what is pinned here is behaviour the
 * rest of the app depends on:
 *
 * - **One session per node.** Calling `openShell` twice must reuse the running
 *   session, not open a second PTY — the node's limit of 4 is a server-side
 *   safety ceiling, not a quota this UI fills. Where the session is *shown* is
 *   the tab model's business (`lib/shellTabs.ts`), not this store's.
 * - The output path never touches React state: bytes go to subscribers, and
 *   bytes that arrive before a subscriber exists are buffered, not dropped.
 * - A transport loss and a clean exit are different states, because they need
 *   different sentences in the pane.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const h = vi.hoisted(() => {
  const conn = {
    send: vi.fn(),
    resize: vi.fn(),
    close: vi.fn(),
    stats: { bytesIn: 0, bytesOut: 0 },
  };
  return {
    conn,
    connectShell: vi.fn(),
    handlers: { current: null as null | Record<string, (arg?: unknown) => void> },
  };
});

vi.mock("../lib/shellConnection", () => ({
  connectShell: h.connectShell.mockImplementation(
    async (opts: { handlers: Record<string, (arg?: unknown) => void> }) => {
      h.handlers.current = opts.handlers;
      return h.conn;
    },
  ),
}));

vi.mock("../lib/session/tokens", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../lib/session/tokens")>();
  return { ...actual, acquire: async () => "token-1" };
});

import { __resetShellDiagnosticsForTests } from "../lib/shellDiagnostics";
import {
  resizeShell,
  subscribeShellOutput,
  useShellStore,
  writeShellInput,
} from "./shellStore";

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

/** Hold `connectShell` open so a test can act during the handshake. */
function deferConnect() {
  let release: (value: typeof h.conn) => void = () => {};
  const promise = new Promise<typeof h.conn>((resolve) => {
    release = resolve as (value: typeof h.conn) => void;
  });
  h.connectShell.mockImplementationOnce(async () => promise);
  return { resolve: release };
}

describe("shellStore", () => {
  beforeEach(() => {
    useShellStore.setState({ sessions: {}, sessionLists: {} });
    h.connectShell.mockClear();
    h.conn.send.mockClear();
    h.conn.resize.mockClear();
    h.conn.close.mockClear();
    h.handlers.current = null;
  });

  // Every `openShell` starts a shell open timeline; its report timer belongs to
  // this file's test, not to whatever runs next.
  afterEach(() => __resetShellDiagnosticsForTests());

  it("runs one session per node and reuses it on a second open", async () => {
    const { openShell } = useShellStore.getState();
    openShell("n-1", "box-1");
    await flush();

    openShell("n-1", "box-1");
    await flush();

    const sessions = useShellStore.getState().sessions;
    expect(Object.keys(sessions)).toEqual(["n-1"]);
    // One PTY on the machine, not two: the second open is a no-op.
    expect(h.connectShell).toHaveBeenCalledTimes(1);
  });

  /**
   * Regression (found on a real node, not in a unit test): the terminal pane
   * measures itself on mount, which is *while* the socket is still
   * handshaking. That resize used to be dropped — there was no connection
   * object yet — so the PTY stayed at the 80×24 seed while xterm was the real
   * size. ConPTY then painted an 80-column screen with absolute cursor moves
   * into a much larger viewport: the prompt showed up in the middle of a
   * full-screen `ls`, and the viewport never looked scrolled to the bottom.
   * The measured geometry must therefore be *state* that survives the gap.
   */
  it("sends the geometry the pane measured before the socket opened", async () => {
    const deferred = deferConnect();
    const { openShell } = useShellStore.getState();
    openShell("n-geom", "box");
    // The pane mounts and fits itself before `connectShell` resolves.
    resizeShell("n-geom", 120, 40);
    await flush();

    deferred.resolve(h.conn);
    await flush();

    // The handshake URL is what the node spawns the PTY with, so the measured
    // size has to be in it — not a hard-coded 80×24 seed.
    const size = h.connectShell.mock.calls.at(-1)?.[0].size;
    expect(size).toEqual({ cols: 120, rows: 40 });
    // A later fit still goes over the wire as a resize frame.
    resizeShell("n-geom", 100, 30);
    expect(h.conn.resize).toHaveBeenCalledWith({ cols: 100, rows: 30 });
  });

  it("delivers keys typed while the session is still connecting", async () => {
    const deferred = deferConnect();
    const { openShell } = useShellStore.getState();
    openShell("n-keys", "box");
    writeShellInput("n-keys", new Uint8Array([0x6c, 0x73])); // "ls"
    await flush();
    expect(h.conn.send).not.toHaveBeenCalled();

    deferred.resolve(h.conn);
    await flush();

    expect(h.conn.send).toHaveBeenCalledTimes(1);
    expect(h.conn.send).toHaveBeenCalledWith(new Uint8Array([0x6c, 0x73]));
  });

  /**
   * One layer above the transport clocks: the tab must not be able to sit at
   * `connecting` forever because token acquisition or the handshake wedged.
   * On expiry the attempt is invalidated, so a socket that opens afterwards is
   * closed rather than left holding one of the node's four PTY slots.
   */
  it("gives up on a handshake that never finishes and closes the late socket", async () => {
    vi.useFakeTimers();
    try {
      const deferred = deferConnect();
      const { openShell } = useShellStore.getState();
      openShell("n-slow", "box");
      await vi.advanceTimersByTimeAsync(21_000);

      const session = useShellStore.getState().sessions["n-slow"];
      expect(session.status).toBe("error");
      expect(session.error?.code).toBe("connect_timeout");

      // The socket finally opens — with no owner left, it closes itself.
      deferred.resolve(h.conn);
      await vi.advanceTimersByTimeAsync(0);
      expect(h.conn.close).toHaveBeenCalled();

      // ...and it must not be adopted as this node's connection.
      writeShellInput("n-slow", new Uint8Array([1]));
      await vi.advanceTimersByTimeAsync(0);
      expect(h.conn.send).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  /**
   * Two clients on the *same desktop* is one session per node by design, but a
   * reconnect replaces the connection while the old socket may still deliver a
   * queued frame. Frames from an attempt that no longer owns the session must
   * not touch it — otherwise the new terminal says `open` on the old PTY's
   * word, and old output lands in the new xterm.
   */
  it("ignores frames from a connection that no longer owns the session", async () => {
    const { openShell, reconnectShell } = useShellStore.getState();
    openShell("n-stale", "box");
    await flush();
    const first = h.handlers.current;
    expect(first).not.toBeNull();

    reconnectShell("n-stale");
    const second = deferConnect(); // the new attempt is still connecting
    void second;
    await flush();

    // The dead connection speaks up anyway.
    first?.onReady?.({
      t: "ready",
      session_id: "old",
      shell: "pwsh",
      cwd: "/",
      proto: 1,
    });
    first?.onTransportLost?.({ code: 1006, reason: "" });

    const session = useShellStore.getState().sessions["n-stale"];
    expect(session.status).toBe("connecting");
    expect(session.sessionId).toBeNull();
  });

  /**
   * A refused upgrade has no HTTP status left to read, so the Gateway says why
   * in the policy close's reason. It has to reach the user: "this machine
   * already has four shells" is actionable, "the channel dropped" is not.
   */
  it("keeps the close reason so the pane can name a refused upgrade", async () => {
    const { openShell } = useShellStore.getState();
    openShell("n-full", "box");
    await flush();
    h.handlers.current?.onReady?.({
      t: "ready",
      session_id: "s",
      shell: "pwsh",
      cwd: "C:\\",
      proto: 1,
    });
    h.handlers.current?.onTransportLost?.({
      code: 1008,
      reason: "shell_session_limit",
    });

    const session = useShellStore.getState().sessions["n-full"];
    expect(session.status).toBe("error");
    expect(session.error?.code).toBe("shell_session_limit");
  });

  it("does not buffer keys for a node with no session", async () => {
    writeShellInput("n-none", new Uint8Array([1]));
    await flush();
    expect(h.conn.send).not.toHaveBeenCalled();
  });

  it("keys one session per node, independently", async () => {
    const { openShell } = useShellStore.getState();
    openShell("n-1", "box-1");
    openShell("n-2", "box-2");
    await flush();
    const sessions = useShellStore.getState().sessions;
    expect(Object.keys(sessions).sort()).toEqual(["n-1", "n-2"]);
    expect(h.connectShell).toHaveBeenCalledTimes(2);
  });

  it("becomes open on ready and exited on exit", async () => {
    useShellStore.getState().openShell("n-1", "box-1");
    await flush();
    expect(useShellStore.getState().sessions["n-1"].status).toBe("connecting");

    h.handlers.current?.onReady?.({
      t: "ready",
      session_id: "s-1",
      shell: "bash",
      cwd: "/home/x",
      proto: 1,
    });
    let s = useShellStore.getState().sessions["n-1"];
    expect(s.status).toBe("open");
    expect(s.sessionId).toBe("s-1");
    expect(s.cwd).toBe("/home/x");

    h.handlers.current?.onExit?.({ t: "exit", code: 0, reason: "shell_exited" });
    s = useShellStore.getState().sessions["n-1"];
    expect(s.status).toBe("exited");
    expect(s.exit).toEqual({ code: 0, reason: "shell_exited" });
  });

  it("keeps a lost transport distinct from a clean exit", async () => {
    useShellStore.getState().openShell("n-1", "box-1");
    await flush();
    h.handlers.current?.onTransportLost?.({ code: 1006, reason: "" });
    const s = useShellStore.getState().sessions["n-1"];
    expect(s.status).toBe("error");
    expect(s.transportLost).toBe(true);
    expect(s.exit).toBeUndefined();
  });

  it("flushes output that arrives before the pane subscribes", async () => {
    useShellStore.getState().openShell("n-1", "box-1");
    await flush();

    h.handlers.current?.onOutput?.(new Uint8Array([0x61]));
    const seen: number[] = [];
    const unsubscribe = subscribeShellOutput("n-1", (bytes) => seen.push(bytes[0]));
    expect(seen).toEqual([0x61]);

    h.handlers.current?.onOutput?.(new Uint8Array([0x62]));
    expect(seen).toEqual([0x61, 0x62]);
    unsubscribe();
  });

  it("routes stdin to the live connection", async () => {
    useShellStore.getState().openShell("n-1", "box-1");
    await flush();
    writeShellInput("n-1", new Uint8Array([0x03]));
    expect(h.conn.send).toHaveBeenCalledWith(new Uint8Array([0x03]));
  });

  it("closes the socket and forgets the session", async () => {
    useShellStore.getState().openShell("n-1", "box-1");
    await flush();
    useShellStore.getState().closeShell("n-1");
    expect(h.conn.close).toHaveBeenCalled();
    expect(useShellStore.getState().sessions).toEqual({});
  });

  it("drops a connection that arrives after its tab was closed", async () => {
    // The handshake is async: clicking × before `ready` must not leak a PTY.
    let release: (value: unknown) => void = () => {};
    const gate = new Promise((resolve) => {
      release = resolve;
    });
    h.connectShell.mockImplementationOnce(async (opts: { handlers: unknown }) => {
      h.handlers.current = opts.handlers as Record<string, (arg?: unknown) => void>;
      await gate;
      return h.conn;
    });
    useShellStore.getState().openShell("n-1", "box-1");
    useShellStore.getState().closeShell("n-1");
    release(null);
    await flush();
    expect(h.conn.close).toHaveBeenCalled();
  });

  it("reconnects with a clean slate", async () => {
    useShellStore.getState().openShell("n-1", "box-1");
    await flush();
    h.handlers.current?.onExit?.({ t: "exit", code: 0, reason: "node_shutdown" });
    useShellStore.getState().reconnectShell("n-1");
    await flush();
    const s = useShellStore.getState().sessions["n-1"];
    expect(s.status).toBe("connecting");
    expect(s.exit).toBeUndefined();
    expect(h.connectShell).toHaveBeenCalledTimes(2);
  });

  it("a connect that loses the race closes its own socket", async () => {
    // Reconnect clicked while the first handshake is still in flight: both
    // promises resolve, but only the newest may publish. The loser would
    // otherwise hold one of the node's four PTY slots with nobody able to see
    // it or close it.
    const stale = {
      send: vi.fn(),
      resize: vi.fn(),
      close: vi.fn(),
      stats: { bytesIn: 0, bytesOut: 0 },
    };
    const live = {
      send: vi.fn(),
      resize: vi.fn(),
      close: vi.fn(),
      stats: { bytesIn: 0, bytesOut: 0 },
    };
    let releaseStale: () => void = () => {};
    const gate = new Promise<void>((resolve) => {
      releaseStale = resolve;
    });
    h.connectShell.mockImplementationOnce(async () => {
      await gate;
      return stale;
    });
    h.connectShell.mockImplementationOnce(async () => live);

    useShellStore.getState().openShell("n-1", "box-1");
    useShellStore.getState().reconnectShell("n-1");
    await flush(); // the live one published
    releaseStale();
    await flush(); // the stale one arrives late

    expect(stale.close).toHaveBeenCalledTimes(1);
    expect(live.close).not.toHaveBeenCalled();
    writeShellInput("n-1", new Uint8Array([1, 2]));
    expect(stale.send).not.toHaveBeenCalled();
    expect(live.send).toHaveBeenCalled();
  });
});