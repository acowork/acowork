/**
 * Whether the first-run wizard has been completed on this machine.
 *
 * The flag used to live in `localStorage["acowork_onboarding"]`, which is the
 * WebView2 data directory: the uninstaller does not remove it, so a reinstall
 * silently skipped onboarding. The Gateway data dir (`~/.acowork`) is not an
 * option either — it must survive an uninstall by design. What does get
 * removed is the installation itself, so the marker is a file next to the
 * executable (see `src-tauri/src/commands/settings.rs`).
 *
 * Two degradations, both deliberate:
 *  - no Tauri (browser dev / jsdom tests) → `localStorage`, i.e. the old
 *    behaviour;
 *  - an install dir the user cannot write (per-machine `Program Files`) →
 *    `localStorage` again, so the wizard does not reappear on every launch.
 *
 * A value already in `localStorage` from the pre-marker build is migrated on
 * first read, so upgrading does not replay the wizard for existing installs.
 */
import { invoke, isTauri } from "@tauri-apps/api/core";
import { log } from "./logger";

const LEGACY_KEY = "acowork_onboarding";

/** Completed on this installation? Resolves `false` when unsure. */
export async function isOnboardingCompleted(): Promise<boolean> {
  if (!isTauri()) return localStorage.getItem(LEGACY_KEY) === "completed";
  try {
    if (await invoke<boolean>("onboarding_completed")) return true;
    // One-time migration from the pre-marker build.
    if (localStorage.getItem(LEGACY_KEY) === "completed") {
      await markOnboardingCompleted();
      return true;
    }
  } catch (err) {
    log.warn("[onboarding] marker unreadable, falling back to storage:", err);
    return localStorage.getItem(LEGACY_KEY) === "completed";
  }
  return false;
}

/**
 * Record completion. Never throws: the wizard is finished either way, and a
 * failed write is reported by the next launch showing it again.
 */
export async function markOnboardingCompleted(): Promise<void> {
  if (!isTauri()) {
    localStorage.setItem(LEGACY_KEY, "completed");
    return;
  }
  try {
    await invoke("set_onboarding_completed", { completed: true });
    localStorage.removeItem(LEGACY_KEY);
  } catch (err) {
    log.warn("[onboarding] could not write the marker, using storage:", err);
    localStorage.setItem(LEGACY_KEY, "completed");
  }
}

/** Clear completion (`Settings → reset onboarding`). */
export async function clearOnboardingCompleted(): Promise<void> {
  localStorage.removeItem(LEGACY_KEY);
  if (!isTauri()) return;
  try {
    await invoke("set_onboarding_completed", { completed: false });
  } catch (err) {
    log.warn("[onboarding] could not clear the marker:", err);
  }
}
