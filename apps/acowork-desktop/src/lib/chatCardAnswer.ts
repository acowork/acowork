/**
 * chatCardAnswer — answering an addressing card is a RE-DELIVERY (ADR-106 D6).
 *
 * A `session_choice` / `confirm_continue` card asks "which task did you mean?"
 * about a message the human already wrote. So the answer is not a new
 * utterance: it is the same words, now addressed, sent again. Carrying the
 * original row's id as `message_id` is what keeps that honest — the store
 * dedupes on it, so the transcript holds ONE message while the delivery goes
 * out, and a surface that re-typed the text would show the human the same
 * sentence twice for a single decision.
 *
 * The address names only the agent that asked. A card is that agent's question
 * about its own runs, so answering it must not re-route a second agent's turn
 * — which is why the group surface sends `target_sessions` / `force_new_for`
 * keyed by that instance, and the 1:1 surface sends the single-session form.
 */

import { useAuthStore } from "../stores/authStore";
import { getGatewayUrl } from "./config";
import type {
  CardAnswerFacts,
  ChatAddress,
  ChatMessageRow,
} from "../stores/chatSessionStore";

/** What the human clicked. */
export interface CardChoice {
  sessionId?: string;
  forceNew?: boolean;
  /** ADR-137 D7: a routing card's one option — hand the message to THIS bot,
   *  as a plain direct @ rather than into a named execution session. */
  targetAgentId?: string;
  /** ADR-137 D7: the routing card's "don't" — close it, deliver nothing. */
  dismiss?: boolean;
}

/** The two routing notices (ADR-137 D7). `route_suggestion` is the card;
 *  `route_suggestion_closed` is the closure row the service writes on
 *  "don't" — a fact for the projection, never something to paint. */
export const ROUTE_SUGGESTION = "route_suggestion";
export const ROUTE_SUGGESTION_CLOSED = "route_suggestion_closed";

/** What delivering a click reports back to the card.
 *
 *  `false` is the only value with a meaning the card acts on: it says "nothing
 *  was delivered", so the question re-opens instead of staying busy on a click
 *  that never moved. Everything else (`true`, `void`) means the click became a
 *  delivery, and the card then holds its busy state until the projection answers
 *  it away — a surface that cannot tell does not get to promise a retry. */
export type CardChooseResult = void | boolean;

/** One click on a card's option. The card awaits it; see
 *  [`CardChooseResult`] for what the answer changes. */
export type CardChooseHandler = (
  choice: CardChoice,
) => CardChooseResult | Promise<CardChooseResult>;

/** A surface's card-answer handler: the click plus the row it belongs to (the
 *  row names the message the answer is re-delivered under). */
export type CardAnswerHandler = (
  card: ChatMessageRow,
  choice: CardChoice,
) => CardChooseResult | Promise<CardChooseResult>;

/** The facts a re-delivery needs. The address shape is the surface's own: the
 *  group channel names a session per agent, the 1:1 channel names one. */
export interface CardAnswer {
  text: string;
  attachmentIds: string[];
  /** The agent that asked — the instance the address belongs to. On a routing
   *  card this is the platform sender (`"system"`), which is why that card
   *  addresses `targetAgentId` instead. */
  agentId: string;
  /** The row being re-delivered; sent as `message_id` so it stays one row. */
  messageId: string;
  sessionId?: string;
  forceNew?: boolean;
  /** ADR-137 D7: the bot the routing card proposed, and the only address the
   *  answer carries — no session, no new-work flag. */
  targetAgentId?: string;
}

/**
 * Fold the human's click into the service's answer.
 *
 * `facts` is what the service resolved from the log (`fetchCardAnswer`) — the
 * original words, their attachments and the row's pinned material. This
 * function adds only the address the human just chose; `null` when the click
 * named neither a session nor new work, because a delivery with no address is
 * not a decision the human made.
 */
export function answerWithChoice(
  facts: CardAnswerFacts,
  choice: CardChoice,
): CardAnswer | null {
  // The card's author IS the agent whose runs are on offer (`from` on the
  // notice write); a card with no author cannot be addressed at all.
  const agentId = facts.agentId.trim();
  if (!agentId || !facts.messageId) return null;
  // A routing card names its own bot: the click only confirms it.
  const targetAgentId = choice.targetAgentId?.trim() || facts.targetAgentId?.trim() || undefined;
  const sessionId = choice.sessionId?.trim() || undefined;
  const forceNew = choice.forceNew === true;
  if (!sessionId && !forceNew && !targetAgentId) return null;
  return {
    text: facts.text,
    attachmentIds: facts.attachmentIds,
    agentId,
    messageId: facts.messageId,
    sessionId,
    forceNew,
    ...(targetAgentId ? { targetAgentId } : {}),
  };
}

/** The `system_notice` types that carry an ADDRESSING QUESTION — the router
 *  ("which task did you mean?" / "continue this one?") asking the human to place
 *  their own words. One vocabulary, because three places must agree on it: the
 *  renderer that draws the card, the surfaces that hand it an answer, and the
 *  layout that decides which card belongs at a run's tail. A drift between them
 *  is a card nobody can answer. */
export const CARD_NOTICES = [
  "session_choice",
  "confirm_continue",
  ROUTE_SUGGESTION,
] as const;

/** Is this `notice_type` an answering card? (Absent type = not a card.) */
export function isCardNotice(noticeType: string | undefined): boolean {
  return (CARD_NOTICES as readonly string[]).includes(noticeType ?? "");
}

/** Whether this human may answer the card (ADR-106 D10). The card asks the
 *  person who spoke — `to` is them — so a bystander gets the question without
 *  the answer. An empty `me` is local mode, where the surface cannot resolve an
 *  id because there is exactly one person: refusing there would hide the only
 *  answerable card in the app. */
export function mayAnswerCard(card: ChatMessageRow, me: string): boolean {
  return !me || !card.to || card.to === me;
}

/** Close a routing card with "don't" (ADR-137 D7). The service writes the
 *  closure row (a refresh or another device must still see it closed) and
 *  rings the participants; only the person the card was handed to may. */
export async function dismissRouteCard(
  chatSessionId: string,
  cardMessageId: string,
): Promise<void> {
  const token = useAuthStore.getState().accessToken;
  const resp = await fetch(
    `${getGatewayUrl()}/api/chat-sessions/${encodeURIComponent(chatSessionId)}/messages/${encodeURIComponent(cardMessageId)}/dismiss`,
    {
      method: "POST",
      headers: token ? { Authorization: `Bearer ${token}` } : {},
    },
  );
  if (!resp.ok) {
    throw new Error(`card dismiss → ${resp.status}`);
  }
}

/** The group form of the answer's address (D7's per-agent `target_sessions`). */
export function groupCardAddress(answer: CardAnswer): ChatAddress {
  // A routing card addresses a bot, not a session: the re-delivery is a plain
  // direct @ (the target list carries the bot), so no session or new-work
  // address rides along.
  if (answer.targetAgentId) return { messageId: answer.messageId };
  return answer.sessionId
    ? {
        targetSessions: { [answer.agentId]: answer.sessionId },
        messageId: answer.messageId,
      }
    : {
        forceNewFor: [answer.agentId],
        messageId: answer.messageId,
      };
}

/** The 1:1 form (the first level is degenerate there, so one session id). */
export function directCardAddress(answer: CardAnswer): ChatAddress {
  return answer.sessionId
    ? {
        targetSession: answer.sessionId,
        messageId: answer.messageId,
      }
    : {
        forceNew: true,
        messageId: answer.messageId,
      };
}
