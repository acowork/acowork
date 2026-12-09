/**
 * The composer model pill must be capped by the INPUT BOX's width, not by a
 * constant.
 *
 * The pill is a drawer: a 32px circle until hovered, then it widens to fit
 * the model id (label cap 16rem). A pill and a trailing cluster that both
 * refuse to shrink cannot ellipsize — on a narrow composer (phone, split
 * pane) the name simply ran past the card, over the usage and send buttons.
 * The fix is pure flexbox: the cluster is `min-w-0` and the pill may shrink,
 * so the row squeezes the label and its own `truncate` class produces the
 * ellipsis.
 *
 * Why source scanning: jsdom computes no cascade and no geometry, so the
 * class strings ARE the spec — same approach as controlRadius.test.ts and
 * globalFontSize.test.ts. Re-adding `shrink-0` to either half re-breaks the
 * cap silently, which is precisely what this pins.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { composerModelPill, composerModelPillDrawer } from "../../lib/ui-styles";

const here = dirname(fileURLToPath(import.meta.url));
const read = (rel: string) => readFileSync(resolve(here, rel), "utf8");

describe("composer model pill width", () => {
  it("keeps the pill shrinkable in BOTH drawer states", () => {
    // The two states are separate class strings (one is applied at a time),
    // so the frame rules — the ones that make the label bounded by the row —
    // must be present in both, not just the idle one.
    for (const pill of [composerModelPill, composerModelPillDrawer]) {
      expect(pill).not.toMatch(/\bshrink-0\b/);
      expect(pill).toMatch(/\bshrink\b/);
      expect(pill).toMatch(/overflow-hidden/);
    }
    // …and the squeeze survives `cn` (tailwind-merge), which appends the
    // trigger's own `min-w-0 max-w-full` after this class.
    expect(composerModelPill).not.toMatch(/\bmin-w-8\b/);
  });

  it("keeps the label ellipsizable (a max-width alone only widens it)", () => {
    expect(composerModelPill).toMatch(/\[data-toolbar-text\]/);
    expect(composerModelPill).toMatch(/overflow-hidden/);
  });

  it("leaves the trailing cluster of BOTH composer rows squeezable", () => {
    for (const file of ["ChatPanel.tsx", "AgentChatView.tsx"]) {
      const src = read(file);
      const cluster = src.match(/<div className="flex ([\w\s-]+) items-center gap-1">/);
      expect(cluster, `${file}: trailing cluster not found`).not.toBeNull();
      expect(cluster![1], `${file}: cluster blocks the squeeze`).not.toMatch(/shrink-0/);
      expect(cluster![1], `${file}: cluster needs min-w-0`).toMatch(/min-w-0/);
    }
  });

  it("pins the icon group so only the pill takes the shrink", () => {
    // The icons are wrapped in Tooltip boxes, which are `min-w-0` flex items
    // by design — squeezing them slid the send button off the card's padding
    // and onto its border line. The group around them refuses to shrink.
    for (const file of ["ChatPanel.tsx", "AgentChatView.tsx"]) {
      const src = read(file);
      expect(src, `${file}: icon group can shrink`).toMatch(
        /<div className="flex shrink-0 items-center gap-1">/,
      );
    }
  });
});