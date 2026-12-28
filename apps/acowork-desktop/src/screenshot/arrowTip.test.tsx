// @vitest-environment jsdom
/**
 * An arrow's point has to read as a triangle: the shaft stops inside the head.
 * Stroked all the way to the tip, its round cap sticks a half-stroke past the
 * apex and rounds the point off — reported as "箭头部分不是三角形不尖锐".
 */
import { act, fireEvent, render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { ScreenshotOverlayApp } from "./ScreenshotOverlayApp";
import { STROKE_PRESETS } from "./types";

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
  // jsdom implements no pointer capture, and the drag tool calls it on down.
  HTMLElement.prototype.setPointerCapture = () => {};

  const view = render(<ScreenshotOverlayApp />);
  await act(async () => {
    (window as unknown as { __acoworkScreenshot: { onFrameReady: () => void } })
      .__acoworkScreenshot.onFrameReady();
  });
  return { root: screen.getByRole("toolbar").parentElement! };
}

it("stops the shaft short of the arrow's tip so the point stays sharp", async () => {
  const { root } = await mountOverlay();
  fireEvent.click(screen.getByTitle("arrow"));
  fireEvent.pointerDown(root, { button: 0, clientX: 100, clientY: 100 });
  fireEvent.pointerUp(root, { button: 0, clientX: 200, clientY: 100 });

  const polygon = document.querySelector("polygon")!;
  const line = polygon.parentElement!.querySelector("line")!;
  const tipX = Number(polygon.getAttribute("points")!.split(" ")[0]!.split(",")[0]);
  const stroke = STROKE_PRESETS[1];

  expect(tipX).toBeCloseTo(200);
  // A round cap reaches stroke/2 past the line's end, so the end must sit at
  // least that far behind the apex — and still inside the head.
  expect(Number(line.getAttribute("x2"))).toBeLessThanOrEqual(tipX - stroke / 2);
});
