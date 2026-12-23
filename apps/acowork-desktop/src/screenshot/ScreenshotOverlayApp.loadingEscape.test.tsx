// @vitest-environment jsdom
/**
 * The "Capturing…" state must always be escapable.
 *
 * It was not: the dim sheet is an always-on-top window across the whole
 * desktop, and with the frame-ready wake-up lost the only exit was an Escape
 * key the window had no focus to receive — the box sat on a user's screen
 * until the app was restarted. Two escapes are pinned here: a click anywhere
 * on the sheet, and the deadline.
 */
import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ScreenshotOverlayApp } from "./ScreenshotOverlayApp";

const calls: string[] = [];

vi.mock("@tauri-apps/api/core", () => ({
  convertFileSrc: (p: string) => p,
  invoke: async (cmd: string) => {
    calls.push(cmd);
    // No session yet: the same answer an idle warm overlay gets.
    if (cmd === "screenshot_get_frame") throw new Error("No active screenshot session");
    return null;
  },
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: async () => () => {} }));

async function mountLoading() {
  const view = render(<ScreenshotOverlayApp />);
  await act(async () => {});
  return view;
}

beforeEach(() => {
  calls.length = 0;
});

afterEach(() => {
  vi.useRealTimers();
});

it("a click on the dim sheet closes the overlay", async () => {
  await mountLoading();
  const label = screen.getByText("Capturing…");

  fireEvent.click(label.parentElement!);

  expect(calls).toContain("screenshot_cancel");
});

it("a right-click on the dim sheet closes the overlay", async () => {
  await mountLoading();

  fireEvent.contextMenu(screen.getByText("Capturing…").parentElement!);

  expect(calls).toContain("screenshot_cancel");
});

it("an announced shot that never delivers a frame closes itself", async () => {
  vi.useFakeTimers();
  await mountLoading();
  const api = (
    window as unknown as { __acoworkScreenshot: { onFrameReady: () => void } }
  ).__acoworkScreenshot;

  await act(async () => {
    api.onFrameReady();
  });
  expect(calls).not.toContain("screenshot_cancel");

  await act(async () => {
    vi.advanceTimersByTime(10_000);
  });

  expect(calls).toContain("screenshot_cancel");
});
