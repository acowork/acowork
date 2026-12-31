import { defineConfig } from "@playwright/test";

/**
 * L3 — the browser-level cases (`e2e/*.spec.ts`).
 *
 * Why a browser at all: these four rows are "the data layer is right, the
 * render layer is wrong" — store timing and real layout, which neither the
 * wire-level smoke suite nor the jsdom component tests can see. The pages under
 * `e2e/` mount the real components and stores; the only fake is the Gateway
 * wire boundary.
 *
 * Not wired into CI yet (see e2e/README.md for the suggested shape).
 */
export default defineConfig({
  testDir: "./e2e",
  testMatch: "*.spec.ts",
  // The suite is 4 independent cases; a worker per file keeps them isolated.
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: 0,
  reporter: [["list"]],
  use: {
    // The L3 page is served by the desktop's own Vite dev server. It is the
    // same origin the tests stub `__gw` on, so no other server is involved.
    baseURL: "http://localhost:5173",
    // `channel: "chrome"` reuses the browser already on the box (and on CI
    // images). Avoids a ~150 MB `playwright install` download for four cases.
    channel: "chrome",
    headless: true,
    viewport: { width: 1280, height: 800 },
    trace: "retain-on-failure",
  },
  webServer: {
    command: "npm run dev",
    url: "http://localhost:5173/e2e/l3.html",
    reuseExistingServer: true,
    timeout: 120_000,
  },
});
