/**
 * The shell channel's transport — WS lifecycle, frame dispatch, byte
 * counting (ADR-130 §7.3). This is the *only* module in the Desktop that
 * knows a shell rides a WebSocket, and it answers to nobody:
 *
 * - it never imports `stores/*` or `components/*` — base URL and token are
 *   passed in by the caller, so a test drives it with two literals;
 * - it never touches React — handlers are plain callbacks;
 * - it never reconnects. A dropped socket is reported as `onTransportLost`,
 *   because ADR-130 §17.1③ says a tunnel loss is **not** a session resumable
 *   event: the PTY is gone and the only recovery is a new session.
 *
 * Credentials: the URL carries `?access_token=` because a browser cannot set
 * an `Authorization` header on `new WebSocket(...)`. That query param is on
 * the Gateway's existing leak-scrubbed whitelist (routes.rs), so the token
 * never reaches a log line.
 */

import { log } from "./logger";
import { forgetLocalTicket, loopbackSocketUrl } from "./localDataPlane";
import {
  decodeServerFrame,
  encodePing,
  encodeResize,
  type ServerFrame,
} from "./shellFrames";

/** Terminal geometry in character cells. */
export interface ShellSize {
  cols: number;
  rows: number;
}

/**
 * Why the socket ended, when it ended without an `exit` frame.
 *
 * The Gateway answers a *refused* upgrade (node at its session ceiling, node
 * without the capability, node token drift) with a policy close whose reason
 * is the only diagnostic that survives the upgrade: there is no HTTP status
 * left to read once the client holds a socket. Dropping it means telling the
 * user "the channel dropped" when the truth is "that machine already has four
 * shells" — see ADR-130 §7.2.
 */
export interface ShellCloseInfo {
  code: number;
  reason: string;
}

/** Callbacks the owner (the store) supplies. Errors never throw into here. */
export interface ShellHandlers {
  /** First control frame: the PTY is live and this is what it spawned. */
  onReady: (frame: Extract<ServerFrame, { t: "ready" }>) => void;
  /** Raw terminal output — same bytes the PTY produced, nothing added. */
  onOutput: (bytes: Uint8Array) => void;
  /** Last control frame of a session that ended normally (incl. being killed). */
  onExit: (frame: Extract<ServerFrame, { t: "exit" }>) => void;
  /** The node answered the upgrade but could not start a PTY. */
  onError: (frame: Extract<ServerFrame, { t: "error" }>) => void;
  /** The socket died under us — no `exit` frame, session not resumable. */
  onTransportLost: (info: ShellCloseInfo) => void;
}

/** The handle the owner keeps for the lifetime of one window. */
export interface ShellConnection {
  /** Write stdin bytes. Silently dropped after close. */
  send: (bytes: Uint8Array) => void;
  /** Tell the node the window was resized (it clamps; the client does not). */
  resize: (size: ShellSize) => void;
  /** Close from our side (window closed, "reconnect", unmount). */
  close: () => void;
  /** Cumulative byte counts, for the window's footer. */
  readonly stats: { bytesIn: number; bytesOut: number };
}

export interface ConnectShellOptions {
  /** Gateway base URL, e.g. `http://127.0.0.1:19876` (scheme is rewritten). */
  baseUrl: string;
  nodeId: string;
  /** Bearer access token, or null in Local mode with no account session. */
  token: string | null;
  /** Initial geometry; the node applies it before the first output. */
  size: ShellSize;
  /**
   * Where the prompt should start (ADR-130 §7.1 `cwd`).
   *
   * Omitted = the node's own default (the user's home, else the node home).
   * A path the node cannot enter is **refused**, not replaced: the session
   * fails with a sentence instead of opening somewhere else than the caller
   * asked for.
   */
  cwd?: string;
  handlers: ShellHandlers;
  /** Test seam: lets a unit test supply a fake socket. Defaults to WebSocket. */
  createSocket?: (url: string) => WebSocket;
  /** Test seam for the timers below; production uses the defaults. */
  timings?: Partial<ShellTimings>;
}

/**
 * The three clocks this transport runs, and why each one exists.
 *
 * A WebSocket `close` event is the *only* thing a browser reports about a dead
 * peer, and it does not arrive for a half-open connection: a relay tunnel that
 * is silently blackholed, a NAT that dropped the mapping, a node process killed
 * with -9 on the far side of a proxy. Without these clocks the tab would sit
 * there claiming `open` forever while nothing can reach the PTY — the failure
 * mode that looks identical to "the shell is thinking".
 */
export interface ShellTimings {
  /** From socket open to the node's `ready`; past this the pane is abandoned. */
  readyTimeoutMs: number;
  /** How often we ask the node to say something (any inbound frame counts). */
  heartbeatMs: number;
  /** Silence longer than this means the peer is gone, whatever `close` says. */
  deadAfterMs: number;
}

export const DEFAULT_SHELL_TIMINGS: ShellTimings = {
  // A PTY spawn is local to the node (tens of milliseconds) and the Gateway's
  // own handshake ceiling is 5 s, so 15 s is generous without being a hang.
  readyTimeoutMs: 15_000,
  // The node pings every 20 s and expects a pong within 10 s (`limits.rs`);
  // our own clock is deliberately slower than its patience, so the two never
  // fight over who declares the session dead.
  heartbeatMs: 20_000,
  deadAfterMs: 50_000,
};

/**
 * Build the WS URL: `http→ws`, `https→wss`, no doubled slash when the
 * configured Gateway URL ends in one, `cols`/`rows` always present so the
 * node never has to guess, token percent-encoded last.
 */
export function buildShellWsUrl(opts: {
  baseUrl: string;
  nodeId: string;
  token: string | null;
  size: ShellSize;
  /** Directory the node should start the PTY in; omitted = the node's own default. */
  cwd?: string;
}): string {
  const base = opts.baseUrl.trim().replace(/\/+$/, "");
  const scheme = /^https:/i.test(base)
    ? base.replace(/^https:/i, "wss:")
    : base.replace(/^http:/i, "ws:");
  const params = new URLSearchParams({
    cols: String(Math.max(1, Math.round(opts.size.cols))),
    rows: String(Math.max(1, Math.round(opts.size.rows))),
  });
  // Percent-encoded by `URLSearchParams`, which is the only way a Windows path
  // (`C:\work\repo`) or a space survives the query string; the node decodes
  // it (`shell::protocol::parse_cwd_query`). Never interpolated raw.
  // A blank value means "no request", not "the empty directory": trimmed here
  // once so no caller has to remember it.
  const cwd = opts.cwd?.trim();
  if (cwd) params.set("cwd", cwd);
  if (opts.token) params.set("access_token", opts.token);
  return `${scheme}/api/nodes/${encodeURIComponent(opts.nodeId)}/shell?${params.toString()}`;
}

/** Bytes already in hand — the normal path, since `binaryType` is arraybuffer. */
function bytesOf(data: unknown): Uint8Array | null {
  if (data instanceof ArrayBuffer) return new Uint8Array(data);
  if (ArrayBuffer.isView(data)) {
    const view = data as ArrayBufferView;
    return new Uint8Array(view.buffer, view.byteOffset, view.byteLength);
  }
  return null;
}

/** `ArrayBuffer`/`Blob` → bytes, without assuming which one the socket gives. */
async function toBytes(data: unknown): Promise<Uint8Array | null> {
  const immediate = bytesOf(data);
  if (immediate) return immediate;
  if (typeof Blob !== "undefined" && data instanceof Blob) {
    return new Uint8Array(await data.arrayBuffer());
  }
  return null;
}

/**
 * Open a shell session.
 *
 * Resolves once the socket is open (the store flips `connecting → open`
 * optimistically before that, so the window paints immediately and the
 * terminal fills when it can). Rejects if the socket fails **before** open —
 * that is a Gateway/auth/route problem, which the store renders in-window
 * instead of as a toast. Failures **after** open arrive as `onTransportLost`,
 * never as a rejection, because by then the caller holds the handle.
 *
 * A loopback attempt that fails **before** open is retried once through the
 * Gateway (see below); only that second attempt's rejection reaches the store.
 */
export async function connectShell(opts: ConnectShellOptions): Promise<ShellConnection> {
  const gatewayUrl = buildShellWsUrl(opts);
  // Same machine as the node? Then the PTY is local and the socket skips the
  // Gateway/relay hop (`lib/localDataPlane.ts`). The Gateway URL stays the
  // fallback for every other node — and for a machine with no local node.
  const localUrl = await loopbackSocketUrl(gatewayUrl);
  if (!localUrl) return connectTo(gatewayUrl, opts);
  try {
    return await connectTo(localUrl, opts);
  } catch (err) {
    // A browser WebSocket exposes no status code, so a refused ticket and a
    // Node that is gone fail identically: before open. Drop the cached ticket
    // and take the Gateway path once — it is the authority, and the only
    // path left when the ticket was narrowed or the Node restarted.
    forgetLocalTicket();
    log.warn("[shell] local socket failed before open, using the Gateway:", err);
    return connectTo(gatewayUrl, opts);
  }
}

/** One attempt: open `url`, resolve with the handle once the socket is open. */
async function connectTo(url: string, opts: ConnectShellOptions): Promise<ShellConnection> {
  const socket = (opts.createSocket ?? ((u: string) => new WebSocket(u)))(url);
  socket.binaryType = "arraybuffer";

  const stats = { bytesIn: 0, bytesOut: 0 };
  let closedByUs = false;
  let exited = false;
  let open = false;

  const timings: ShellTimings = { ...DEFAULT_SHELL_TIMINGS, ...opts.timings };
  let readyTimer: ReturnType<typeof setTimeout> | null = null;
  let heartbeatTimer: ReturnType<typeof setInterval> | null = null;
  /** Last moment the node proved it was alive (any frame, incl. a pong). */
  let lastInbound = 0;

  const stopClocks = () => {
    if (readyTimer !== null) clearTimeout(readyTimer);
    if (heartbeatTimer !== null) clearInterval(heartbeatTimer);
    readyTimer = null;
    heartbeatTimer = null;
  };

  /**
   * A handler is UI code: if the terminal throws while writing, that is a bug
   * in the pane, not a reason for the transport to stop dispatching (and a
   * throw inside `onmessage` would otherwise vanish into the browser console
   * with the session left half-updated).
   */
  const safely = (fn: () => void) => {
    try {
      fn();
    } catch (err) {
      log.warn("[shell] handler threw", {
        message: err instanceof Error ? err.message : String(err),
      });
    }
  };

  /** Serialise binary frames so output can never be delivered out of order. */
  let ordered: Promise<void> = Promise.resolve();

  const finish = () => {
    if (closedByUs) return;
    closedByUs = true;
    stopClocks();
    try {
      socket.close();
    } catch {
      /* already gone — nothing to do */
    }
  };

  /** The peer stopped proving it is alive: same state as a lost tunnel. */
  const declareDead = (why: string) => {
    if (closedByUs) return;
    log.warn("[shell] declaring the session dead", { why });
    finish();
    safely(() =>
      opts.handlers.onTransportLost({ code: 1006, reason: "no_frames" }),
    );
  };

  return new Promise<ShellConnection>((resolve, reject) => {
    const connection: ShellConnection = {
      send: (bytes) => {
        if (closedByUs || socket.readyState !== 1 /* OPEN */) return;
        stats.bytesOut += bytes.byteLength;
        socket.send(bytes);
      },
      resize: (size) => {
        if (closedByUs || socket.readyState !== 1) return;
        socket.send(encodeResize(size.cols, size.rows));
      },
      close: finish,
      stats,
    };

    socket.onopen = () => {
      open = true;
      lastInbound = Date.now();
      // Clock 1: a socket that opens and then says nothing is not a shell.
      // The pane would otherwise show "connecting" and a blinking cursor with
      // no explanation and no way out but closing the tab.
      readyTimer = setTimeout(() => {
        readyTimer = null;
        if (closedByUs) return;
        safely(() =>
          opts.handlers.onError({
            t: "error",
            code: "ready_timeout",
            message: "the node did not start a shell in time",
          }),
        );
        finish();
      }, timings.readyTimeoutMs);
      // Clock 2 + 3: prove the peer is alive, and notice when it stops.
      // A browser cannot send a WS ping frame, so the app-level one is the only
      // thing that produces inbound traffic on an idle shell — that is what
      // makes "silence" a usable signal.
      heartbeatTimer = setInterval(() => {
        if (closedByUs) return;
        if (Date.now() - lastInbound > timings.deadAfterMs) {
          declareDead("no frames for longer than deadAfterMs");
          return;
        }
        if (socket.readyState === 1) {
          try {
            socket.send(encodePing(Date.now()));
          } catch {
            declareDead("heartbeat send failed");
          }
        }
      }, timings.heartbeatMs);
      resolve(connection);
    };

    socket.onmessage = (event: MessageEvent) => {
      lastInbound = Date.now();
      const data: unknown = event.data;
      if (typeof data === "string") {
        const frame = decodeServerFrame(data);
        if (frame === null) return; // unknown control frame: ignore (§5.2)
        switch (frame.t) {
          case "ready":
            // The connecting phase is over; from here the heartbeat alone
            // decides whether the peer is alive.
            if (readyTimer !== null) {
              clearTimeout(readyTimer);
              readyTimer = null;
            }
            safely(() => opts.handlers.onReady(frame));
            return;
          case "exit":
            exited = true;
            if (readyTimer !== null) {
              clearTimeout(readyTimer);
              readyTimer = null;
            }
            safely(() => opts.handlers.onExit(frame));
            return;
          case "error":
            if (readyTimer !== null) {
              clearTimeout(readyTimer);
              readyTimer = null;
            }
            safely(() => opts.handlers.onError(frame));
            return;
          default:
            return; // pong: nothing to do, the socket is evidently alive
        }
      }
      const deliver = (bytes: Uint8Array | null) => {
        if (bytes === null || closedByUs) return;
        stats.bytesIn += bytes.byteLength;
        safely(() => opts.handlers.onOutput(bytes));
      };
      // Output is a stream and must stay one. Bytes already in hand are
      // delivered now; the async Blob path is chained so it still cannot
      // overtake an earlier frame.
      const immediate = bytesOf(data);
      if (immediate) {
        deliver(immediate);
        return;
      }
      ordered = ordered.then(() => toBytes(data)).then(deliver);
    };

    socket.onerror = () => {
      // The `error` event carries nothing actionable; the `close` event that
      // always follows it is where the decision is made.
    };

    socket.onclose = (event: CloseEvent) => {
      if (closedByUs) return;
      closedByUs = true;
      stopClocks();
      // 1006 is the browser's own "no close frame" code, so a peer that simply
      // vanished still yields something a log can be searched for.
      const info: ShellCloseInfo = {
        code: typeof event?.code === "number" ? event.code : 1006,
        reason: typeof event?.reason === "string" ? event.reason : "",
      };
      if (!open) {
        reject(
          new Error(
            info.reason
              ? `shell socket closed before it opened: ${info.reason}`
              : "shell socket closed before it opened",
          ),
        );
        return;
      }
      // An `exit` frame means the session ended on purpose; a close without
      // one means the transport died (relay tunnel loss, node restart, …) and
      // the user must be told those are different things.
      if (!exited) safely(() => opts.handlers.onTransportLost(info));
    };
  });
}