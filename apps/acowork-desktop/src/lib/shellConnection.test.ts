/**
 * The shell transport's two contracts (ADR-129 §13, Desktop row 2 + §7.4).
 *
 * `buildShellWsUrl` is checked against the four things a hand-rolled URL gets
 * wrong: scheme swap, a doubled slash when the configured Gateway URL ends in
 * one, an unencoded token, and geometry that the node would otherwise have to
 * guess. The dispatcher is checked with a fake socket, which is why
 * `connectShell` takes a `createSocket` seam — no jsdom WebSocket, no ports.
 */
import { describe, expect, it, vi } from "vitest";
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

const baseOpts = { baseUrl: "http://h:1", nodeId: "n-1", token: "t", size: { cols: 80, rows: 24 } };

describe("connectShell", () => {
  it("resolves on open and routes text frames to their handlers", async () => {
    const socket = fakeSocket();
    const h = handlers();
    const p = connectShell({ ...baseOpts, handlers: h, createSocket: () => socket as unknown as WebSocket });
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
    a.open();
    await p1;
    a.kill(); // no exit frame: relay tunnel died / node restarted
    expect(lost.onTransportLost).toHaveBeenCalledTimes(1);

    const clean = handlers();
    const b = fakeSocket();
    const p2 = connectShell({ ...baseOpts, handlers: clean, createSocket: () => b as unknown as WebSocket });
    b.open();
    await p2;
    b.message('{"t":"exit","code":0,"reason":"shell_exited"}');
    b.kill();
    expect(clean.onTransportLost).not.toHaveBeenCalled();
  });

  it("rejects when the socket dies before it opens", async () => {
    const socket = fakeSocket();
    const p = connectShell({ ...baseOpts, handlers: handlers(), createSocket: () => socket as unknown as WebSocket });
    socket.kill();
    await expect(p).rejects.toThrow(/closed before it opened/);
  });

  it("ignores frames it does not understand and never throws", async () => {
    const socket = fakeSocket();
    const h = handlers();
    const p = connectShell({ ...baseOpts, handlers: h, createSocket: () => socket as unknown as WebSocket });
    socket.open();
    await p;
    expect(() => socket.message('{"t":"future","x":1}')).not.toThrow();
    expect(() => socket.message("garbage")).not.toThrow();
    expect(h.onReady).not.toHaveBeenCalled();
  });

  it("stops sending after close", async () => {
    const socket = fakeSocket();
    const p = connectShell({ ...baseOpts, handlers: handlers(), createSocket: () => socket as unknown as WebSocket });
    socket.open();
    const conn = await p;
    conn.close();
    conn.send(new Uint8Array([1]));
    expect(socket.sent).toHaveLength(0);
    expect(socket.close).toHaveBeenCalled();
  });
});