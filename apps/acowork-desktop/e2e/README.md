# L3 — browser-level UI cases

The four rows of `docs/plan/zh/e2e-scenario-matrix.md` that are "the data layer
is right, the render layer is wrong, and neither the wire smoke suite nor a
jsdom component test can see it": store timing and real layout.

## How the desktop runs in a browser

Three pieces, none of them a change to production code:

1. **The app's own Vite dev server** serves a test entry page
   (`e2e/l3.html` → `e2e/main.tsx`). It is not one of the `vite build` inputs, so
   it never ships.
2. **`e2e/shim/tauri-globals.js`** is injected by Playwright before any app
   script. Outside a Tauri webview `window.__TAURI_INTERNALS__` does not exist
   and the stores' module-scope `invoke` would throw; this is the same minimal
   stub `src/test/setup.ts` gives Vitest.
3. **`e2e/gateway-stub.ts`** answers `**/__gw/**` through Playwright request
   interception. `scenarios/mount.tsx` sets the settings store's `gatewayUrl` to
   `<origin>/__gw`, so the wire is same-origin (no CORS, no port to isolate from
   a live Gateway) and the dev server never sees it.

Everything else is real: the stores, the components, React and Chrome's layout.
A scenario **seeds stores and stubs HTTP, and never mocks the module under
test** — mocking the module is exactly what would delete the behaviour the case
exists to check.

## Run

```bash
cd apps/acowork-desktop
npm run test:e2e                 # all four
npx playwright test case1        # one case (they are independent)
npx playwright test --headed     # watch it
```

Prerequisites:

- port **5173** free (or already running the dev server — Playwright reuses it:
  `reuseExistingServer`);
- Chrome on the box. `playwright.config.ts` sets `channel: "chrome"` on purpose:
  four cases do not justify a ~150 MB `npx playwright install`, and CI images
  already ship Chrome. Drop the line and run `npx playwright install chromium`
  if you would rather have the bundled build.

A single case is ~2–10 s.

## Add a case

1. `scenarios/caseN-<slug>.tsx` exports `run()`, which seeds the stores, then
   calls `mount(<the real component/>)`.
2. Register it in `main.tsx`'s map (`?case=N`).
3. `caseN-<slug>.spec.ts` installs `addInitScript` + `stubGateway`, goes to
   `/e2e/l3.html?case=N`, and asserts on the DOM.

## CI (not wired yet — decided next round)

Suggested shape, given the numbers above:

- **Nightly only, in its own job** (Desktop job already installs npm deps; this
  needs Chrome, which `ubuntu-latest` has). Wall time ~15 s including Vite boot,
  so it is not a PR tax.
- **PR by label** (`e2e-l3`), same shape the smoke suite already uses: these
  four are timing-sensitive by nature, and a red PR on a flaky layout sample
  costs more than the coverage returns. Keep `retries: 0` — a flake here is a
  real signal about a store race.
- Do not run it in the same job as `npm run test`; keep it one step so a
  Vitest failure and a browser failure are distinguishable in the log.
