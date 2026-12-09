/**
 * The chat conversation as BOUND DATA — the middleware between the stores and
 * the two surfaces that render a chat.
 *
 * This is the ONE place rows, the fold, the block reads and the viewer are put
 * together. A surface receives `items` (the fold the fullscreen draws) and
 * `messages` (the same fold, flattened) and decides only how much of either to
 * render — which is the whole of the card/fullscreen difference. There is no
 * per-surface derivation left to drift, and therefore no way for one surface to
 * be missing a message the other has: they are the same array.
 */
import { useMemo } from "react";
import { useChatSessionStore, type ChatMessageRow } from "../stores/chatSessionStore";
import { useChatStore } from "../stores/chatStore";
import { execConversationMessages } from "../lib/chatConversation.exec";
import { useChatBlocks } from "../stores/chatBlockStore";
import { useAuthStore } from "../stores/authStore";
import type { ChatBlockEntry } from "../lib/chatBlocks";
import { activeAsk, buildTranscriptItems } from "../lib/chatTranscript";
import {
  conversationMessages,
  latestSession,
  newestSettledEntry,
  roundRefsOf,
  scopeToSession,
  type ConversationMessage,
} from "../lib/chatConversation";

/** Stable empty value: a surface reading a session with no lines yet must not
 *  re-render on every store touch. */
const EMPTY_MESSAGES: ConversationMessage[] = [];

/** One execution session's log, as the card draws it. */
export interface ExecConversation {
  messages: ConversationMessage[];
  /** Why the list is empty: still loading, the load failed, or the session
   *  genuinely has nothing to say. */
  phase: "loading" | "error" | "ready";
  /** How much WORK the log holds (`thought` + `tool_call` rows).
   *
   *  An execution session can consist of nothing else: a run that has been
   *  thinking and calling tools for an hour has no plain sentence in it yet, and
   *  a card that draws only speech called that "Nothing here yet" while the
   *  fullscreen was showing the same rows as "Exploring… 31 steps". */
  steps: number;
}

export interface ChatConversation {
  /** The session actually shown: the pick made on this surface, or the newest
   *  run's when nothing was picked (`null` for a group, which is not scoped). */
  session: string | null;
  /** The window, unscoped — a surface may need the whole log (a title, a
   *  dropdown) without showing it. */
  rows: ChatMessageRow[];
  /** The window scoped to `session` — the input to the fold. */
  scopedRows: ChatMessageRow[];
  /** The fold: one item per run block, plus the rows that stand alone. */
  items: ReturnType<typeof buildTranscriptItems>["items"];
  /** The whole fold result, keys included — what the render layer's
   *  virtualisation adapters (`useTranscriptLayout`) are built from, so the rows
   *  are folded exactly once no matter how many surfaces show them. */
  layout: ReturnType<typeof buildTranscriptItems>;
  /** Every round's block read, keyed by ref. */
  entries: Record<string, ChatBlockEntry | undefined>;
  /** The conversation, oldest first. */
  messages: ConversationMessage[];
  /** Every round's block ref, in fold order — the ONE list the block reads are
   *  made from, so no surface can ask for a different set. */
  refs: string[];
  /** The newest round read that is a fact (see `newestSettledEntry`) — what a
   *  surface's status line speaks for. */
  latest: ChatBlockEntry | undefined;
  /** The router's open question, hung at the tail of the run it asks about. */
  askRow: ChatMessageRow | null;
}

/**
 * `picked` is the surface's own session choice, `null` for "the newest one".
 *
 * `scope` is false for a GROUP chat: its log is the conversation (several
 * members answer in it, each in an execution session of its own), so narrowing
 * it to one session shows a single bot's rounds under the group's name.
 */
export function useChatConversation(
  chatSessionId: string | null | undefined,
  picked: string | null = null,
  scope = true,
): ChatConversation {
  const win = useChatSessionStore((s) =>
    chatSessionId ? s.windows[chatSessionId] : undefined,
  );
  const me = useAuthStore((s) => s.account?.user_id ?? null);
  const rows = useMemo(() => (win ? [...win.older, ...win.tail] : []), [win]);

  const session = scope ? (picked ?? latestSession(rows)) : null;
  const scopedRows = useMemo(() => scopeToSession(rows, session), [rows, session]);
  // The ONE fold. Keys exist for the render layer's identity/memo contract; the
  // middleware passes the chat id so two chats' items can never collide.
  const layout = useMemo(
    () =>
      buildTranscriptItems(
        scopedRows,
        (r) => `${chatSessionId}:${r.seq}`,
        (b) => `${chatSessionId}:run:${b.instanceId}|${b.execSessionId}`,
      ),
    [scopedRows, chatSessionId],
  );
  const items = layout.items;
  const roundRefs = useMemo(() => roundRefsOf(items), [items]);
  // The same hook and the same batch cache the fullscreen block reads, so the
  // two surfaces cannot disagree about an answer or an outcome.
  const entries = useChatBlocks(chatSessionId ?? "", roundRefs);
  const messages = useMemo(
    () => conversationMessages(items, entries, { me }),
    [items, entries, me],
  );
  const askRow = useMemo(() => activeAsk(items)?.pendingAsk ?? null, [items]);
  const latest = useMemo(
    () => newestSettledEntry(entries, roundRefs),
    [entries, roundRefs],
  );

  return {
    session,
    rows,
    scopedRows,
    layout,
    items,
    entries,
    messages,
    refs: roundRefs,
    latest,
    askRow,
  };
}

/**
 * The OTHER foreground a pair can have in front: one execution session's log.
 *
 * Same middleware, same return type — the difference is the source, and it is a
 * data-source difference, not a rendering one: an execution session keeps its
 * log in `chatStore` (`ChatPanel`'s model), the Chat tab keeps it in the chat
 * window. A card that switched session by scoping the chat window went blank
 * for exactly this reason. `null` session (or a session with no cache slot yet)
 * yields no lines, and the caller's mount effect calls `openSession`, which is
 * the call that loads them.
 */
export function useExecConversation(
  agentId: string | null | undefined,
  sessionId: string | null | undefined,
): ExecConversation {
  const slot = useChatStore((s) =>
    agentId && sessionId ? s.agentStates[agentId]?.sessionStates[sessionId] : undefined,
  );
  const messages = useMemo(
    () => (slot?.messages?.length ? execConversationMessages(slot.messages) : EMPTY_MESSAGES),
    [slot?.messages],
  );
  // "Nothing to say" and "nothing arrived" are different facts, and a surface
  // that draws no lines for both is a blank nobody can act on: the load of a
  // session that had never been opened can fail once (a Runtime still closed, a
  // 503 in its boot window) and the surface then looked like an empty
  // conversation until a remount happened to retry it.
  const phase: ExecConversation["phase"] = messages.length
    ? "ready"
    : slot?.loadError
      ? "error"
      : slot?.isLoadingSession || !slot
        ? "loading"
        : "ready";
  const steps = useMemo(
    () =>
      (slot?.messages ?? []).filter(
        (m) => m.type === "thought" || m.type === "tool_call",
      ).length,
    [slot?.messages],
  );
  return { messages, phase, steps };
}
