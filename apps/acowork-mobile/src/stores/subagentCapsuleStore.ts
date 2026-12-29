/**
 * Worker sub-sessions seen from an execution transcript (ADR-135 §9 / D12,
 * mobile's lean twin of Desktop's `subagentCapsuleStore`).
 *
 * Deliberately smaller than Desktop's: no capsule strip, no active-foreground
 * concept, no pin bookkeeping. Mobile reaches a child session two ways — the
 * delegation bubble in the transcript, and the session switcher's `子会话`
 * section — and both read the same list, so this store only remembers WHICH
 * child sessions a parent produced.
 *
 * The child's live status is NOT kept here: `agentStore.sessionStatuses`
 * already carries the fleet `…/sessions/+/state` fact for every session the
 * Runtime publishes, and a second copy is a second thing that can drift.
 */

import { create } from 'zustand'

export interface SubagentSessionRef {
  /** The subagent definition's addressing name (ADR-135 §addressing). */
  name: string
  /** The child session the `intent_send` receipt names. */
  sessionId: string
  /** The worker's reply so far, as the sync tool result carried it. */
  summary: string
}

/** The child session the read-only page is showing (a nav target, not a
 *  foreground tab: mobile pushes a whole screen and pops back). */
export interface SubagentViewTarget extends SubagentSessionRef {
  agentId: string
}

interface SubagentCapsuleStore {
  /** Parent execution session id → the children it delegated to, in the order
   *  they first appeared. */
  byParent: Record<string, SubagentSessionRef[]>
  view: SubagentViewTarget | null
  /** Record one child session (idempotent: a re-read of the same turn replaces
   *  the entry instead of adding a second row). */
  note: (parentSessionId: string, ref: SubagentSessionRef) => void
  openView: (target: SubagentViewTarget) => void
  clearParent: (parentSessionId: string) => void
}

/** Stable empty for zustand selectors — never `?? []` in a selector body. */
export const NO_SUBAGENTS: SubagentSessionRef[] = []

export const useSubagentCapsuleStore = create<SubagentCapsuleStore>((set) => ({
  byParent: {},
  view: null,

  note: (parentSessionId, ref) => {
    if (!parentSessionId || !ref.sessionId) return
    set((s) => {
      const list = s.byParent[parentSessionId] ?? NO_SUBAGENTS
      const existing = list.find((c) => c.sessionId === ref.sessionId)
      if (existing) {
        if (existing.name === ref.name && existing.summary === ref.summary) return s
        return {
          byParent: {
            ...s.byParent,
            [parentSessionId]: list.map((c) =>
              c.sessionId === ref.sessionId ? { ...c, ...ref } : c,
            ),
          },
        }
      }
      return {
        byParent: { ...s.byParent, [parentSessionId]: [...list, ref] },
      }
    })
  },

  openView: (target) => set({ view: target }),

  clearParent: (parentSessionId) =>
    set((s) => {
      if (!(parentSessionId in s.byParent)) return s
      const next = { ...s.byParent }
      delete next[parentSessionId]
      return { byParent: next }
    }),
}))
