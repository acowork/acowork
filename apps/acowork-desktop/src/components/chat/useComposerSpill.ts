/**
 * The composer-side half of the oversize-text spill: the send gate and the
 * confirmation. The rule (threshold, file name, pointer line) lives in
 * [composerTextSpill](../../lib/composerTextSpill.ts), the write and the
 * reference in [composerSpillSend](../../lib/composerSpillSend.ts); this hook is
 * what the two send handlers have in common, so neither of them owns it.
 *
 * **Why a hook and not two inline calls.** The spill is the FIRST suspension
 * point on a send path that used to be synchronous, and that is a new hazard on
 * both surfaces: a second Enter inside the awaited window finds an empty
 * composer and a gate that has already opened (a Chat composer counts a pending
 * reference as content, an execution composer that is being refactored might
 * start to as well), and the same turn is delivered twice. `inFlight` closes
 * that window once, for both surfaces, instead of once per component where the
 * next reader of `hasDraft` could quietly reopen it. It also keeps the two
 * surfaces from drifting in what they tell the human: one toast, same wording.
 */

import { useCallback, useRef } from "react";
import {
  composerSpillWorkspaceId,
  spillComposerTextIfOversize,
  type ComposerSpillOutcome,
} from "../../lib/composerSpillSend";
import type { AddToChatTarget } from "../../lib/addToChat";

/** `null` means "a spill is already in flight" — the caller must NOT send. */
export type ComposerSpillFn = (
  text: string,
  target: AddToChatTarget | null,
  chatDraftWorkspace?: string | null,
) => Promise<ComposerSpillOutcome | null>;

/**
 * @param agentId        whose workspace the file lands in
 * @param notify         how this surface shows an informational line
 * @param chatDraftWorkspace the Chat session's own workspace pick, when the
 *                       caller is the Chat surface (the execution surface has
 *                       no draft: it works in its session's workspace)
 */
export function useComposerSpill(
  agentId: string,
  notify: (message: string) => void,
): ComposerSpillFn {
  const inFlight = useRef(false);
  return useCallback<ComposerSpillFn>(
    async (text, target, chatDraftWorkspace) => {
      // One spill at a time — see the header. A second send while the first is
      // still writing gets `null` and gives up; the first one carries the words.
      if (inFlight.current) return null;
      inFlight.current = true;
      try {
        const outcome = await spillComposerTextIfOversize({
          agentId,
          workspaceId: composerSpillWorkspaceId(agentId, chatDraftWorkspace ?? null),
          target,
          text,
        });
        if (outcome.toast) notify(outcome.toast);
        return outcome;
      } finally {
        // Released before the caller sends: from here the send is synchronous
        // as far as this gate is concerned, and the surface's own composer lock
        // (`composerLocked` / `sending`) owns the rest of the turn.
        inFlight.current = false;
      }
    },
    [agentId, notify],
  );
}