/**
 * The turn this device just sent, and whether anything has answered it yet
 * (ADR-106 D9) — the mobile twin of Desktop's `lib/chatTurnInflight`.
 *
 * A Chat surface may only claim liveness about its OWN send. It used to derive
 * the wait line from the transcript's shape ("the newest human row has no
 * answer"), which D9 retired for a real reason: after a reload, a chat whose
 * node died would go on looking busy forever. What D9 did not allow for was the
 * window between the send's POST and the row that turn produces. The POST only
 * waits for delivery (`wake_and_deliver`), and the next durable fact is written
 * by the Runtime AFTER the Chat Router has routed and the execution session has
 * opened its round — measured at 0.1 s to 81 s of Gateway latency. With nothing
 * in the transcript and the composer unlocked again after ~150 ms, that window
 * reads as "my message went nowhere", and a second send races a router that is
 * still deciding the first one. There is no Chat-side queue to absorb that.
 *
 * So the claim stays first-person and self-limiting:
 * - it starts from the response of this device's own POST (the id the Gateway
 *   gave the human's row), never from a shape read off the newest rows;
 * - it ends at the first row that answers that id — the round's reference row
 *   (from then on the block narrates the run, ADR-106 D3/D9), the router's own
 *   reply, or a receipt (ADR-105 delivery failure, §6.5 budget, §5.5.1 fallback);
 * - and it ends on a deadline, so a client that never sees any of those rows
 *   stops asserting the turn is in flight instead of locking the composer for
 *   good. `TURN_INFLIGHT_DEADLINE_MS` is deliberately the same order as the
 *   sweeper's own tick: the turn gets its fallback receipt at about the moment
 *   the client gives up claiming it.
 *
 * Both chat surfaces key the claim on the row id their own POST answered —
 * the 1:1 send and the group fan-out row alike — and the outcome set is the
 * same, because the transcript is.
 */

import type { ChatMessageRow } from './types'

/** One send this device made and has not seen an outcome for. */
export interface InflightTurn {
  /**
   * The durable `message_id` the Gateway assigned to the human's row, taken
   * from the send's own response. This is what every outcome row threads
   * itself to under `meta.in_reply_to`, so it is the only key that can close
   * the claim — a locally invented id would wait for a row that cannot exist.
   */
  messageId: string
  /** Wall clock of the send. Carried for the expiry timer's diagnostics; the
   *  deadline itself is enforced by the store, not by a render-time clock read
   *  (a `Date.now()` inside a memo would make the line's presence depend on
   *  when a re-render happened to occur). */
  at: number
  /**
   * ADR-106 revision (2026-11-08, the turn header): the agent instances this
   * send was EXPECTED to reach, read off the delivery decision's own inputs
   * at send time — for a 1:1 chat, its peer. A fact about the routing's
   * inputs, never an inference from transcript shape (what D9 bans); a
   * re-route or a failed delivery closes the claim with the row that states
   * it, so a wrong name cannot outlive the wait line it replaced. Absent →
   * the surface keeps the generic centered line (the header is an upgrade,
   * never a prerequisite of the claim).
   */
  responders?: string[]
}

/** The responder ids a send is expected to reach (ADR-106 revision
 *  2026-11-08, design 33 §5) — the mobile twin of Desktop's function of the
 *  same name, ladder and all: the 1:1 surface carries `peer`, the group
 *  surface carries the `@`-mention list, the addressed round, and the group's
 *  default responder (ADR-105). One rule, both clients — a drift between the
 *  twins is what makes a turn header name the wrong agent on one screen.
 *
 *  An input naming nothing (no peer, no mentions, no resolvable round, no
 *  default) yields no names, which is the same answer the Desktop surfaces
 *  give for an unresolved identity: the header is an upgrade, and the centered
 *  line carries the wait without it.
 */
/** The delivery decision's inputs, as each surface knows them at send time.
 *  A 1:1 send carries `peer`; a group send carries `mentions` and, for a
 *  level-1 reply, the addressed row as the loaded window has it; an
 *  un-addressed group send carries the group's `defaultResponder`. */
export interface ExpectedRespondersInput {
  /** A 1:1 chat's peer — the only agent that send can reach. */
  peer?: string | null
  /** The `@`-mention list a group send carries (instance ids). */
  mentions?: readonly string[]
  /** The row a group reply addresses (ADR-106 D6 level 1), as this surface can
   *  see it: the row when the loaded window holds it; `null` when the send
   *  addresses a row this surface has not loaded — an UNRESOLVED fact, not an
   *  absent one; `undefined` when this send addresses nothing. */
  repliedRow?: ChatMessageRow | null
  /** The group's default responder (ADR-105). */
  defaultResponder?: string | null
  /** ADR-137 D1: with the auto-route switch on, a one-bot group delivers an
   *  un-addressed message straight to that bot — its id, when that is the
   *  group's shape. A multi-bot group's judgement names nobody until the human
   *  decides, so it passes nothing and claims nobody. */
  autoRouteSoleAgent?: string | null
}

/** The Gateway's `addressed_execution_round` (`http/intent_api.rs`) mirrored:
 *  only a reference row that names BOTH an agent and a session addresses a
 *  round. A reply to any other row is an ordinary turn and the ladder falls
 *  through — which is why the row, not a pre-resolved id, is what the surfaces
 *  hand to `resolveExpectedResponders`. */
function addressedRoundAgent(row: ChatMessageRow): string | null {
  if (row.kind !== 'execution_round') return null
  const agent = row.meta?.agent_instance_id
  const session = row.meta?.agent_session_id
  return agent && session ? agent : null
}

/**
 * The responder ids a send is expected to reach (ADR-106 revision 2026-11-08,
 * design 33 §5) — the ONE place that ladder is written down, so a surface
 * cannot re-derive it and drift. It mirrors the wire, not a wish: the Gateway
 * resolves `in_reply_to` against the whole log and, when the row names a round,
 * delivers to that round's agent ALONE and ignores the mention list beside it;
 * otherwise the `@`s are the targets; an un-addressed group send goes to the
 * default responder (ADR-105); none of those, and the row archives — no claim
 * is armed for it, so an empty list is the honest answer.
 */
export function resolveExpectedResponders(input: ExpectedRespondersInput): string[] {
  if (input.peer) return [input.peer]
  if (input.repliedRow === null) return []
  if (input.repliedRow) {
    const agent = addressedRoundAgent(input.repliedRow)
    if (agent) return [agent]
  }
  const mentions = input.mentions ?? []
  if (mentions.length > 0) return [...mentions]
  const sole = input.defaultResponder || input.autoRouteSoleAgent
  return sole ? [sole] : []
}

/** Backstop for a turn whose outcome rows never arrive (a Runtime that died
 *  between delivery and round open, a lost receipt). Matches the sweeper's
 *  300 s pass, which is what eventually writes the missing receipt. */
export const TURN_INFLIGHT_DEADLINE_MS = 300_000

/**
 * Did anything answer the human's row? The service says so: every served row
 * carries `delivery.answered`, computed from the log's `in_reply_to` reverse
 * edge (design 31 §6). This module used to answer the question itself by
 * scanning rows for an outcome kind — a rule that had to be kept identical to
 * Desktop's copy of it, and that could never close for a row whose reference
 * was empty (the card bug).
 *
 * A row with no `delivery` is one this device inserted optimistically before
 * the write's response came back: not projected yet, so the claim stands.
 */
export function turnSettled(rows: readonly ChatMessageRow[], turn?: InflightTurn): boolean {
  if (!turn) return true
  const row = rows.find((r) => r.meta?.message_id === turn.messageId)
  if (!row?.delivery) return false
  // A live delivery alert is an outcome too: the send did not land, and that is
  // what the line was waiting to say (ADR-105 D5 revision 2026-11-06 — the alert
  // replaced the persisted receipt that used to close this claim).
  return row.delivery.answered || Boolean(row.delivery.alert)
}

/**
 * Is this surface's own send still owed a first visible outcome? Drives BOTH
 * the waiting line and the composer lock: one state, so the line can never
 * outlive the lock it explains.
 */
export function turnInflight(rows: readonly ChatMessageRow[], turn?: InflightTurn): boolean {
  return !!turn && !turnSettled(rows, turn)
}
