// L3 case 3 — a `#L120` markdown link lands on line 120 on the FIRST click.
//
// The marker only exists inside Monaco's viewport if the reveal actually ran:
// the file is 300 lines and the panel is 320 px tall, so a first open that
// dropped the queued navigation shows line 1 and the marker is nowhere in the
// DOM. That is the whole assertion — no editor internals are read.
import { expect, test } from "@playwright/test";
import { stubGateway } from "./gateway-stub";

const TARGET_LINE = 120;
const MARKER = "MARKER_LINE_120";
const LINES = 300;

function source(): string {
  return Array.from({ length: LINES }, (_, i) =>
    i + 1 === TARGET_LINE ? `export const marker = "${MARKER}";` : `const line${i + 1} = ${i + 1};`,
  ).join("\n");
}

test("clicking a line-anchored file link opens the editor at that line", async ({ page }) => {
  const file = source();
  const fileBody = {
    content: file,
    size: file.length,
    mimeType: "text/typescript",
    path: "src/app.ts",
    isFile: true,
    isDir: false,
    modified: "2026-01-01T00:00:00Z",
  };
  await stubGateway(page, [
    { method: "HEAD", path: /^\/api\/agents\/[^/]+\/workspaces\/file\?/, status: 200 },
    { method: "GET", path: /^\/api\/agents\/[^/]+\/workspaces\/file\?/, body: fileBody },
  ]);

  await page.addInitScript({ path: "e2e/shim/tauri-globals.js" });
  await page.goto("/e2e/l3.html?case=3");

  const link = page.locator("#transcript a");
  await expect(link).toBeVisible();
  // Before the click there is no editor, and the marker is nowhere on screen.
  await expect(page.getByText(MARKER)).toHaveCount(0);

  await link.click();

  await expect(page.locator(".monaco-editor")).toBeVisible({ timeout: 30_000 });
  // The jump landed: Monaco only paints the lines in view, so the marker
  // showing up IS the reveal.
  await expect(page.getByText(MARKER)).toBeVisible({ timeout: 15_000 });
});
