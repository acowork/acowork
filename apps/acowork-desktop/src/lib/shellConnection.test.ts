/**
 * The shell transport's two contracts (ADR-130 §13, Desktop row 2 + §7.4).
 *
 * `buildShellWsUrl` is checked against the four things a hand-rolled URL gets
 * wrong: scheme swap, a doubled slash when the configured Gateway URL ends in
 * one, an unencoded token, and geometry that the node would otherwise have to
 * guess. The dispatcher is checked with a fake socket, which is why
 * `connectShell` takes a `createSocket` seam — no jsdom WebSocket, no ports.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// The loopback shortcut is driven per-case; by default this machine has no
// node, so every socket stays on the Gateway URL exactly as before.
const localPlane = vi.hoisted(() => ({
  loopbackSocketUrl: vi.fn(
    async (_url: string): Promise<string | null> => null,
  ),
  forgetLocalTicket: vi.fn(),
}));
vi.mock("./localDataPlane", () => localPlane);

import { buildShellWsUrl, connectShell, type ShellHandlers } from "./shellConnection";

describe("buildShellWsUrl", () => {
  const size = { cols: 80, rows: 24 };

  it("swaps http for ws", () => {
    const url = buildShellWsUrl({ baseUrl: "http://127.0.0.1:19876", nodeId: "n-1", token: null, size });
    expect(url.startsWith("ws://127.0.0.1:19876/api/nodes/n-1/shell?")).toBe(true);
  });

  it("swaps https for wss", () => {
    const url = buildShellWsUrl({ baseUrl: "https://gw.example.com", nodeId: "n-1", token: null, size });
    expect(url.startsWith("wss://gw.example.com/api/nodes/n-1/shell?")).toBe(true);
  });

  it("never doubles the slash when the base URL ends in one", () => {
    const url = buildShellWsUrl({ baseUrl: "http://host:1/", nodeId: "n-1", token: null, size });
    expect(url).not.toContain("//api");
    expect(new URL(url).pathname).toBe("/api/nodes/n-1/shell");
  });

  it("carries the geometry so the node never guesses", () => {
    const url = new URL(
      buildShellWsUrl({ baseUrl: "http://h:1", nodeId: "n-1", token: null, size: { cols: 120, rows: 40 } }),
    );
    expect(url.searchParams.get("cols")).toBe("120");
    expect(url.searchParams.get("rows")).toBe("40");
  });

  it("percent-encodes the token and omits it when there is none", () => {
    const withToken = new URL(
      buildShellWsUrl({ baseUrl: "http://h:1", nodeId: "n-1", token: "a+b/c=", size }),
    );
    expect(withToken.searchParams.get("access_token")).toBe("a+b/c=");
    const without = new URL(buildShellWsUrl({ baseUrl: "http://h:1", nodeId: "n-1", token: null, size }));
    expect(without.searchParams.has("access_token")).toBe(false);
  });

  // The requested directory is a *path*, not a string to concatenate: a Windows
  // drive letter, a backslash and a space all have to survive the round trip or
  // the node opens the wrong place (or refuses a cwd that was never malformed).
  it("carries the requested cwd percent-encoded, separators intact", () => {
    const url = new URL(
      buildShellWsUrl({
        baseUrl: "http://h:1",
        nodeId: "n-1",
        token: null,
        size,
        cwd: "C:\Users\a b\proj&x",
      }),
    );
    expect(url.searchParams.get("cwd")).toBe("C:\Users\a b\proj&x");
    expect(url.search).not.toContain("proj&x");
  });

  it("carries a POSIX cwd unchanged", () => {
    const url = new URL(
      buildShellWsUrl({ baseUrl: "http://h:1", nodeId: "n-1", token: null, size, cwd: "/home/dev/work" }),
    );
    expect(url.searchParams.get("cwd")).toBe("/home/dev/work");
  });

  it("omits cwd entirely when the caller has no workspace directory", () => {
    for (const cwd of [undefined, null, "", "   "]) {
      const url = new URL(buildShellWsUrl({ baseUrl: "http://h:1", nodeId: "n-1", token: null, size, cwd }));
      expect(url.searchParams.has("cwd")).toBe(false);
    }
  });
});

/** Minimal socket the transport drives; the test plays the node. */
function fakeSocket() {
  const sent: unknown[] = [];
  const socket = {
    readyState: 0,
    binaryType: "blob",
    sent,
    send: (data: unknown) => sent.push(data),
    close: vi.fn(),
    onopen: null as null | (() => void),
    onmessage: null as null | ((e: { data: unknown }) => void),
    onerror: null as null | (() => void),
    onclose: null as null | (() => void),
    open() {
      this.readyState = 1;
      this.onopen?.();
    },
    message(data: unknown) {
      this.onmessage?.({ data });
    },
    kill() {
      this.readyState = 3;
      this.onclose?.();
    },
  };
  return socket;
}

function handlers(): ShellHandlers & Record<string, ReturnType<typeof vi.fn>> {
  return {
    onReady: vi.fn(),
    onOutput: vi.fn(),
    onExit: vi.fn(),
    onError: vi.fn(),
    onTransportLost: vi.fn(),
  };
}

/**
 * `connectShell` resolves the loopback URL before it builds the socket, so the
 * tests let those microtasks settle before driving the fake socket. No timers
 * on purpose: the dead-peer cases run on fake timers.
 */
async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 20; i++) await Promise.resolve();
}

const baseOpts = { baseUrl: "http://h:1", nodeId: "n-1", token: "t", size: { cols: 80, rows: 24 } };

describe("connectShell", () => {
  it("resolves on open and routes text frames to their handlers", async () => {
    const socket = fakeSocket();
    const h = handlers();
    const p = connectShell({ ...baseOpts, handlers: h, createSocket: () => socket as unknown as WebSocket });
    await flushMicrotasks();
    socket.open();
    const conn = await p;

    socket.message('{"t":"ready","session_id":"s","shell":"bash","cwd":"/","proto":1}');
    socket.message('{"t":"exit","code":0,"reason":"killed"}');

    expect(h.onReady).toHaveBeenCalledWith(expect.objectContaining({ session_id: "s" }));
    expect(h.onExit).toHaveBeenCalledWith({ t: "exit", code: 0, reason: "killed" });
    expect(conn.stats.bytesIn).toBe(0);
  });

  it("passes binary frames through as bytes and counts them", async () => {
    const socket = fakeSocket();
    const h = handlers();
    const p = connectShell({ ...baseOpts, handlers: h, createSocket: () => socket as unknown as WebSocket });
    await flushMicrotasks();
    socket.open();
    const conn = await p;

    socket.message(new Uint8Array([0x68, 0x69]).buffer);
    await Promise.resolve();

    expect(h.onOutput).toHaveBeenCalledWith(new Uint8Array([0x68, 0x69]));
    expect(conn.stats.bytesIn).toBe(2);
  });

  it("sends stdin bytes and counted resizes over the wire", async () => {
    const socket = fakeSocket();
    const h = handlers();
    const p = connectShell({ ...baseOpts, handlers: h, createSocket: () => socket as unknown as WebSocket });
    await flushMicrotasks();
    socket.open();
    const conn = await p;

    conn.send(new Uint8Array([0x03]));
    conn.resize({ cols: 100, rows: 30 });

    expect(socket.sent[0]).toEqual(new Uint8Array([0x03]));
    expect(JSON.parse(String(socket.sent[1]))).toEqual({ t: "resize", cols: 100, rows: 30 });
    expect(conn.stats.bytesOut).toBe(1);
  });

  it("reports a lost transport without one, and calls it an exit with one", async () => {
    const lost = handlers();
    const a = fakeSocket();
    const p1 = connectShell({ ...baseOpts, handlers: lost, createSocket: () => a as unknown as WebSocket });
    await flushMicrotasks();
    a.open();
    await p1;
    a.kill(); // no exit frame: relay tunnel died / node restarted
    expect(lost.onTransportLost).toHaveBeenCalledTimes(1);

    const clean = handlers();
    const b = fakeSocket();
    const p2 = connectShell({ ...baseOpts, handlers: clean, createSocket: () => b as unknown as WebSocket });
    await flushMicrotasks();
    b.open();
    await p2;
    b.message('{"t":"exit","code":0,"reason":"shell_exited"}');
    await flushMicrotasks();
    b.kill();
    expect(clean.onTransportLost).not.toHaveBeenCalled();
  });

  it("retries once on the Gateway when the local socket never opens", async () => {
    const urls: string[] = [];
    const local = fakeSocket();
    const gateway = fakeSocket();
    const h = handlers();
    localPlane.loopbackSocketUrl.mockResolvedValueOnce(
      "ws://127.0.0.1:19900/shell?acowork_ticket=v1.sig",
    );
    const p = connectShell({
      ...baseOpts,
      handlers: h,
      createSocket: (u: string) => {
        urls.push(u);
        return (urls.length === 1 ? local : gateway) as unknown as WebSocket;
      },
    });
    await flushMicrotasks();
    local.kill(); // refused ticket / node gone — a browser gives no status here
    await flushMicrotasks();
    gateway.open();
    await p;

    expect(urls[0]).toBe("ws://127.0.0.1:19900/shell?acowork_ticket=v1.sig");
    expect(urls[1]).toContain("ws://h:1/api/nodes/n-1/shell?");
    expect(localPlane.forgetLocalTicket).toHaveBeenCalled();
    // The failed attempt is not a lost transport: the user never had one.
    expect(h.onTransportLost).not.toHaveBeenCalled();
  });

  it("rejects when the socket dies before it opens", async () => {
    const socket = fakeSocket();
    const p = connectShell({ ...baseOpts, handlers: handlers(), createSocket: () => socket as unknown as WebSocket });
    await flushMicrotasks();
    socket.kill();
    await expect(p).rejects.toThrow(/closed before it opened/);
  });

  it("ignores frames it does not understand and never throws", async () => {
    const socket = fakeSocket();
    const h = handlers();
    const p = connectShell({ ...baseOpts, handlers: h, createSocket: () => socket as unknown as WebSocket });
    await flushMicrotasks();
    socket.open();
    await p;
    expect(() => socket.message('{"t":"future","x":1}')).not.toThrow();
    expect(() => socket.message("garbage")).not.toThrow();
    expect(h.onReady).not.toHaveBeenCalled();
  });

  /**
   * A `close` event is the only thing the browser reports about a dead peer,
   * and a half-open tunnel (relay blackhole, NAT drop, -9 on the far side of a
   * proxy) never produces one. These three clocks are the answer: without them
   * the tab claims `open` forever and the failure looks exactly like a shell
   * that is thinking.
   */
  describe("dead-peer detection", () => {
    const fast = { readyTimeoutMs: 100, heartbeatMs: 40, deadAfterMs: 100 };

    beforeEach(() => {
      vi.useFakeTimers();
    });
    afterEach(() => {
      vi.useRealTimers();
    });

    it("gives up when the node opens the socket but never sends ready", async () => {
      const socket = fakeSocket();
      const h = handlers();
      const p = connectShell({
        ...baseOpts,
        timings: fast,
        handlers: h,
        createSocket: () => socket as unknown as WebSocket,
      });
      await flushMicrotasks();
      socket.open();
      await p;

      await vi.advanceTimersByTimeAsync(fast.readyTimeoutMs + 1);

      expect(h.onError).toHaveBeenCalledWith(
        expect.objectContaining({ code: "ready_timeout" }),
      );
      expect(socket.close).toHaveBeenCalled();
    });

    it("does not time out once ready has arrived", async () => {
      const socket = fakeSocket();
      const h = handlers();
      const p = connectShell({
        ...baseOpts,
        timings: fast,
        handlers: h,
        createSocket: () => socket as unknown as WebSocket,
      });
      await flushMicrotasks();
      socket.open();
      await p;
      socket.message('{"t":"ready","session_id":"s","shell":"bash","cwd":"/","proto":1}');

      await vi.advanceTimersByTimeAsync(fast.readyTimeoutMs + 1);

      expect(h.onError).not.toHaveBeenCalled();
      expect(socket.close).not.toHaveBeenCalled();
    });

    it("calls a silent but open link a lost transport", async () => {
      const socket = fakeSocket();
      const h = handlers();
      const p = connectShell({
        ...baseOpts,
        timings: fast,
        handlers: h,
        createSocket: () => socket as unknown as WebSocket,
      });
      await flushMicrotasks();
      socket.open();
      await p;
      socket.message('{"t":"ready","session_id":"s","shell":"bash","cwd":"/","proto":1}');

      // Nothing comes back: no pong, no output, no close event.
      await vi.advanceTimersByTimeAsync(fast.deadAfterMs + fast.heartbeatMs * 2);

      expect(h.onTransportLost).toHaveBeenCalledTimes(1);
      expect(socket.close).toHaveBeenCalled();
    });

    it("keeps the session while the node answers heartbeats", async () => {
      const socket = fakeSocket();
      const h = handlers();
      const p = connectShell({
        ...baseOpts,
        timings: fast,
        handlers: h,
        createSocket: () => socket as unknown as WebSocket,
      });
      await flushMicrotasks();
      socket.open();
      await p;
      socket.message('{"t":"ready","session_id":"s","shell":"bash","cwd":"/","proto":1}');

      for (let i = 0; i < 6; i += 1) {
        await vi.advanceTimersByTimeAsync(fast.heartbeatMs);
        socket.message('{"t":"pong","ts":1}'); // an idle shell's only traffic
      }

      expect(h.onTransportLost).not.toHaveBeenCalled();
      // ...and the heartbeat really was asked for, not just waited on.
      expect(
        socket.sent.some(
          (frame) => typeof frame === "string" && JSON.parse(frame).t === "ping",
        ),
      ).toBe(true);
    });
  });

  it("keeps dispatching after a handler throws", async () => {
    const socket = fakeSocket();
    const h = handlers();
    const paneBlewUp = vi.fn(() => {
      throw new Error("xterm died mid-write");
    });
    const p = connectShell({
      ...baseOpts,
      handlers: { ...h, onOutput: paneBlewUp },
      createSocket: () => socket as unknown as WebSocket,
    });
    await flushMicrotasks();
    socket.open();
    await p;

    socket.message(new Uint8Array([0x61]).buffer);
    socket.message(new Uint8Array([0x62]).buffer);
    socket.message('{"t":"exit","code":0,"reason":"killed"}');

    // A throwing pane is a bug in the pane, not a reason to stop the stream.
    expect(paneBlewUp).toHaveBeenCalledTimes(2);
    expect(h.onExit).toHaveBeenCalledTimes(1);
  });

  it("stops sending after close", async () => {
    const socket = fakeSocket();
    const p = connectShell({ ...baseOpts, handlers: handlers(), createSocket: () => socket as unknown as WebSocket });
    await flushMicrotasks();
    socket.open();
    const conn = await p;
    conn.close();
    conn.send(new Uint8Array([1]));
    expect(socket.sent).toHaveLength(0);
    expect(socket.close).toHaveBeenCalled();
  });
});