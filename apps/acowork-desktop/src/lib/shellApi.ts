/**
 * Shell session bookkeeping over plain HTTP (ADR-130 §4.4).
 *
 * Two calls only, both owner/admin-gated on the Gateway and both riding the
 * existing `authFetch` interceptor (so no credential handling here):
 *
 * - list the sessions currently open on one node — this is also the audit
 *   surface ("who opened a shell, when, how much traffic");
 * - kill one session by id (`DELETE`) — the owner's one-click reclaim. The
 *   node answers with `exit { reason: "killed" }` on the victim's socket.
 *
 * Deliberately *not* in this module: opening a session (that is
 * `shellConnection.ts`) and any state (that is `shellStore.ts`).
 */

import { getGatewayUrl } from "./config";
import type { ShellSessionView } from "./types";

function nodeShellBase(nodeId: string): string {
  const base = getGatewayUrl().replace(/\/+$/, "");
  return `${base}/api/nodes/${encodeURIComponent(nodeId)}/shell/sessions`;
}

/** Live sessions on one node, oldest first (the node decides the order). */
export async function listShellSessions(nodeId: string): Promise<ShellSessionView[]> {
  const res = await fetch(nodeShellBase(nodeId), { method: "GET" });
  if (!res.ok) throw new Error(`list shell sessions failed: ${res.status}`);
  const body: unknown = await res.json();
  // The node wraps the array so it can grow fields without a breaking change.
  const list = Array.isArray(body)
    ? body
    : Array.isArray((body as { sessions?: unknown })?.sessions)
      ? (body as { sessions: unknown[] }).sessions
      : [];
  return list as ShellSessionView[];
}

/** Ask the node to terminate one session. Returns false when it was already gone. */
export async function killShellSession(nodeId: string, sessionId: string): Promise<boolean> {
  const res = await fetch(`${nodeShellBase(nodeId)}/${encodeURIComponent(sessionId)}`, {
    method: "DELETE",
  });
  if (res.status === 404) return false;
  if (!res.ok) throw new Error(`kill shell session failed: ${res.status}`);
  return true;
}