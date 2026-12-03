/**
 * Every transcript surface must turn the browser's native scroll anchoring OFF.
 *
 * Why this gate exists:
 *   The app anchors the reading position itself (virtualizer `anchorTo: "end"`,
 *   `useScrollController`'s restore). Native `overflow-anchor` is a competing
 *   mechanism that adjusts `scrollTop` silently — in a frame that runs no React
 *   render, so no probe, no effect and no test of the anchoring logic can see
 *   it. The two disagree by a few pixels and the reader gets one small
 *   down-then-up beat on every session switch.
 *
 *   What made it expensive to find: the token had been hand-copied onto some
 *   surfaces, so it looked handled on a reading of the code, while the surface
 *   that anchors hardest (`ChatPanel`) did not carry it. A per-file literal is
 *   what allowed that; the fix was to declare it once
 *   (./transcriptViewportClass.ts) and import it everywhere.
 *
 * What it polices:
 *   - The policy token itself keeps its value.
 *   - Every listed transcript surface imports and applies it.
 *   - No surface re-types the literal (that is how the copies drifted apart).
 *
 * What it deliberately does NOT police:
 *   - The many non-transcript scroll containers in these same files (popovers,
 *     todo lists, `maxHeight` panels): they have no JS anchoring to fight with.
 *   - A behavioural test of the anchoring itself — that lives with the
 *     machinery (./useScrollController.test.ts, ./transcriptScrollPolicy.test.ts).
 */
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { TRANSCRIPT_VIEWPORT_ANCHOR_CLASS } from "./transcriptViewportClass";

const SRC = resolve(dirname(fileURLToPath(import.meta.url)), "..", "..");

/** Surfaces that render a transcript scroll viewport. A new one belongs here:
 *  this list is the only place the contract is enumerated. */
const TRANSCRIPT_SURFACES = [
  "components/chat/ChatPanel.tsx",
  "components/chat/AgentChatView.tsx",
  "components/chat/GroupChatPanel.tsx",
];

const read = (file: string) => readFileSync(resolve(SRC, file), "utf8");

describe("transcript viewport: native scroll anchoring stays off", () => {
  it("declares the policy token", () => {
    expect(TRANSCRIPT_VIEWPORT_ANCHOR_CLASS).toBe("[overflow-anchor:none]");
  });

  it.each(TRANSCRIPT_SURFACES)("%s imports and applies it", (file) => {
    const src = read(file);
    expect(src).toContain(
      'import { TRANSCRIPT_VIEWPORT_ANCHOR_CLASS } from "./transcriptViewportClass";',
    );
    // Applied to a className, not merely imported.
    expect(src).toMatch(/className=\{`[^`]*\$\{TRANSCRIPT_VIEWPORT_ANCHOR_CLASS\}[^`]*`\}/);
  });

  it.each(TRANSCRIPT_SURFACES)("%s does not re-type the literal", (file) => {
    expect(read(file)).not.toContain("[overflow-anchor:none]");
  });
});