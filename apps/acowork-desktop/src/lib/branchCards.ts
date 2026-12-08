/**
 * Archive / job cards — the **data model** of the three-level read (ADR-129 §7).
 *
 * One archived stretch of work and one finished subagent job are the same
 * artifact, so they share this module and one card component. The shape is the
 * contract's: `goal` (what the stretch was for), `conclusion` (what came of it),
 * `evidence` (located facts). A card renders `goal → conclusion` folded, the
 * `evidence` list on first open, and the raw archived rows on second open —
 * each level a separate request, so a session with 200 archives still paints
 * instantly and a card nobody opens costs nothing.
 *
 * Nothing here parses prose. The bubbles are the contract's fields, which is
 * what lets a bilingual session and an `unstructured` job take the same path.
 */

import { getGatewayUrl } from "./config";
import { useAuthStore } from "../stores/authStore";

/** `B-00007` (an archived stretch) / `J-00003` (a subagent job). */
export type BranchKind = "archive" | "job";

/** How much to trust the shape of the artifact. `unstructured` means the job
 *  could not answer in the schema in time — its raw text is kept, and it has no
 *  evidence list to show. */
export type BranchQuality = "structured" | "verbose" | "unstructured";

/** One L1 card: what the folded row needs, and nothing more. */
export interface BranchCardFacts {
  id: string;
  kind: BranchKind;
  quality: BranchQuality;
  /** `goal → conclusion`, composed server-side. */
  brief: string;
  /** Messages in the archived span (0 for a job, whose span is its own log). */
  messages: number;
  tokens: number;
  /** ISO-8601 — the timeline position of the card. */
  at: string;
}

/** L2: one card opened — the bubbles plus their located evidence. */
export interface BranchDetail extends BranchCardFacts {
  goal: string;
  conclusion: string;
  evidence: string[];
}

/** `B-00007` / `J-00003` anywhere in a line of text. */
const BRANCH_ID_RE = /[BJ]-\d{5}/;

/**
 * The archive card a `context_archive` **tool call** already carries.
 *
 * This is why an archive card needs no timeline insertion of its own: archiving
 * *is* a tool call, so the call's own row in the execution block is the archive's
 * position in time — and its parameters already hold `goal`/`conclusion`/
 * `evidence`, so L1 **and** L2 cost zero requests. Only L3 (`/raw`) is fetched.
 *
 * `null` when the call did not succeed (no `B-*` in the result) or the argument
 * shape is not the contract's — the row then keeps rendering as a plain tool row.
 */
export function archivedCardFromToolCall(
  toolName: string,
  rawArgs: string,
  resultText: string,
): (BranchCardFacts & { evidence: string[] }) | null {
  if (toolName !== "context_archive") return null;
  const id = resultText.match(BRANCH_ID_RE)?.[0];
  if (!id) return null;
  let params: Record<string, unknown>;
  try {
    params = JSON.parse(rawArgs || "{}") as Record<string, unknown>;
  } catch {
    return null;
  }
  const text = (v: unknown) => (typeof v === "string" ? v.trim() : "");
  const goal = text(params.goal);
  const conclusion = text(params.conclusion);
  if (!goal || !conclusion) return null;
  const evidence = Array.isArray(params.evidence)
    ? params.evidence.filter((e): e is string => typeof e === "string" && !!e.trim())
    : [];
  const messages = Number(resultText.match(/(\d+)\s*条消息/)?.[1] ?? 0) || 0;
  return {
    id,
    kind: "archive",
    quality: "structured",
    brief: `${goal} → ${conclusion}`,
    messages,
    tokens: 0,
    at: "",
    evidence,
  };
}

/** L3: one page of the archived rows, verbatim. */
export interface BranchRawPage {
  rows: string[];
  offset: number;
  eof: boolean;
}

/** Runtime-side coordinates a branch read needs. Both come from the round row's
 *  own metadata; when either is missing the card folds to a plain row rather
 *  than guessing a path. */
export interface BranchCoords {
  agentInstanceId: string;
  sessionId: string;
}

/** Default L1 page size — mirrors the Runtime's `PAGE_DEFAULT`. */
export const BRANCH_PAGE_DEFAULT = 20;
/** L3 page size — mirrors the Runtime's `RAW_PAGE`. */
export const BRANCH_RAW_PAGE = 50;

function authHeaders(): Record<string, string> {
  const token = useAuthStore.getState().accessToken;
  return token ? { Authorization: `Bearer ${token}` } : {};
}

function base(coords: BranchCoords, sid: string): string {
  return `${getGatewayUrl()}/api/agents/${encodeURIComponent(
    coords.agentInstanceId,
  )}/sessions/${encodeURIComponent(sid)}/branches`;
}

async function getJson<T>(url: string, signal?: AbortSignal): Promise<T> {
  const resp = await fetch(url, { headers: authHeaders(), signal });
  if (!resp.ok) {
    const text = await resp.text().catch(() => "");
    throw new Error(`branches ${resp.status} ${text.slice(0, 200)}`);
  }
  return (await resp.json()) as T;
}

/** L1 — the newest cards, toward older ones with `before`. */
export async function fetchBranchCards(
  coords: BranchCoords,
  opts?: { limit?: number; before?: string; signal?: AbortSignal },
): Promise<{ cards: BranchCardFacts[]; next: string | null; total: number }> {
  const q = new URLSearchParams();
  q.set("limit", String(opts?.limit ?? BRANCH_PAGE_DEFAULT));
  if (opts?.before) q.set("before", opts.before);
  return getJson(base(coords, coords.sessionId) + `?${q.toString()}`, opts?.signal);
}

/** L2 — one card's evidence list. One request per card, cached by id upstream. */
export async function fetchBranchDetail(
  coords: BranchCoords,
  branchId: string,
  signal?: AbortSignal,
): Promise<BranchDetail> {
  return getJson(base(coords, coords.sessionId) + `/${encodeURIComponent(branchId)}`, signal);
}

/** L3 — a page of the archived rows. */
export async function fetchBranchRaw(
  coords: BranchCoords,
  branchId: string,
  opts?: { offset?: number; limit?: number; signal?: AbortSignal },
): Promise<BranchRawPage> {
  const q = new URLSearchParams();
  q.set("offset", String(opts?.offset ?? 0));
  q.set("limit", String(opts?.limit ?? BRANCH_RAW_PAGE));
  return getJson(
    base(coords, coords.sessionId) + `/${encodeURIComponent(branchId)}/raw?${q.toString()}`,
    opts?.signal,
  );
}

/** Split the server-composed `brief` into its two bubbles.
 *
 * The index stores one line (`goal → conclusion`) because that is what the model
 * reads; the card needs the halves. Splitting on the first separator is exact
 * for everything this module wrote, and a `conclusion` that itself contains
 * `→` keeps its text (only the first split is taken). L2 replaces both halves
 * with the authoritative fields as soon as it lands. */
export function splitBrief(brief: string): { goal: string; conclusion: string } {
  const at = brief.indexOf(" → ");
  if (at < 0) return { goal: brief, conclusion: "" };
  return { goal: brief.slice(0, at), conclusion: brief.slice(at + 3) };
}

/** Runtime coordinates off a transcript row's metadata, or `null`. */
export function branchCoordsFrom(
  meta: Record<string, unknown> | undefined,
): BranchCoords | null {
  const agentInstanceId =
    typeof meta?.agent_instance_id === "string" ? meta.agent_instance_id.trim() : "";
  const sessionId =
    typeof meta?.agent_session_id === "string" ? meta.agent_session_id.trim() : "";
  if (!agentInstanceId || !sessionId) return null;
  return { agentInstanceId, sessionId };
}

/** Is this id one this module can serve? Guards a hand-edited row. */
export function isBranchId(id: string | null | undefined): boolean {
  return !!id && /^[BJ]-\d{5}$/.test(id.trim());
}

/** `B-00007` → `archive`. */
export function kindOfBranchId(id: string): BranchKind {
  return id.trim().startsWith("J-") ? "job" : "archive";
}