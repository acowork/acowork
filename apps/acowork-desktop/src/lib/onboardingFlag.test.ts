/**
 * The first-run flag is a marker file beside the executable, not
 * `localStorage` — the WebView2 data directory survives an uninstall, which is
 * how a reinstall silently skipped the wizard. These cover the three paths
 * that matter: the marker itself, the one-time migration off the old key, and
 * the browser/jsdom degradation.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";

const invoke = vi.fn();
let tauri = true;

vi.mock("@tauri-apps/api/core", () => ({
  isTauri: () => tauri,
  invoke: (...args: unknown[]) => invoke(...args),
}));
vi.mock("../lib/logger", () => ({
  log: { debug: () => {}, info: () => {}, warn: () => {}, error: () => {} },
}));

import {
  clearOnboardingCompleted,
  isOnboardingCompleted,
  markOnboardingCompleted,
} from "./onboardingFlag";

const LEGACY_KEY = "acowork_onboarding";

beforeEach(() => {
  localStorage.clear();
  invoke.mockReset();
  tauri = true;
});

describe("onboardingFlag", () => {
  it("reads the marker file", async () => {
    invoke.mockResolvedValueOnce(true);
    await expect(isOnboardingCompleted()).resolves.toBe(true);
    expect(invoke).toHaveBeenCalledWith("onboarding_completed");

    invoke.mockResolvedValueOnce(false);
    await expect(isOnboardingCompleted()).resolves.toBe(false);
  });

  it("migrates the legacy localStorage flag once and drops the key", async () => {
    localStorage.setItem(LEGACY_KEY, "completed");
    invoke.mockResolvedValueOnce(false); // no marker yet
    invoke.mockResolvedValueOnce(undefined); // the migration write

    await expect(isOnboardingCompleted()).resolves.toBe(true);
    expect(invoke).toHaveBeenLastCalledWith("set_onboarding_completed", { completed: true });
    expect(localStorage.getItem(LEGACY_KEY)).toBeNull();
  });

  it("falls back to storage when the marker cannot be read or written", async () => {
    invoke.mockRejectedValueOnce(new Error("EACCES")); // a per-machine install
    await expect(isOnboardingCompleted()).resolves.toBe(false);

    invoke.mockRejectedValueOnce(new Error("EACCES"));
    await markOnboardingCompleted();
    expect(localStorage.getItem(LEGACY_KEY)).toBe("completed");
    await expect(isOnboardingCompleted()).resolves.toBe(true);
  });

  it("clears both the marker and the legacy key", async () => {
    localStorage.setItem(LEGACY_KEY, "completed");
    invoke.mockResolvedValueOnce(undefined);
    await clearOnboardingCompleted();
    expect(invoke).toHaveBeenCalledWith("set_onboarding_completed", { completed: false });
    expect(localStorage.getItem(LEGACY_KEY)).toBeNull();
  });

  it("uses localStorage outside Tauri (browser dev, jsdom)", async () => {
    tauri = false;
    await expect(isOnboardingCompleted()).resolves.toBe(false);
    await markOnboardingCompleted();
    await expect(isOnboardingCompleted()).resolves.toBe(true);
    expect(invoke).not.toHaveBeenCalled();
  });
});
