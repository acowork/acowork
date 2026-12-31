// The one fake an L3 case is allowed: the Gateway wire boundary.
//
// `e2e/scenarios/mount.tsx` points the stores at `<origin>/__gw`, and this
// fulfils those requests from Playwright — same origin (no CORS, no port to
// isolate from a real Gateway, no request ever reaching the dev server). Stores,
// components and React are the real thing.
import type { Page } from "@playwright/test";

export const GW_PREFIX = "/__gw";

export type WireRoute = {
  method: string;
  /** Regex tested against the path after `/__gw`, query string included. */
  path: RegExp;
  status?: number;
  body?: unknown;
};

/**
 * Install the stub. Returns the log of every request it answered — a spec that
 * asserts on behaviour, not on traffic, can still print it when it fails.
 */
export async function stubGateway(page: Page, routes: WireRoute[]): Promise<string[]> {
  const seen: string[] = [];
  await page.route(`**${GW_PREFIX}/**`, async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname.slice(GW_PREFIX.length) + url.search;
    const method = req.method();
    seen.push(`${method} ${path}`);
    const hit = routes.find((r) => r.method === method && r.path.test(path));
    await route.fulfill({
      status: hit?.status ?? 200,
      contentType: "application/json",
      body: JSON.stringify(hit?.body ?? {}),
    });
  });
  return seen;
}
