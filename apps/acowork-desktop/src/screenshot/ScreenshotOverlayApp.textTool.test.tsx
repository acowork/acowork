// @vitest-environment jsdom
/**
 * The text annotation tool, end to end on the DOM: pick `A`, click the capture,
 * type, Enter — and the words land in the SVG as a `<text>`.
 *
 * It exists because this path was reported dead ("no input box, cannot type")
 * while every layer looked wired: the editor must appear on RELEASE (a
 * press-time mount races the mousedown focus default) and must be focused by an
 * explicit next-frame `focus()`, which jsdom cannot verify — but the mount
 * point and the commit can be pinned here.
 */
import { act, fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { ScreenshotOverlayApp } from "./ScreenshotOverlayApp";

vi.mock("@tauri-apps/api/core", () => ({
  convertFileSrc: (p: string) => p,
  invoke: async (cmd: string) => {
    if (cmd === "screenshot_get_frame") {
      return { monitors: [{ path: "m1.png" }], width: 800, height: 600, accentColor: null };
    }
    return null;
  },
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: async () => () => {} }));

async function mountOverlay() {
  // jsdom has no image decoding, object URLs or PointerEvent.
  vi.stubGlobal("fetch", async () => ({ ok: true, blob: async () => new Blob() }));
  vi.stubGlobal("URL", Object.assign(URL, { createObjectURL: () => "blob:x" }));
  class FakeImage {
    src = "";
    decoding = "";
    async decode() {}
  }
  vi.stubGlobal("Image", FakeImage as unknown as typeof Image);
  vi.stubGlobal("PointerEvent", class extends MouseEvent {});

  const view = render(<ScreenshotOverlayApp />);
  // Rust evals this once the capture lands; nothing loads on mount.
  await act(async () => {
    (window as unknown as { __acoworkScreenshot: { onFrameReady: () => void } })
      .__acoworkScreenshot.onFrameReady();
  });
  return { root: screen.getByRole("toolbar").parentElement! };
}

beforeEach(() => {
  vi.restoreAllMocks();
});

it("a click with the text tool opens an editor that commits on Enter", async () => {
  const { root } = await mountOverlay();
  fireEvent.click(screen.getByTitle("text"));

  // Press alone must NOT open it (that mount is what blurred shut).
  fireEvent.pointerDown(root, { button: 0, clientX: 100, clientY: 120 });
  expect(document.querySelector("input")).toBeNull();

  fireEvent.pointerUp(root, { button: 0, clientX: 100, clientY: 120 });
  const input = document.querySelector("input")!;
  expect(input).not.toBeNull();

  fireEvent.change(input, { target: { value: "hello" } });
  fireEvent.keyDown(input, { key: "Enter" });
  expect(document.querySelector("text")?.textContent).toBe("hello");
  expect(document.querySelector("input")).toBeNull();
});

it("Escape drops the editor without annotating", async () => {
  const { root } = await mountOverlay();
  fireEvent.click(screen.getByTitle("text"));
  fireEvent.pointerDown(root, { button: 0, clientX: 10, clientY: 10 });
  fireEvent.pointerUp(root, { button: 0, clientX: 10, clientY: 10 });
  const input = document.querySelector("input")!;
  fireEvent.change(input, { target: { value: "nope" } });
  fireEvent.keyDown(input, { key: "Escape" });
  expect(document.querySelector("text")).toBeNull();
  expect(document.querySelector("input")).toBeNull();
});
