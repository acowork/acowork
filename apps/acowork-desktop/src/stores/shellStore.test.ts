/**
 * `shellStore` is the business layer, so what is pinned here is behaviour the
 * rest of the app depends on:
 *
 * - ADR-129 §7.3 (m1): **one window per node**. Calling `openShell` twice must
 *   raise the window, not open a second PTY — the node's limit of 4 is a
 *   server-side safety ceiling, not a quota this UI fills.
 * - The output path never touches React state: bytes go to subscribers, and
 *   bytes that arrive before a subscriber exists are buffered, not dropped.
 * - A transport loss and a clean exit are different states, because they need
 *   different sentences in the window.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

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

import {
  SHELL_DEFAULT_SIZE,
  subscribeShellOutput,
  useShellStore,
  writeShellInput,
} from "./shellStore";

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

describe("shellStore", () => {
  beforeEach(() => {
    useShellStore.setState({ sessions: {}, sessionLists: {} });
    h.connectShell.mockClear();
    h.conn.send.mockClear();
    h.conn.close.mockClear();
    h.handlers.current = null;
  });

  it("opens one window per node and merely raises it on a second click", async () => {
    const { openShell } = useShellStore.getState();
    openShell("n-1", "box-1");
    await flush();
    const firstZ = useShellStore.getState().sessions["n-1"].window.z;

    openShell("n-1", "box-1");
    await flush();

    const sessions = useShellStore.getState().sessions;
    expect(Object.keys(sessions)).toEqual(["n-1"]);
    expect(sessions["n-1"].window.z).toBeGreaterThan(firstZ);
    expect(h.connectShell).toHaveBeenCalledTimes(1);
  });

  it("opens two nodes side by side with cascaded geometry", async () => {
    const { openShell } = useShellStore.getState();
    openShell("n-1", "box-1");
    openShell("n-2", "box-2");
    await flush();
    const a = useShellStore.getState().sessions["n-1"].window;
    const b = useShellStore.getState().sessions["n-2"].window;
    expect(a.w).toBe(SHELL_DEFAULT_SIZE.w);
    expect(b.x).toBeGreaterThan(a.x);
    expect(b.y).toBeGreaterThan(a.y);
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
    h.handlers.current?.onTransportLost?.();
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

  it("closes the socket and forgets the window", async () => {
    useShellStore.getState().openShell("n-1", "box-1");
    await flush();
    useShellStore.getState().closeShell("n-1");
    expect(h.conn.close).toHaveBeenCalled();
    expect(useShellStore.getState().sessions).toEqual({});
  });

  it("drops a connection that arrives after its window was closed", async () => {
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