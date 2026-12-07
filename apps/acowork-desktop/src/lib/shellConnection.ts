/**
 * The shell channel's transport — WS lifecycle, frame dispatch, byte
 * counting (ADR-129 §7.3). This is the *only* module in the Desktop that
 * knows a shell rides a WebSocket, and it answers to nobody:
 *
 * - it never imports `stores/*` or `components/*` — base URL and token are
 *   passed in by the caller, so a test drives it with two literals;
 * - it never touches React — handlers are plain callbacks;
 * - it never reconnects. A dropped socket is reported as `onTransportLost`,
 *   because ADR-129 §17.1③ says a tunnel loss is **not** a session resumable
 *   event: the PTY is gone and the only recovery is a new session.
 *
 * Credentials: the URL carries `?access_token=` because a browser cannot set
 * an `Authorization` header on `new WebSocket(...)`. That query param is on
 * the Gateway's existing leak-scrubbed whitelist (routes.rs), so the token
 * never reaches a log line.
 */

import { decodeServerFrame, encodeResize, type ServerFrame } from "./shellFrames";

/** Terminal geometry in character cells. */
export interface ShellSize {
  cols: number;
  rows: number;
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
  onTransportLost: () => void;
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
  handlers: ShellHandlers;
  /** Test seam: lets a unit test supply a fake socket. Defaults to WebSocket. */
  createSocket?: (url: string) => WebSocket;
}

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
}): string {
  const base = opts.baseUrl.trim().replace(/\/+$/, "");
  const scheme = /^https:/i.test(base)
    ? base.replace(/^https:/i, "wss:")
    : base.replace(/^http:/i, "ws:");
  const params = new URLSearchParams({
    cols: String(Math.max(1, Math.round(opts.size.cols))),
    rows: String(Math.max(1, Math.round(opts.size.rows))),
  });
  if (opts.token) params.set("access_token", opts.token);
  return `${scheme}/api/nodes/${encodeURIComponent(opts.nodeId)}/shell?${params.toString()}`;
}

/** `ArrayBuffer`/`Blob` → bytes, without assuming which one the socket gives. */
async function toBytes(data: unknown): Promise<Uint8Array | null> {
  if (data instanceof ArrayBuffer) return new Uint8Array(data);
  if (ArrayBuffer.isView(data)) {
    const view = data as ArrayBufferView;
    return new Uint8Array(view.buffer, view.byteOffset, view.byteLength);
  }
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
 */
export function connectShell(opts: ConnectShellOptions): Promise<ShellConnection> {
  const url = buildShellWsUrl(opts);
  const socket = (opts.createSocket ?? ((u: string) => new WebSocket(u)))(url);
  socket.binaryType = "arraybuffer";

  const stats = { bytesIn: 0, bytesOut: 0 };
  let closedByUs = false;
  let exited = false;
  let open = false;

  const finish = () => {
    if (closedByUs) return;
    closedByUs = true;
    try {
      socket.close();
    } catch {
      /* already gone — nothing to do */
    }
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
      resolve(connection);
    };

    socket.onmessage = (event: MessageEvent) => {
      const data: unknown = event.data;
      if (typeof data === "string") {
        const frame = decodeServerFrame(data);
        if (frame === null) return; // unknown control frame: ignore (§5.2)
        switch (frame.t) {
          case "ready":
            opts.handlers.onReady(frame);
            return;
          case "exit":
            exited = true;
            opts.handlers.onExit(frame);
            return;
          case "error":
            opts.handlers.onError(frame);
            return;
          default:
            return; // pong: nothing to do, the socket is evidently alive
        }
      }
      void toBytes(data).then((bytes) => {
        if (bytes === null) return;
        stats.bytesIn += bytes.byteLength;
        opts.handlers.onOutput(bytes);
      });
    };

    socket.onerror = () => {
      // The `error` event carries nothing actionable; the `close` event that
      // always follows it is where the decision is made.
    };

    socket.onclose = () => {
      if (closedByUs) return;
      closedByUs = true;
      if (!open) {
        reject(new Error("shell socket closed before it opened"));
        return;
      }
      // An `exit` frame means the session ended on purpose; a close without
      // one means the transport died (relay tunnel loss, node restart, …) and
      // the user must be told those are different things.
      if (!exited) opts.handlers.onTransportLost();
    };
  });
}