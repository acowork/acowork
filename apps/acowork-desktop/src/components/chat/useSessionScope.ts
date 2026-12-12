import { useRef, useState, useLayoutEffect, useEffect } from "react";
import type { ModelEntry, PendingAttachedItem } from "../../lib/types";
import { log } from "../../lib/logger";
import {
  clearExecComposerDraft,
  getExecComposerDraft,
  putExecComposerDraft,
} from "../../lib/composerDraftCache";
import { useSkillStore } from "../../stores/skillStore";

// ── Types ────────────────────────────────────────────────────────────

// Re-export the unified `PendingAttachedItem` shape for backwards compat
// at the consumer level. The legacy `PendingFile` / `PendingImage` types
// were removed in ADR-046: a single queue now holds documents, images,
// and workspace refs (all of which become an `AttachedItem` once resolved).
export type { PendingAttachedItem };

/**
 * Per-session mutable ref state. Stores values that need to persist across
 * renders within a session but don't trigger re-renders when written.
 *
 * IMPORTANT: This ref only holds PER-SESSION state.  Per-user-intent UI
 * state (such as scroll-pinned-to-bottom, which survives across session
 * switches and is owned by ChatPanel via its own ref) MUST NOT live here.
 *
 * Composer text / finished attachments / active skill are write-through
 * cached in `composerDraftCache` (and also parked on leave / unmount) so
 * leaving session A and coming back restores document chips (md/pdf/…)
 * and image thumbs, not just the typed text.
 * Ephemeral UI (image-unsupported dialog, todos collapse) still resets.
 */
export interface SessionScope {
  // ── Scroll & Virtual ──
  /** True while the LLM is in its "thinking" prelude (before any text streamed). */
  thinkingWasShowing: boolean;
  /** Previous display count for scroll-on-new-message logic. */
  prevDisplayCount: number;
}

/** Factory: returns a fresh default SessionScope. */
export function createDefaultSessionScope(): SessionScope {
  return {
    thinkingWasShowing: false,
    prevDisplayCount: 0,
  };
}

// ── Hook ─────────────────────────────────────────────────────────────

export interface SessionScopeAPI {
  /** Mutable scope ref — read/write without triggering re-renders. */
  scope: React.MutableRefObject<SessionScope>;

  // ── State (triggers re-render on change) ──
  inputValue: string;
  setInputValue: (v: string) => void;

  pendingAttachedItems: PendingAttachedItem[];
  setPendingAttachedItems: React.Dispatch<React.SetStateAction<PendingAttachedItem[]>>;

  showImageUnsupportedDialog: boolean;
  setShowImageUnsupportedDialog: (v: boolean) => void;

  imageCapableModels: ModelEntry[];
  setImageCapableModels: React.Dispatch<React.SetStateAction<ModelEntry[]>>;

  todosCollapsed: boolean;
  setTodosCollapsed: (v: boolean) => void;

  /** Drop the parked draft for the current session (send succeeded / cleared). */
  clearComposerDraft: () => void;
}

function parkExec(
  sessionId: string,
  text: string,
  attachments: PendingAttachedItem[],
  activeSkill = useSkillStore.getState().activeSkill,
): void {
  putExecComposerDraft(sessionId, {
    text,
    attachments,
    activeSkill,
  });
}

/**
 * Consolidates all per-session refs and state into a single hook.
 *
 * On session change (or unmount), the composer draft is parked under the
 * leaving session id and the entering session's parked draft is restored.
 * Scroll/virtual refs and ephemeral UI still reset so they never leak.
 *
 * Write-through: every text / attachment change also updates the cache
 * immediately, so a remount that races the leave cleanup still finds the
 * finished upload chips (md / pdf / images) that were on screen.
 */
export function useSessionScope(
  currentSessionId: string | null,
  onSessionChange?: () => void,
): SessionScopeAPI {
  const scopeRef = useRef<SessionScope>(createDefaultSessionScope());
  const prevSessionRef = useRef<string | null>(null);
  // Skill-store subscription must park under THIS id. Updated synchronously
  // in the layout effect BEFORE setActiveSkill, so restoring session B
  // (which clears the skill) cannot overwrite session A's already-parked
  // draft via a stale subscription still closed over A.
  const sessionIdRef = useRef<string | null>(currentSessionId);
  // Skip the write-through that would otherwise re-park the LEAVING
  // session's draft under the ENTERING session id for one frame (the
  // render where `currentSessionId` has flipped but state still holds
  // the previous session's text/attachments).
  const skipWriteThroughRef = useRef(false);
  // True while the layout effect is swapping sessions and restoring
  // activeSkill. The skill subscription must not park during that window:
  // draftRef still holds the leaving session's attachments, and a park
  // would smear them onto the entering session's cache key.
  const switchingRef = useRef(false);

  // Seed from the parked draft (same as usePersistedChatComposerDraft).
  // An empty useState + layout restore races React StrictMode: the simulated
  // unmount cleanup would parkExec with still-empty draftRef and wipe a
  // non-empty cache entry (text/attachments dropped, sometimes skill-only).
  const [inputValue, setInputValue] = useState(() =>
    currentSessionId ? (getExecComposerDraft(currentSessionId)?.text ?? "") : "",
  );
  const [pendingAttachedItems, setPendingAttachedItems] = useState<PendingAttachedItem[]>(
    () =>
      currentSessionId
        ? (getExecComposerDraft(currentSessionId)?.attachments ?? [])
        : [],
  );
  const [showImageUnsupportedDialog, setShowImageUnsupportedDialog] = useState(false);
  const [imageCapableModels, setImageCapableModels] = useState<ModelEntry[]>([]);
  // Todos start collapsed: the header row already carries progress + current
  // task, so the list only expands when the user clicks the toggle.
  const [todosCollapsed, setTodosCollapsed] = useState(true);

  // Always-current snapshot for the leave/unmount park path — the layout
  // effect must not close over stale state from an earlier render.
  const draftRef = useRef({
    inputValue,
    pendingAttachedItems,
  });
  draftRef.current = { inputValue, pendingAttachedItems };

  const clearComposerDraft = () => {
    setInputValue("");
    setPendingAttachedItems([]);
    useSkillStore.getState().clearActiveSkill();
    if (currentSessionId) clearExecComposerDraft(currentSessionId);
  };

  // ── Park / restore on session change; park again on unmount ──
  useLayoutEffect(() => {
    const leaving = prevSessionRef.current;
    if (leaving !== currentSessionId) {
      if (leaving) {
        // Capture the skill BEFORE flipping sessionIdRef / clearing it for
        // the entering session — that clear would otherwise race this park.
        const leavingSkill = useSkillStore.getState().activeSkill;
        parkExec(
          leaving,
          draftRef.current.inputValue,
          draftRef.current.pendingAttachedItems,
          leavingSkill,
        );
        log.debug("[useSessionScope] parked composer draft", { leaving });
      }

      prevSessionRef.current = currentSessionId;
      // Point the skill subscription at the new session BEFORE we touch
      // activeSkill, or the clear below parks into the leaving id.
      sessionIdRef.current = currentSessionId;
      skipWriteThroughRef.current = true;

      const parked = currentSessionId
        ? getExecComposerDraft(currentSessionId)
        : undefined;
      setInputValue(parked?.text ?? "");
      setPendingAttachedItems(parked?.attachments ?? []);
      switchingRef.current = true;
      useSkillStore.getState().setActiveSkill(parked?.activeSkill ?? null);
      switchingRef.current = false;

      // Ephemeral UI always resets across sessions.
      scopeRef.current = createDefaultSessionScope();
      setShowImageUnsupportedDialog(false);
      setImageCapableModels([]);
      setTodosCollapsed(true);
      onSessionChange?.();
    } else {
      sessionIdRef.current = currentSessionId;
    }

    const id = currentSessionId;
    return () => {
      if (!id) return;
      parkExec(
        id,
        draftRef.current.inputValue,
        draftRef.current.pendingAttachedItems,
      );
    };
  }, [currentSessionId, onSessionChange]);

  // Write-through: keep the cache equal to what is on screen so a remount
  // that beats the leave cleanup still restores finished document chips.
  useEffect(() => {
    if (!currentSessionId) return;
    if (skipWriteThroughRef.current) {
      skipWriteThroughRef.current = false;
      return;
    }
    parkExec(currentSessionId, inputValue, pendingAttachedItems);
  }, [currentSessionId, inputValue, pendingAttachedItems]);

  // Skill chip lives in skillStore; mirror it into the parked draft too.
  // sessionIdRef (not a closed-over id) is the target — see layout effect.
  useEffect(() => {
    return useSkillStore.subscribe((s, prev) => {
      if (s.activeSkill === prev.activeSkill) return;
      if (switchingRef.current) return;
      const id = sessionIdRef.current;
      if (!id) return;
      parkExec(
        id,
        draftRef.current.inputValue,
        draftRef.current.pendingAttachedItems,
        s.activeSkill,
      );
    });
  }, []);

  return {
    scope: scopeRef,
    inputValue,
    setInputValue,
    pendingAttachedItems,
    setPendingAttachedItems,
    showImageUnsupportedDialog,
    setShowImageUnsupportedDialog,
    imageCapableModels,
    setImageCapableModels,
    todosCollapsed,
    setTodosCollapsed,
    clearComposerDraft,
  };
}
