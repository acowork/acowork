/**
 * The chat conversation as DATA — one list of things that were said, in order.
 *
 * Both chat surfaces used to derive this themselves: the fullscreen from its
 * run-block fold, the grid card from a second, hand-written pass over rows plus
 * projections. The two drifted, and every drift showed up as "the card is
 * missing a message" — a question on the wrong side, an answer that never
 * appeared, a turn drawn twice. The shaping therefore lives here, once, as a
 * pure function: the surfaces differ only in HOW MUCH of it they render, which
 * is a business-module decision and not a second data model.
 *
 * Layering: this is the data model — it takes rows and block reads and returns
 * plain values. It reads no store, holds no state and renders nothing. The
 * fetching/binding half is `hooks/useChatConversation.ts`.
 *
 * Two facts this module owns, because they are read model facts and not
 * presentation ones:
 *
 * - A round's question is not always a row. A turn composed in the execution
 *   view writes an `execution_round` row and nothing else, so the human's
 *   sentence exists only in `projection.user` (measured: a live session had 29
 *   consecutive origin rounds and not one `user_message` row). A round that
 *   names its row (`meta.in_reply_to`) must NOT have its question drawn from
 *   the projection — that row already says it, and drawing both doubles it.
 * - "Own" is about the SPEAKER, not the row kind. Every human row is a
 *   `user_message`, so keying on the kind paints a group's other members as the
 *   viewer. `projection.user.speaker` is written only when a turn was voiced by
 *   somebody other than the session's initiator, so its ABSENCE means the
 *   reader — not "unknown author".
 */
import type { ChatBlockEntry, RoundProjection } from "./chatBlocks";
import type { TranscriptItem } from "./chatTranscript";

/** The row fields the shaping reads. `ChatMessageRow` satisfies this; so does a
 *  hand-built fixture, which keeps the model testable without the store. */
export interface ConversationRow {
  seq: number;
  from: string;
  kind: string;
  body: string;
  meta?: {
    message_id?: string;
    in_reply_to?: string;
    agent_session_id?: string;
    agent_instance_id?: string;
    round_id?: string;
  } | null;
}

/**
 * One thing said in the conversation, ready to render. THREE kinds and no
 * fourth, because that is what a chat log holds: the human's message, the
 * agent's plain answer, and a card standing for an execution session.
 *
 * The card is the session, not the round. A surface that needs the turn-by-turn
 * inside it drills in (`onJumpToExec` → the execution log), which is why this
 * model costs ONE block read per session instead of one per round — a long
 * session's 48 rounds were 48 reads to draw a single answer line.
 */
export type ConversationMessage =
  | { kind: "user"; key: string; own: boolean; text: string; from: string }
  | { kind: "reply"; key: string; own: false; text: string; from: string }
  | {
      kind: "run";
      key: string;
      own: false;
      /** What the card names: the execution session it stands for. */
      session: string;
      instanceId: string;
      /** The session's newest round — the ONE read its collapsed form needs. */
      ref: string;
      /** How many rounds the session has in this window; the card's count. */
      rounds: number;
      /** The newest round's answer, "" while it has none. */
      text: string;
      from: string;
    };

/** The sentence a human typed for this round, as a paragraph (the collapsed
 *  block's title line is {@link askedLine}). */
export function askedParagraph(projection: RoundProjection | undefined): string {
  // A display PRESENT is a decision, not a hint: the turn has a human rendering
  // and an empty `body` only means the producer wrote a one-line `summary`.
  // Falling through to `user.body` there would paint the machine envelope.
  const display = projection?.user?.display;
  if (display) return (display.body || display.summary || "").trim();
  return (projection?.user?.body ?? "").trim();
}

/** The one-line form of the same sentence — a name for the round. */
export function askedLine(projection: RoundProjection | undefined): string {
  const display = projection?.user?.display;
  if (display) return (display.summary || display.body || "").trim();
  return (projection?.user?.body ?? "").trim();
}

/** What the agent said for this round. */
export function answeredText(entry: ChatBlockEntry | undefined): string {
  return (entry?.projection?.answer?.body ?? "").trim();
}

/** Who spoke for this round's question: the disclosure's author, or `""` for
 *  an ordinary turn (which is the session's initiator — see `ownOf`). */
export function askedBy(projection: RoundProjection | undefined): string {
  return projection?.user?.speaker?.author?.trim() ?? "";
}

const isRound = (row: ConversationRow): boolean => row.kind === "execution_round";

/** The newest run row in the window — the round a surface's status line speaks
 *  about (its session is where the live state is read from). */
export function newestRoundRow<T extends ConversationRow>(
  rows: readonly T[],
): T | undefined {
  for (let i = rows.length - 1; i >= 0; i -= 1) if (isRound(rows[i]!)) return rows[i];
  return undefined;
}

/** The session a card opens on: the newest run's. A Chat session accumulates
 *  rounds from many execution sessions, and the unit a surface shows is the
 *  session, not the chat. */
export function latestSession(rows: readonly ConversationRow[]): string | null {
  for (let i = rows.length - 1; i >= 0; i -= 1) {
    const sid = rows[i].meta?.agent_session_id?.trim();
    if (isRound(rows[i]) && sid) return sid;
  }
  return null;
}

/**
 * Scope the log to one execution session.
 *
 * Only rows that BELONG to a run are scoped: chat-level speech (`agent_message`,
 * the router's `system_notice`) is the session's, and a `user_message` is kept
 * when a round of this session answers it.
 */
export function scopeToSession<T extends ConversationRow>(
  rows: readonly T[],
  session: string | null,
): T[] {
  if (!session) return [...rows];
  const allRounds = rows.filter(isRound);
  const answeredHere = new Set(
    allRounds
      .filter((r) => r.meta?.agent_session_id === session)
      .map((r) => r.meta?.in_reply_to)
      .filter((id): id is string => !!id),
  );
  // Which questions ANOTHER session claimed. A question no round has answered
  // yet is not "another session's": it is the newest thing the human said, and
  // the send path writes it before the round that will answer it exists. The
  // first version asked "is it answered by this session?", which dropped
  // exactly that row — the card sat on the previous exchange until the round
  // appeared, and a question asked and left unanswered could never be seen.
  const answeredElsewhere = new Set(
    allRounds
      .filter((r) => r.meta?.agent_session_id !== session)
      .map((r) => r.meta?.in_reply_to)
      .filter((id): id is string => !!id),
  );
  return rows.filter((r) => {
    if (isRound(r)) return r.meta?.agent_session_id === session;
    if (r.kind === "user_message") {
      const id = r.meta?.message_id;
      if (!id) return true;
      return answeredHere.has(id) || !answeredElsewhere.has(id);
    }
    return true;
  });
}

/**
 * The conversation, oldest first, derived from the FOLD — never from raw rows.
 *
 * The fold (`buildTranscriptItems`) already decided which human sentence stands
 * on the transcript as its own bubble and which one a block claims as its
 * question line, and which rounds belong to which session. Re-deriving that from
 * rows is how the card grew a second, disagreeing answer: questions nobody in
 * the conversation asked, answers under the wrong name, one message drawn twice.
 * There is one derivation now, and it takes the same items the fullscreen panel
 * renders.
 */
export function conversationMessages(
  items: readonly TranscriptItem[],
  entries: Record<string, ChatBlockEntry | undefined>,
  opts: { me?: string | null } = {},
): ConversationMessage[] {
  const me = opts.me ?? null;
  const out: ConversationMessage[] = [];
  for (const item of items) {
    if (item.kind === "row") {
      const row = item.row;
      const text = (row.body ?? "").trim();
      if (!text) continue;
      if (row.kind === "user_message") {
        out.push({
          kind: "user",
          key: `u:${row.seq}`,
          own: !me || row.from === me,
          text,
          from: row.from ?? "",
        });
      } else if (row.kind === "agent_message") {
        out.push({
          kind: "reply",
          key: `a:${row.seq}`,
          own: false,
          text,
          from: row.from ?? "",
        });
      }
      // Everything else (`system_notice`, `interaction_request`) is not speech:
      // its content reaches the reader through the card it belongs to.
      continue;
    }
    // A block IS one message now — the execution session as a card. The rounds
    // inside it are the card's own drill-down, not N messages of the chat: that
    // flattening is what made a page of 48 rounds render as 48 bubbles here and
    // one block there.
    const newest = item.rounds[item.rounds.length - 1];
    if (!newest) continue;
    const entry = entries[newest.ref];
    // The human's turn still has to be SAID. An ORIGIN round — a turn composed
    // in the execution view — writes no `user_message` row at all, so its
    // sentence exists only in `projection.user`; a card that swallowed it would
    // leave the agent answering a question nobody in the chat can see.
    if (!newest.questionOnTranscript) {
      const said = (newest.triggerRow?.body ?? "").trim() || askedParagraph(entry?.projection);
      if (said) {
        const author = newest.triggerRow ? newest.triggerRow.from : askedBy(entry?.projection);
        out.push({
          kind: "user",
          key: `ask:${newest.ref}`,
          own: author ? author === me : true,
          text: said,
          from: author || "",
        });
      }
    }
    out.push({
      kind: "run",
      key: `run:${item.execSessionId}`,
      own: false,
      session: item.execSessionId,
      instanceId: item.instanceId,
      ref: newest.ref,
      rounds: item.rounds.length,
      text: newestAnswer(item.rounds, entries),
      // The ANSWERER is the round's own agent, named by the block ref: a round
      // row's `from` is not that id on every write path, and an author the
      // registry cannot resolve paints a blank face.
      from: (newest.roundRow.meta?.agent_instance_id ?? newest.roundRow.from) || "",
    });
  }
  return out;
}

/** The newest block read that actually says something about its round.
 *
 *  `not_found` and `unreachable` are HOLES (a read that raced the write, a batch
 *  that failed), not evidence that a run has no outcome — a status line built on
 *  one of them goes blank while the round before it already said how the work
 *  went. Skips until it finds a read that is a fact.
 */
export function newestSettledEntry(
  entries: Record<string, ChatBlockEntry | undefined>,
  refs: readonly string[],
): ChatBlockEntry | undefined {
  for (let i = refs.length - 1; i >= 0; i -= 1) {
    const entry = entries[refs[i]!];
    if (entry && entry.status !== "not_found" && entry.status !== "unreachable") {
      return entry;
    }
  }
  return undefined;
}

/**
 * How many of a session's newest rounds a COLLAPSED card reads.
 *
 * The card's body is the session's newest answer, and the newest round has none
 * while the agent is still working on it — so reading exactly one ref drew a run
 * mid-turn as a card with a question, a round count and no answer at all. The
 * window covers "the last round is still running" without paying for the 48
 * rounds behind it (a terminal projection is cached; a live one is the only
 * read). ponytail: ceiling is a session whose last 3 rounds all have no answer —
 * the body then stays empty until one lands, and the fix is a bigger window, not
 * a per-round read.
 */
export const TAIL_ROUNDS = 3;

/** The newest answer among the rounds a surface could read. */
function newestAnswer(
  rounds: readonly { ref: string }[],
  entries: Record<string, ChatBlockEntry | undefined>,
): string {
  for (let i = rounds.length - 1; i >= 0; i -= 1) {
    const said = answeredText(entries[rounds[i]!.ref]);
    if (said) return said;
  }
  return "";
}

/** Every round's block ref, in fold order — the ONE ref list a surface reads. */
export function roundRefsOf(items: readonly TranscriptItem[]): string[] {
  const refs: string[] = [];
  for (const item of items) {
    if (item.kind !== "run") continue;
    // The session's newest rounds ({@link TAIL_ROUNDS}): what a collapsed card
    // draws is the newest ANSWER, and the newest round is unanswered for as long
    // as the agent is working. Rounds older than the window live behind the
    // card's drill-down (its execution log). Same window, same reason, in
    // `ChatExecutionBlock`.
    for (const round of item.rounds.slice(-TAIL_ROUNDS)) refs.push(round.ref);
  }
  return refs;
}
