/**
 * The sidebar foot avatar must stay a CIRCLE when the sidebar is dragged down
 * to the avatar rail (64px).
 *
 * It used to squash into a 10×26 ellipse: Tailwind's preflight caps every
 * image at `max-width: 100%`, so a fixed-pixel avatar inside a starved flex
 * box loses its WIDTH while its inline height stays. The account row starved
 * the box (its own padding ate the 64px) and the avatar paid for it.
 *
 * Two guards, and both are needed:
 *   1. the avatar components opt out of the preflight cap (`max-w-none`), so
 *      a fixed-size avatar can never be distorted by a narrow ancestor;
 *   2. the collapsed account row keeps its content width and drops its
 *      horizontal padding, so the avatar is not starved in the first place.
 *
 * Source scan, not rendered DOM: jsdom has no layout, so the only thing a
 * render assertion could see is a class string — which is what is asserted.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { describe, expect, it } from "vitest";

const __dirname = dirname(fileURLToPath(import.meta.url));
const read = (rel: string) => readFileSync(resolve(__dirname, "..", "..", rel), "utf8");

describe("fixed-size avatars opt out of the preflight width cap", () => {
  it.each(["components/common/UserAvatar.tsx", "components/common/AgentAvatar.tsx"])(
    "%s renders its avatar with max-w-none",
    (rel) => {
      const src = read(rel);
      // Every avatar branch sets an explicit width AND height; the cap would
      // take the width away and leave the height — a squashed circle.
      expect(src).toContain("max-w-none rounded-full object-cover");
      // A stray `max-w-full` would win over `max-w-none` by source order.
      expect(src).not.toContain("max-w-full");
    },
  );
});

describe("sidebar footer stands on the composer's bar", () => {
  // The account row and the composer's `+` circle are read as ONE line across
  // the window. The composer shell is 44px tall with `py-[6px]` around its
  // 32px controls — exactly 44, so the `+` is centred in the bar. The footer
  // must therefore centre its avatar in a bar of the same height, and stay 8px
  // (`pb-2`, the composer's `mb-2`) off the pane's bottom edge.
  //
  // It used to be `pb-3.5` + an 8px-padded avatar, i.e. the centre was derived
  // from the AVATAR's own height: growing the avatar moved its centre up and
  // off the composer's line. Any assertion here that reads pixels would pass
  // for the wrong reason — so this pins the two class recipes against each
  // other instead.
  const styles = read("lib/ui-styles.ts");
  const agentList = read("components/agent-list/AgentList.tsx");

  it("sizes the composer bar to its controls, not to slack", () => {
    expect(styles).toContain("min-h-[44px]");
    // 6 + 32 + 6 = 44: no `min-h` slack under the `+` circle.
    expect(styles).toContain("px-[5px] py-[6px]");
    expect(styles).toContain("h-[32px] w-[32px] rounded-full bg-chat-input-bg");
  });

  it("gives the account row the same bar and the same gap under it", () => {
    expect(agentList).toContain('"relative flex items-center gap-1 pb-2 pt-1"');
    expect(agentList).toContain('"flex min-h-[44px] items-center gap-2 rounded-md');
  });
});

describe("collapsed sidebar account row", () => {
  const src = read("components/agent-list/AgentList.tsx");

  it("drops its horizontal padding when collapsed", () => {
    expect(src).toContain('isCollapsed ? "min-w-0 flex-1 px-0" : "min-w-0 flex-1 px-2"');
  });

  it("keeps the row's side padding out of the avatar's width", () => {
    expect(src).toContain('isCollapsed ? "px-1" : "px-1.5"');
  });
});
