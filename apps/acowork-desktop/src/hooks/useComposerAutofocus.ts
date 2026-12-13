/**
 * Focus the chat composer when its surface becomes the one the human is
 * looking at — switch bot, switch session, create / start session, open a
 * group. Without this, every navigation lands on a transcript whose caret
 * is nowhere, and the next keystroke is lost until a mouse click.
 *
 * `sessionKey` is the identity of the open conversation (agent+session,
 * chat session id, or group id). Changing it means a different conversation
 * is on screen; null/empty skips focus (spinner / empty states that have
 * no textarea yet).
 *
 * Skips when an `aria-modal` dialog already owns the focus — autofocus must
 * not yank the caret out of a Confirm / Permission / History dialog that
 * opened over the pane.
 */
import { useEffect, type RefObject } from "react";

function modalOwnsFocus(): boolean {
  return document.querySelector('[aria-modal="true"]') != null;
}

export function useComposerAutofocus(
  textareaRef: RefObject<HTMLTextAreaElement | null>,
  sessionKey: string | null | undefined,
): void {
  useEffect(() => {
    if (!sessionKey) return;
    if (modalOwnsFocus()) return;
    const id = requestAnimationFrame(() => {
      if (modalOwnsFocus()) return;
      textareaRef.current?.focus();
    });
    return () => cancelAnimationFrame(id);
  }, [sessionKey, textareaRef]);
}
