/**
 * The shell channel's frame vocabulary — pure data model (ADR-129 §7.3/§8).
 *
 * Mirrors `core/acowork-node/src/shell/protocol.rs` from the client side:
 *
 * - **binary frame** = raw terminal bytes (stdin up, stdout down). No
 *   wrapper, no base64 — the `WebSocket` API hands us an `ArrayBuffer` and
 *   the PTY takes a `Uint8Array`.
 * - **text frame** = exactly one JSON control object, discriminated by `t`.
 *
 * This module knows nothing about sockets, React or the Gateway URL. That is
 * the point: the wire format is testable without a server, and the answer to
 * "what can arrive?" is one file.
 *
 * Forward compatibility (ADR-129 D5): an unknown `t` or a malformed body
 * decodes to `null` and the caller **ignores** it. A protocol mismatch must
 * never cost the user their terminal. `ready.proto > 1` is still usable —
 * a newer node's extra fields are simply not read.
 */

import type { ShellExitReason } from "./types";

/** What the protocol speaks. Only `ready.proto` is negotiated. */
export const SHELL_PROTO_VERSION = 1;

/** A control frame received from the node. */
export type ServerFrame =
  | { t: "ready"; session_id: string; shell: string; cwd: string; proto: number }
  | { t: "exit"; code: number | null; reason: ShellExitReason }
  | { t: "error"; code: string; message: string }
  | { t: "pong"; ts: number };

const EXIT_REASONS: readonly ShellExitReason[] = [
  "shell_exited",
  "idle_timeout",
  "client_closed",
  "node_shutdown",
  "killed",
];

function asString(value: unknown): string | null {
  return typeof value === "string" ? value : null;
}

function asExitReason(value: unknown): ShellExitReason | null {
  const s = asString(value);
  if (s === null) return null;
  return (EXIT_REASONS as readonly string[]).includes(s) ? (s as ShellExitReason) : null;
}

/**
 * Decode one text frame.
 *
 * `null` means "not a control frame I know" — malformed JSON, a missing or
 * unknown `t`, or a required field of the wrong type. The caller drops it.
 * An `exit.reason` the client does not know is *not* a decode failure: the
 * session is over either way, so it collapses to `shell_exited` rather than
 * leaving the window stuck in "open".
 */
export function decodeServerFrame(raw: string): ServerFrame | null {
  let value: unknown;
  try {
    value = JSON.parse(raw);
  } catch {
    return null;
  }
  if (typeof value !== "object" || value === null) return null;
  const obj = value as Record<string, unknown>;
  switch (obj.t) {
    case "ready": {
      const sessionId = asString(obj.session_id);
      const shell = asString(obj.shell);
      const cwd = asString(obj.cwd);
      if (sessionId === null || shell === null || cwd === null) return null;
      const proto = typeof obj.proto === "number" ? obj.proto : SHELL_PROTO_VERSION;
      return { t: "ready", session_id: sessionId, shell, cwd, proto };
    }
    case "exit": {
      const code = typeof obj.code === "number" ? obj.code : null;
      const reason = asExitReason(obj.reason) ?? "shell_exited";
      return { t: "exit", code, reason };
    }
    case "error": {
      const code = asString(obj.code);
      const message = asString(obj.message);
      if (code === null || message === null) return null;
      return { t: "error", code, message };
    }
    case "pong": {
      const ts = typeof obj.ts === "number" ? obj.ts : 0;
      return { t: "pong", ts };
    }
    default:
      return null;
  }
}

/** Encode the `resize` control frame. The node clamps, the client does not. */
export function encodeResize(cols: number, rows: number): string {
  return JSON.stringify({
    t: "resize",
    cols: Math.max(0, Math.round(cols)),
    rows: Math.max(0, Math.round(rows)),
  });
}

/** Encode the application-level heartbeat (a browser cannot send WS ping). */
export function encodePing(ts: number): string {
  return JSON.stringify({ t: "ping", ts: Math.round(ts) });
}