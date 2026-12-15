/**
 * Every sidebar list of *entities* renders ONE row geometry.
 *
 * Why this file exists:
 *   The bots list (`AgentList`) is the reference: 28px avatar left, name over
 *   meta right, `px-2 py-1` (clean-style density). The PM project list and the
 *   doc library rows are the same kind of thing (a container the user picks
 *   and works inside), and they used to spell their own near-miss — an 18px
 *   icon at `py-2.5` with a hairline divider, which made the three capsules
 *   read as three apps.
 *
 *   The numbers now live in `lib/ui-styles.ts` (`sidebarRow*`) and rows render
 *   through `components/common/SidebarEntityRow`. This test pins that: the
 *   token file owns the geometry, the four row files consume it, and nobody
 *   hand-copies `py-2.5` back in.
 *
 * Why source scanning: jsdom computes no layout, so padding/avatar size are
 * only observable as class strings. Same approach as `capsule.test.tsx` and
 * `SectionPane.test.tsx`.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { describe, expect, it } from "vitest";

const __dirname = dirname(fileURLToPath(import.meta.url));
const read = (rel: string) =>
  readFileSync(resolve(__dirname, "..", "..", rel), "utf8");

/** The four sidebars that list entities — bots, users, projects, doc libraries. */
const ROW_FILES = [
  "components/agent-list/AgentList.tsx",
  "components/user-list/UserList.tsx",
  "views/pm/PmSidebar.tsx",
  "views/doc/DocTreeSidebar.tsx",
];

const STYLES = "lib/ui-styles.ts";

describe("sidebar entity row geometry", () => {
  it("is declared once, in ui-styles", () => {
    const styles = read(STYLES);
    // Row box, avatar edge and the two text lines.
    expect(styles).toContain("px-2 py-1");
    expect(styles).toContain("gap-2");
    expect(styles).toContain('AVATAR_CSS = "var(--avatar-size)"');
    expect(styles).toContain("SIDEBAR_ROW_META_MIN_HEIGHT");
  });

  it.each(ROW_FILES)("%s consumes the shared tokens", (rel) => {
    // Either it renders the shared row component, or it composes the tokens
    // itself (AgentList / UserList have their own event plumbing). A literal
    // `px-3 py-2` with no token reference is the drift this catches.
    expect(read(rel)).toMatch(/SidebarEntityRow|sidebarRowCn/);
  });

  it.each(ROW_FILES)("%s keeps no hand-copied row chrome", (rel) => {
    // The old single-line project/library row: `py-2.5`. A leftover one means
    // the file grew a second, near-miss row instead of using the tokens.
    expect(read(rel)).not.toMatch(/rounded-md px-3 py-2\.5/);
  });
});/**
 * Selected rows must stay readable in light mode.
 *
 * Why this exists: selection is a soft theme wash (`sidebarRowSelectedCn`),
 * not the old solid accent fill — white title / meta text survived that
 * redesign and rendered white-on-light-gray in the light theme.
 */
describe("sidebar selected row foreground", () => {
  const FILES = [...ROW_FILES, "components/common/SidebarEntityRow.tsx"];

  it.each(FILES)("%s never recolors selected text white", (rel) => {
    expect(read(rel)).not.toMatch(/(selected|active)\s*\?\s*"text-white/);
  });
});
