/**
 * Chat / group composer text + attachment chips that survive leaving the
 * session. Backed by `composerDraftCache` so a remount (AgentPage key,
 * MiddleChatPane group key) restores what was typed — including finished
 * uploads (md / pdf / images), not only the textarea.
 *
 * Write-through on every change: park-on-unmount alone raced remounts and
 * dropped document chips after a bot / session switch.
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import {
  clearChatComposerDraft,
  getChatComposerDraft,
  putChatComposerDraft,
} from "../lib/composerDraftCache";
import type { ChatAttachmentMeta } from "../stores/chatSessionStore";

export function usePersistedChatComposerDraft(sessionId: string | null) {
  const [text, setText] = useState(() =>
    sessionId ? (getChatComposerDraft(sessionId)?.text ?? "") : "",
  );
  const [attachments, setAttachments] = useState<ChatAttachmentMeta[]>(() =>
    sessionId ? (getChatComposerDraft(sessionId)?.attachments ?? []) : [],
  );

  const draftRef = useRef({ text, attachments });
  draftRef.current = { text, attachments };
  const sessionRef = useRef(sessionId);
  sessionRef.current = sessionId;
  // Same one-frame guard as useSessionScope: the render where sessionId
  // flips still holds the previous session's draft in React state.
  const skipWriteThroughRef = useRef(false);

  useLayoutEffect(() => {
    if (!sessionId) {
      setText("");
      setAttachments([]);
      return;
    }
    const parked = getChatComposerDraft(sessionId);
    skipWriteThroughRef.current = true;
    setText(parked?.text ?? "");
    setAttachments(parked?.attachments ?? []);
    return () => {
      putChatComposerDraft(sessionId, {
        text: draftRef.current.text,
        attachments: draftRef.current.attachments,
      });
    };
  }, [sessionId]);

  useEffect(() => {
    if (!sessionId) return;
    if (skipWriteThroughRef.current) {
      skipWriteThroughRef.current = false;
      return;
    }
    putChatComposerDraft(sessionId, { text, attachments });
  }, [sessionId, text, attachments]);

  const clearDraft = useCallback(() => {
    setText("");
    setAttachments([]);
    const id = sessionRef.current;
    if (id) clearChatComposerDraft(id);
  }, []);

  /** Re-park after a failed send refunded the UI. */
  const parkDraft = useCallback(
    (next: { text: string; attachments: ChatAttachmentMeta[] }) => {
      setText(next.text);
      setAttachments(next.attachments);
      const id = sessionRef.current;
      if (id) putChatComposerDraft(id, next);
    },
    [],
  );

  return {
    text,
    setText,
    attachments,
    setAttachments,
    clearDraft,
    parkDraft,
  };
}
