// L3 case 4 — retry after a model timeout must not break the frame budget.
//
// The assertion is the app's own canary, not a proxy for it: the render-health
// probe (`RENDER_RATE_THRESHOLD = 30`) judges each 1 s window of React commits
// at the root Profiler, and a storm is two consecutive hot windows. The spec
// samples every window across the retry and fails if any of them is hot.
import { expect, test } from "@playwright/test";
import { stubGateway } from "./gateway-stub";

const SESSION = "exec-4";
const THRESHOLD = 30;

type Snapshot = {
  commitsPerSec: number;
  storm: boolean;
  stormWindows: number;
};

test("clicking retry on a timed-out turn keeps the render rate under the threshold", async ({
  page,
}) => {
  await stubGateway(page, [
    {
      method: "GET",
      path: new RegExp(`/sessions/${SESSION}/messages\\?`),
      body: {
        messages: [
          { id: "m1", ts: "2026-01-01T00:00:01Z", role: "user", content: "跑一下测试" },
        ],
        offset: 0,
        limit: 50,
        total: 1,
        grouped: true,
      },
    },
    {
      method: "GET",
      path: new RegExp(`/sessions/${SESSION}/turns\\?`),
      body: {
        turn_total: 1,
        message_total: 1,
        turns: [
          {
            turn_index: 0,
            turn_key: "m1",
            start: 0,
            end: 1,
            message_count: 1,
            complete: true,
          },
        ],
      },
    },
    { method: "POST", path: new RegExp(`/sessions/${SESSION}/retry$`), status: 204 },
    { method: "POST", path: /\/open$/ },
    { method: "GET", path: /\/rounds\?/, body: { rounds: [] } },
    { method: "GET", path: /\/api\/agents\/[^/]+\/sessions\/[^/]+$/ },
  ]);

  await page.addInitScript({ path: "e2e/shim/tauri-globals.js" });
  await page.goto("/e2e/l3.html?case=4");

  const retry = page.getByRole("button", { name: "重试" });
  await expect(retry).toBeVisible({ timeout: 10_000 });

  // Sample every 1 s window the probe publishes, starting after the click.
  await retry.click();

  const rates: number[] = [];
  const deadline = Date.now() + 6_000;
  while (Date.now() < deadline) {
    const snap = await page.evaluate(
      () => (window as unknown as { __renderHealth: () => Snapshot }).__renderHealth(),
    );
    rates.push(snap.commitsPerSec);
    expect(snap.storm, `storm reported at ${snap.commitsPerSec} commits/s`).toBe(false);
    await page.waitForTimeout(250);
  }

  expect(Math.max(...rates), `commit rates seen: ${rates.join(", ")}`).toBeLessThanOrEqual(
    THRESHOLD,
  );

  // The click did the work: `retryTurn` resolved and the banner is gone.
  await expect(retry).toBeHidden();
});
