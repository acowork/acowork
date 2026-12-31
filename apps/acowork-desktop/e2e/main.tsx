// Entry for `e2e/l3.html?case=<n>`.
//
// One scenario per page load, chosen by the query string, so each L3 case
// stays independent — a case that leaks store state into the next one is
// exactly the coupling this matrix is meant to catch. Every scenario module
// is dynamically imported, so a broken case cannot take the others down.
import "../src/i18n";
import "../src/styles/globals.css";

const scenarios: Record<string, () => Promise<{ run: () => Promise<void> | void }>> = {
  "1": () => import("./scenarios/case1-view-run"),
  "2": () => import("./scenarios/case2-exec-initiator"),
  "3": () => import("./scenarios/case3-line-link"),
  "4": () => import("./scenarios/case4-retry-storm"),
};

const name = new URLSearchParams(location.search).get("case") ?? "";
const loader = scenarios[name];

if (!loader) {
  document.getElementById("root")!.textContent = `unknown L3 case "${name}"`;
} else {
  void loader()
    .then((m) => m.run())
    .catch((err: unknown) => {
      // The spec asserts on real DOM, so a boot failure must be visible in the
      // page itself — otherwise the failure reads as "the assertion timed out".
      const root = document.getElementById("root")!;
      root.textContent = `case ${name} failed to boot: ${String(err)}`;
      console.error("[l3] scenario boot failed", err);
    });
}
