/**
 * The Chat surface's execution-block read (ADR-106 D3/D5/D9, ADR-135 §9.5).
 *
 * A chat transcript holds one bodyless `execution_round` row per round of work
 * (D3). What the round actually did — the human's row, the agent's answer, the
 * card it is parked on, how it ended — lives in the EXECUTION session, and is
 * read straight from the Runtime through the reverse proxy
 * (`GET /api/agents/{id}/sessions/{sid}/rounds?ids=`, the `proxy.rs` read path
 * ADR-135 §9.5 returns to). The gateway's `/api/chat-blocks` composition — and
 * the user service's projection cache behind it — is gone.
 *
 * The two rules this module exists to keep:
 * - a ref is the row's own coordinate triple, never a lookup the client invents
 *   (a missing `agent_session_id` means there is no block to read, D3);
 * - `pending` is the only status that may be re-read: a terminal projection is
 *   immutable history, so polling it would be re-fetching history as if it were
 *   live.
 */

import { getGatewayUrl } from "./config";
import type { IntentDisplay, TurnSpeaker } from "./types";
import { useAuthStore } from "../stores/authStore";

/** The card a round is parked on (ADR-106 D8): what the round is waiting for,
 *  and what the human can answer with. Rendered inside the block, never as a
 *  chat row. */
export interface BlockCard {
  /** `approval` | `ask_question` | `pause`. */
  kind: string;
  /** The coordinate the answer resolves against. */
  request_id: string;
  /** The question, in the agent's own words. */
  prompt?: string;
  /** Labels the human may pick; empty for a free-text answer. */
  options?: string[];
}

/** The **human** rendering of an agent-origin turn (design 27 §5.4.5).
 *
 *  A turn's machine text (`RoundProjection.user.body`, a bubble's `content`) is
 *  the envelope (`[intent:…] {params}` plus the reply coordinates) because the
 *  model reads it. This is the same turn written for the reader: `summary` is one
 *  line, `body` is Markdown. Absent on a human turn — its body already is the
 *  person's words — and on every row written before the projection existed, where
 *  the surfaces keep their old rendering.
 *
 *  Declared once, in `types.ts` ({@link IntentDisplay}): the producer, both read
 *  models and every surface speak this one shape. */
export type RoundUserDisplay = IntentDisplay;

/** One round's projected content, verbatim from the execution session. */
export interface RoundProjection {
  round_id: string;
  /** The Chat this round's session is bound to — checked server-side (D10). */
  chat_session_id?: string;
  user?: {
    body: string;
    ts: string;
    /** What a human reads instead of `body`; see {@link RoundUserDisplay}. */
    display?: RoundUserDisplay | null;
    /** Who actually spoke this turn, when that is not the session's initiator
     *  (plan D3). Absent on an ordinary turn; see {@link TurnSpeaker}. */
    speaker?: TurnSpeaker | null;
  } | null;
  answer?: { body: string; ts: string } | null;
  card?: BlockCard | null;
  terminal: boolean;
  /** `in_progress` / `completed` / `aborted` / `failed` / `waiting` /
   *  `interrupted` / `unknown`. */
  status: string;
}

/** One entry of the block read's answer, in request order. */
export interface ChatBlockEntry {
  ref: string;
  agent_instance_id: string;
  agent_session_id: string;
  round_id: string;
  /** `ok` renders the block; `pending` renders it live and may be re-read;
   *  `not_found` is an explicit hole; `unreachable` offers a retry (D9). */
  status: "ok" | "pending" | "not_found" | "unreachable";
  projection?: RoundProjection;
  detail?: string;
}

/** The row fields a block ref is built from. `ChatMessageRow.meta`'s relevant
 *  subset — kept structural so this module does not own the transcript type. */
export interface BlockRefParts {
  agent_instance_id?: string;
  agent_session_id?: string;
  round_id?: string;
}

/** `instance|session|round`, the Gateway's cache and response key.
 *  `null` when the row names no resolvable round: a reference missing any of its
 *  three coordinates addresses nothing, and inventing a fourth would put a block
 *  under a row that has no run behind it (D3). */
export function blockRefOf(meta?: BlockRefParts): string | null {
  const instance = meta?.agent_instance_id?.trim() ?? "";
  const session = meta?.agent_session_id?.trim() ?? "";
  const round = meta?.round_id?.trim() ?? "";
  if (!instance || !session || !round) return null;
  return `${instance}|${session}|${round}`;
}

/** Round ids one upstream read may name — the Runtime's own `BATCH_MAX_IDS`
 *  (ADR-106 D4). A longer list is chunked, never rejected. */
const ROUND_BATCH_MAX = 64;

/** One round as the Runtime's round read returns it (`found: false` is a hole,
 *  `found: false` + `error` is a round whose rows could not be read). */
interface RoundWire extends Partial<RoundProjection> {
  round_id?: string;
  found?: boolean;
  error?: string;
}

/** One authenticated batched read, resolved through the reverse proxy
 *  (`GET /api/agents/{id}/sessions/{sid}/rounds?ids=` — ADR-106 D4, the
 *  `proxy.rs` read path ADR-135 §9.5 returns to). Refs the caller already
 *  holds are trimmed by the store so a re-render mid-flight cannot re-request a
 *  block that just landed.
 *
 *  There is no server-side projection cache behind this any more, so no
 *  "bound to this chat" guard either: the read is authorised by the caller's
 *  access to the agent, and the refs come from the transcript already on
 *  screen. */
export async function fetchChatBlocks(
  refs: string[],
  opts?: { signal?: AbortSignal },
): Promise<ChatBlockEntry[]> {
  if (refs.length === 0) return [];
  const token = useAuthStore.getState().accessToken;
  const headers: Record<string, string> = token ? { Authorization: `Bearer ${token}` } : {};
  // One read per execution session — a transcript window spans many rounds of
  // the same session, and asking per round would make it one round trip each.
  const bySession = new Map<string, string[]>();
  for (const ref of refs) {
    const [instance, session, round] = ref.split("|");
    if (!instance || !session || !round) continue;
    const key = `${instance}|${session}`;
    const list = bySession.get(key) ?? [];
    list.push(round);
    bySession.set(key, list);
  }
  const out: ChatBlockEntry[] = [];
  for (const [key, rounds] of bySession) {
    const [instance, session] = key.split("|");
    for (let i = 0; i < rounds.length; i += ROUND_BATCH_MAX) {
      out.push(
        ...(await readSessionRounds(
          instance,
          session,
          rounds.slice(i, i + ROUND_BATCH_MAX),
          headers,
          opts?.signal,
        )),
      );
    }
  }
  return out;
}

/** One session's chunk, mapped onto {@link ChatBlockEntry}. A failed read is
 *  reported per ref as `unreachable` (the retry affordance) rather than thrown:
 *  one unreachable session must not blank the other blocks in the window. */
async function readSessionRounds(
  instance: string,
  session: string,
  roundIds: string[],
  headers: Record<string, string>,
  signal?: AbortSignal,
): Promise<ChatBlockEntry[]> {
  const refOf = (round: string) => `${instance}|${session}|${round}`;
  const entry = (
    round: string,
    status: ChatBlockEntry["status"],
    extra?: { detail?: string; projection?: RoundProjection },
  ): ChatBlockEntry => ({
    ref: refOf(round),
    agent_instance_id: instance,
    agent_session_id: session,
    round_id: round,
    status,
    ...extra,
  });
  const url =
    `${getGatewayUrl()}/api/agents/${encodeURIComponent(instance)}` +
    `/sessions/${encodeURIComponent(session)}/rounds` +
    `?ids=${roundIds.map(encodeURIComponent).join(",")}`;
  let resp: Response;
  try {
    resp = await fetch(url, { headers, signal });
  } catch (e) {
    const detail = e instanceof Error ? e.message : String(e);
    return roundIds.map((r) => entry(r, "unreachable", { detail }));
  }
  if (!resp.ok) {
    const text = await resp.text().catch(() => "");
    const detail = `rounds ${resp.status} ${text.slice(0, 200)}`;
    return roundIds.map((r) => entry(r, "unreachable", { detail }));
  }
  const body = (await resp.json().catch(() => ({}))) as { rounds?: RoundWire[] };
  const answered = new Map<string, RoundWire>();
  for (const round of body.rounds ?? []) {
    if (round.round_id) answered.set(round.round_id, round);
  }
  return roundIds.map((round) => {
    const wire = answered.get(round);
    if (!wire || wire.found !== true) {
      // A round that came back absent is an explicit hole; `error` says the
      // round exists but its rows could not be read (a retry may succeed).
      return wire?.error
        ? entry(round, "unreachable", { detail: wire.error })
        : entry(round, "not_found");
    }
    // `pending` is the only status a surface may re-read (D9): a round that has
    // not reached a terminal state can still gain an answer or a card.
    return entry(round, wire.terminal ? "ok" : "pending", {
      projection: wire as RoundProjection,
    });
  });
}
