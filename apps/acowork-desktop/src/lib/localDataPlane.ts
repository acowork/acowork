/**
 * Local data plane: the Desktop's half of the loopback path.
 *
 * When this machine hosts the Node *and* the Gateway the Desktop is talking to
 * (the normal single-machine case), a request for data that sits on this disk
 * should not leave the machine: it should not go through a remote relay, and
 * it should not pay the Gateway's reverse-proxy hop to come back. The Gateway
 * stays the authority — it mints a short-lived, node-scoped ticket
 * (`POST /api/local-plane/ticket`, see `acowork_core::local_plane`) and the
 * Node accepts it on `127.0.0.1:19900` beside its node token.
 *
 * Two facts make the rewrite safe, and both come from the Gateway, not from a
 * guess: the ticket names the node it is valid for, the capability families it
 * grants (`agents` / `shell` / `lsp`), and the agent instances the caller may
 * reach. A request whose path is not covered simply stays on the Gateway.
 *
 * What never leaves the Gateway: every `/api/agents/{id}/<tail>` whose tail is
 * not one of the Runtime root-level families
 * ({@link AGENT_ROUTE_FAMILIES} — the Node serves the tail verbatim to the
 * Runtime, which owns `sessions` / `workspaces` / `git` / `search` / `files` /
 * `health` at its root and everything else under `/agents/{id}/…`), any agent
 * *write* (the Gateway gates those at `manage`, the ticket is minted at
 * `can_use`), and everything outside the three capability families
 * (`/fs/browse`, `/lsp-admin/**`, `/api/agents` itself, …). Those are Gateway
 * work, not data-plane reads.
 *
 * `authFetch` owns the HTTP rewrite; `shellConnection` and `lspUtils` call
 * {@link loopbackSocketUrl} because a WebSocket cannot go through `fetch`
 * (the ticket rides as a query key there, and the Node strips it).
 */

import { getGatewayUrl } from "./config";
import { fetchLocalNodeStatus } from "./local-node";
import { acquire } from "./session/tokens";
import { log } from "./logger";

/** The Node's loopback listener (ADR-055: node HTTP on `:19900`). */
const LOOPBACK_HOST = "127.0.0.1:19900";
const LOOPBACK_HTTP = `http://${LOOPBACK_HOST}`;
const LOOPBACK_WS = `ws://${LOOPBACK_HOST}`;

/** How long a positive "this machine's node" answer is trusted (ms). */
const NODE_ID_TTL_MS = 30_000;
/** Re-mint this long before the ticket actually expires (ms). */
const TICKET_SKEW_MS = 30_000;

export type LocalCapability = "agents" | "shell" | "lsp";

export interface LocalTicket {
  ticket: string;
  /** Unix seconds. */
  expires_at: number;
  caps: string[];
  agents: string[];
}

export interface LoopbackTarget {
  url: string;
  ticket: string;
}

interface PlannedRoute {
  /** Node-side path (`/agents/...`, `/shell...`, `/relay/...`). */
  path: string;
  capability: LocalCapability;
  /** Agents: the instance the request names. Shell/LSP: `undefined`. */
  agent?: string;
  /** Shell/LSP: the node the request names — must be this machine's. */
  node?: string;
}

let nodeIdCache: { value: string; at: number } | null = null;
let ticketCache: { nodeId: string; value: LocalTicket } | null = null;
let minting: Promise<LocalTicket | null> | null = null;

/**
 * The node id of the node running on this machine, or `null` when there is
 * none (not enrolled, not running, or not in the Tauri shell at all — the
 * browser dev server has no local node).
 */
async function localNodeId(): Promise<string | null> {
  const now = Date.now();
  if (nodeIdCache && now - nodeIdCache.at < NODE_ID_TTL_MS) return nodeIdCache.value;
  try {
    const status = await fetchLocalNodeStatus();
    if (status.running && status.node_id) {
      nodeIdCache = { value: status.node_id, at: now };
      return status.node_id;
    }
  } catch {
    // Not in Tauri (browser dev) — no local node, no loopback.
  }
  return null;
}

/** Mint through the Gateway (the one place authorization is decided). */
async function mint(nodeId: string): Promise<LocalTicket | null> {
  const token = await acquire();
  const resp = await fetch(
    `${getGatewayUrl().replace(/\/+$/, "")}/api/local-plane/ticket`,
    {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        ...(token ? { Authorization: `Bearer ${token}` } : {}),
      },
      body: JSON.stringify({ node_id: nodeId }),
    },
  );
  if (!resp.ok) return null;
  const value = (await resp.json()) as LocalTicket;
  ticketCache = { nodeId, value };
  return value;
}

/** The cached ticket for `nodeId`, minting (once, shared) when stale. */
async function ticketFor(nodeId: string): Promise<LocalTicket | null> {
  const cached = ticketCache;
  if (
    cached &&
    cached.nodeId === nodeId &&
    cached.value.expires_at * 1000 - TICKET_SKEW_MS > Date.now()
  ) {
    return cached.value;
  }
  if (!minting) {
    minting = mint(nodeId).finally(() => {
      minting = null;
    });
  }
  return minting;
}

/** Drop the cached ticket — the next request re-mints (on a 403, say). */
export function forgetLocalTicket(): void {
  ticketCache = null;
}

/**
 * The agent-route families the Node can serve, mirrored from
 * `acowork_core::local_plane::LOCAL_AGENT_PREFIXES`. A local copy, not an
 * import: a family missing here only costs the loopback shortcut (the request
 * stays on the Gateway), while the Node refuses any tail it does not know — so
 * the two drifting apart fails toward the Gateway, never the wrong way.
 */
const AGENT_ROUTE_FAMILIES = [
  "sessions",
  "workspaces",
  "git",
  "search",
  "files",
  "health",
];

/** The ticket is read-only — see the module doc. */
const READ_METHODS = new Set(["GET", "HEAD"]);

/**
 * Map a Gateway URL path onto its Node-side path, or `null` when the route is
 * not on the local data plane.
 */
export function planLoopback(pathname: string, method = "GET"): PlannedRoute | null {
  // `/api/agents/{id}/{rest}` → `/agents/{id}/{rest}`
  const agents = /^\/api\/agents\/([^/]+)\/(.*)$/.exec(pathname);
  if (agents) {
    const [, id, rest] = agents;
    if (!READ_METHODS.has(method.toUpperCase())) return null;
    if (!AGENT_ROUTE_FAMILIES.includes(rest.split("/")[0])) return null;
    return { path: `/agents/${id}/${rest}`, capability: "agents", agent: id };
  }
  // `/api/nodes/{id}/shell[/sessions…]` → `/shell[/sessions…]`
  const shell = /^\/api\/nodes\/([^/]+)\/shell(\/.*)?$/.exec(pathname);
  if (shell) return { path: `/shell${shell[2] ?? ""}`, capability: "shell", node: shell[1] };
  // `/api/nodes/{id}/lsp/{tail}` → `/relay/{tail}`
  const lsp = /^\/api\/nodes\/([^/]+)\/lsp\/(.*)$/.exec(pathname);
  if (lsp) return { path: `/relay/${lsp[2]}`, capability: "lsp", node: lsp[1] };
  return null;
}

/** Parse `url` (absolute to the Gateway, or a bare `/api/...` path). */
function parseRequestUrl(url: string): URL | null {
  // Cheap reject before any parsing: only two path families are ever local.
  if (!/\/api\/(agents|nodes)\//.test(url)) return null;
  try {
    if (url.startsWith("/")) return new URL(url, "http://acowork.invalid");
    // A WebSocket endpoint of the Gateway is the same origin with the ws
    // scheme (`buildShellWsUrl` / `buildLspWsUrl` swap it).
    const normalized = url.replace(/^ws(s?):/i, "http$1:");
    const gateway = getGatewayUrl().replace(/\/+$/, "");
    if (gateway && !normalized.startsWith(gateway)) return null;
    return new URL(normalized);
  } catch {
    return null;
  }
}

/**
 * The one gate both callers share: a Gateway URL, a route on the local data
 * plane, this machine's node, and a ticket that grants exactly that.
 */
async function resolveLocal(
  url: string,
  method = "GET",
): Promise<{ route: PlannedRoute; ticket: string; search: string } | null> {
  const parsed = parseRequestUrl(url);
  if (!parsed) return null;
  const route = planLoopback(parsed.pathname, method);
  if (!route) return null;

  const nodeId = await localNodeId();
  if (!nodeId) return null;
  if (route.node && route.node !== nodeId) return null;

  const ticket = await ticketFor(nodeId);
  if (!ticket || !ticket.caps.includes(route.capability)) return null;
  if (route.capability === "agents" && !ticket.agents.includes(route.agent ?? "")) {
    return null;
  }
  return { route, ticket: ticket.ticket, search: parsed.search };
}

/**
 * The loopback target for a Gateway request, or `null` to leave the request
 * where it is. Covers nothing the ticket does not grant.
 */
export async function loopbackForRequest(
  url: string,
  method = "GET",
): Promise<LoopbackTarget | null> {
  const local = await resolveLocal(url, method);
  if (!local) return null;
  return {
    url: `${LOOPBACK_HTTP}${local.route.path}${local.search}`,
    ticket: local.ticket,
  };
}

/**
 * The loopback URL for a Gateway WebSocket endpoint (shell / LSP relay), or
 * `null` to keep the socket on the Gateway.
 *
 * A browser `WebSocket` cannot set a header, so the ticket travels as
 * `?acowork_ticket=` — the Node reads it there and strips it before
 * forwarding.
 */
export async function loopbackSocketUrl(url: string): Promise<string | null> {
  const local = await resolveLocal(url);
  if (!local) return null;
  const out = new URL(`${local.route.path}${local.search}`, LOOPBACK_WS);
  out.searchParams.set("acowork_ticket", local.ticket);
  log.debug("[localDataPlane] loopback socket:", url, "→", local.route.path);
  return out.toString();
}

/** Test seam: forget every cached answer. */
export function _resetLocalDataPlane(): void {
  nodeIdCache = null;
  ticketCache = null;
  minting = null;
}
