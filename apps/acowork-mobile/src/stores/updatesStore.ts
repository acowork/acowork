/**
 * One update verdict for the whole shell.
 *
 * Two surfaces show "an upgrade is waiting" — the settings tab's red dot and
 * the 关于 row — and they read this store rather than fetching GitHub each.
 * Two copies of the check would let the dot and the panel disagree about
 * whether this build is behind, which is the one thing a dot must never do.
 *
 * Same shape as the Desktop store (`apps/acowork-desktop/src/stores/updatesStore.ts`),
 * minus the machine rows: Desktop also reports the Gateway and every Node
 * Agent, which a phone has no way to upgrade. The shell is the only unit here.
 */

import { create } from 'zustand'
import { appVersion, checkMobileUpdate, type MobileUpdate } from '../lib/updatesApi'

/**
 * How long a verdict is reused before the next check goes out. The question is
 * about published releases; a phone that comes back to the foreground every
 * minute must not ask GitHub every minute.
 */
const REFRESH_MS = 6 * 60 * 60 * 1000

interface UpdatesState {
  /** This shell's version; null = not read yet, or no Tauri host. */
  version: string | null
  /** A newer APK is published; null = current, unknown, or not checked. */
  update: MobileUpdate | null
  checking: boolean
  /** The last check failed (offline, GitHub unreachable) — never "up to date". */
  failed: boolean
  /** When the last check went out (ms) — the reuse gate above. */
  checkedAt: number
  /** Advisory throughout: never throws, never blocks the UI. */
  refresh: (force?: boolean) => Promise<void>
}

export const useUpdatesStore = create<UpdatesState>((set, get) => ({
  version: null,
  update: null,
  checking: false,
  failed: false,
  checkedAt: 0,
  async refresh(force = false) {
    const s = get()
    if (s.checking) return
    if (!force && Date.now() - s.checkedAt < REFRESH_MS) return
    // Stamped before the await: two surfaces mounting in the same frame ask
    // once, not twice.
    set({ checking: true, checkedAt: Date.now(), failed: false })
    const version = s.version ?? (await appVersion())
    // No Tauri host (browser dev, vitest): nothing to compare, so nothing is
    // claimed — the row shows the version as unknown instead.
    if (!version) {
      set({ version: null, checking: false })
      return
    }
    try {
      set({ version, update: await checkMobileUpdate(version), checking: false })
    } catch {
      set({ version, failed: true, checking: false })
    }
  },
}))
