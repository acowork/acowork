/**
 * Locate-and-flash for the chat-session surfaces (AgentChatView /
 * GroupChatPanel), mirroring the execution view's `pendingLocate` interaction
 * (ADR-097 / ADR-081 §4.2). `chatSessionStore.jumpToMessage` fetches a window
 * around a search hit and stamps `pendingLocateSeq`; this hook scrolls that row
 * into view, flashes it, and clears the stamp after the fade.
 *
 * One placement mechanism, and only one: the virtualized list handle. Off-
 * viewport rows are not in the DOM (AGENTS.md — a transcript row is never
 * located by a DOM selector), so a `[data-seq]` query could only ever find rows
 * that are already visible. `scrollToSeq` returns false ONLY when the seq is
 * absent from the loaded window; a late scroll-element attach is armed inside
 * the list and still reports true, so this hook must not re-try it.
 */
import { useEffect, useRef, useState } from "react";

/** How long the located row stays highlighted before fading. */
const LOCATE_FADE_MS = 5000;

export function useLocateMessage(
  /** The `seq` to locate, from the window's `pendingLocateSeq`. */
  pendingLocateSeq: number | null,
  /** Clear the stamp once located (or when the row is genuinely absent). */
  clearLocate: () => void,
  /** Center-scroll the row by seq through the list handle. Return false only
   *  when the seq is not in the loaded window; the handle keeps re-centring
   *  across the commits that follow a window replacement. */
  scrollToSeq: (seq: number) => boolean,
  /** Fired when the locate scroll is issued. A locate parks the reader
   *  mid-history ON PURPOSE — the surface must take them out of the
   *  follow-to-bottom here. The follow rule's scroll-event unpin is
   *  direction-guarded (a virtualized pane's stale event must not fake
   *  intent), so a downward jump would otherwise keep the follow alive and
   *  the persistent anchor would ride the next commit straight back to the
   *  tail, losing the locate. */
  onLocate?: () => void,
): number | null {
  const [highlightSeq, setHighlightSeq] = useState<number | null>(null);
  const timerRef = useRef<number | null>(null);

  useEffect(() => {
    if (pendingLocateSeq == null) return;

    if (!scrollToSeq(pendingLocateSeq)) {
      // `jumpToMessage` only stamps a row it just fetched into the window, so
      // a miss here means the window moved on under the stamp. Drop it rather
      // than strand a pending highlight.
      clearLocate();
      return;
    }

    setHighlightSeq(pendingLocateSeq);
    onLocate?.();

    if (timerRef.current) window.clearTimeout(timerRef.current);
    timerRef.current = window.setTimeout(() => {
      setHighlightSeq(null);
      clearLocate();
    }, LOCATE_FADE_MS);
    return () => {
      if (timerRef.current) window.clearTimeout(timerRef.current);
    };
    // Intentionally keyed only on the stamp: the handle is read fresh per
    // jump, and re-running on every render would re-fire the scroll.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pendingLocateSeq]);

  return highlightSeq;
}