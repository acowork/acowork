// SPDX-License-Identifier: Apache-2.0
// Copyright the ACowork project contributors.
//
// Desktop screenshot entry + handoff (design doc 38).
//
// Both the global hotkey (Rust) and the Composer "+" menu call into the same
// Rust command `screenshot_start`. After the overlay confirms, Rust writes the
// clipboard and emits `desktop://screenshot-ready` with a temp PNG path; this
// module turns that path into a File and hands it to
// `attachImageToChatComposer`.

import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { showToast } from "../components/common/ToastProvider";
import { attachImageToChatComposer } from "./chatComposerBridge";
import { SCREENSHOT_HOTKEY_HINT } from "../screenshot/types";

export { SCREENSHOT_HOTKEY_HINT };

/** Invoke the Rust capture + overlay. Safe to call from any composer surface. */
export async function startScreenshot(): Promise<void> {
  try {
    await invoke("screenshot_start");
  } catch (err) {
    const message =
      err instanceof Error
        ? err.message
        : typeof err === "string"
          ? err
          : "Screenshot failed";
    console.error("[screenshot] start failed:", err);
    showToast({ type: "error", message });
    throw err;
  }
}

interface ScreenshotReadyPayload {
  path?: string;
}

/**
 * Install the main-webview listener once at boot. Idempotent across StrictMode
 * remounts via a module-level guard.
 */
let installed = false;

export function installScreenshotReadyListener(): void {
  if (installed) return;
  installed = true;

  void listen<ScreenshotReadyPayload>("desktop://screenshot-ready", (event) => {
    const path = event.payload?.path;
    if (!path) return;
    void handoffPath(path);
  }).catch((err) => {
    installed = false;
    console.warn("[screenshot] failed to subscribe desktop://screenshot-ready", err);
  });
}

async function handoffPath(path: string): Promise<void> {
  try {
    const resp = await fetch(convertFileSrc(path));
    if (!resp.ok) {
      throw new Error(`Failed to read screenshot temp (${resp.status})`);
    }
    const blob = await resp.blob();
    const file = new File([blob], `screenshot-${Date.now()}.png`, {
      type: "image/png",
    });
    attachImageToChatComposer(file);
  } catch (err) {
    console.warn("[screenshot] handoff to composer failed:", err);
  } finally {
    // Best-effort: only deletes paths under temp named acowork-shot-*.
    void invoke("screenshot_cleanup_temp", { path }).catch(() => undefined);
  }
}
