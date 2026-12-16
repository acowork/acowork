/**
 * GroupAvatarStack — the WeChat-style composite avatar for a project group
 * chat row in the sidebar.
 *
 * A group has no single face, so the row shows its members tiled into a
 * circle of `size` px — the same footprint AND the same round shape as the
 * agent / user avatar beside it (`--avatar-size`, the one app-wide knob):
 * one big circle holding small circles. The tile layout follows WeChat's
 * group-icon rules:
 *
 * - ≤ 4 members  → 2×2 four-grid
 * - 5 – 6 members → 2 rows (3 columns)
 * - > 6 members  → 3×3 nine-grid (the first 9 are shown)
 *
 * Cells past the member count stay as light-gray placeholder circles, so the
 * composite is always a full ring (the shape people recognise as "a group")
 * rather than a ragged cluster.
 *
 * Because the outer shape is a circle, the tile grid is sized to fit INSIDE
 * it — the farthest tile must not poke past the outer ring, or the
 * `overflow-hidden` circle clips it into a bitten-off crescent.
 *
 * Members are resolved from the group session's `participants` (already in
 * the list payload) through the same PM member resolver the group's
 * right-hand panel uses, so an agent participant shows its agent avatar and
 * a human shows their account avatar.
 */

import { useMemo } from "react";
import { cn } from "../../lib/utils";
import { getAvatarPx } from "../../lib/ui-styles";
import { MemberAvatar, useResolvedMembers } from "../../views/pm/pmMembers";
import type { PmProjectMember } from "../../lib/pm-types";

/** A session participant as carried on `ChatSessionInfo.participants`. */
interface ParticipantRef {
  id: string;
  identity?: string;
}

/** Grid geometry for a member count inside a `size`×`size` CIRCLE: columns,
 *  total cells, and the pixel metrics that make the tiles fill the circle the
 *  way WeChat's does. Exported as a pure function so the tier boundaries
 *  (≤4 / 5–6 / >6) and the size fit are pinned by a unit test. */
export function gridFor(
  count: number,
  size: number = getAvatarPx(),
): { cols: number; cells: number; tile: number; gap: number; pad: number } {
  const cols = count <= 4 ? 2 : 3;
  const cells = count <= 4 ? 4 : count <= 6 ? 6 : 9;
  const rows = cells / cols;
  const gap = 1;
  // Every tile is a circle too, so the fit is a circle-inside-a-circle fit:
  // the farthest tile's rim must stay within the outer radius. Take the
  // largest tile that fits, then centre the grid.
  const fits = (tile: number) => {
    const cx = ((cols - 1) / 2) * (tile + gap);
    const cy = ((rows - 1) / 2) * (tile + gap);
    return Math.hypot(cx, cy) + tile / 2 <= size / 2;
  };
  let tile = Math.floor(size / cols);
  while (tile > 1 && !fits(tile)) tile -= 1;
  const side = cols * tile + (cols - 1) * gap;
  const pad = Math.max(0, Math.floor((size - side) / 2));
  return { cols, cells, tile, gap, pad };
}

export function GroupAvatarStack({
  participants,
  size = getAvatarPx(),
  className,
}: {
  participants: ParticipantRef[] | undefined;
  /** Outer edge in px. Defaults to the sidebar entity-row avatar. */
  size?: number;
  className?: string;
}) {
  // `identity === "human"` → resolve against the account directory; anything
  // else (including legacy untyped rows, which default to the agent side) →
  // resolve against `agentStore`. Same classification the group chat panel
  // uses for its participant namer.
  const members = useMemo<PmProjectMember[]>(
    () =>
      (participants ?? []).map((p) => ({
        instance_id: p.id,
        kind: p.identity === "human" ? "user" : "agent",
        added_at: "",
      })),
    [participants],
  );
  const resolved = useResolvedMembers(members);

  const { cols, cells, tile, gap, pad } = gridFor(resolved.length, size);

  return (
    <div
      className={cn(
        // Footprint mirrors the agent / user avatar so the composite lines
        // up with the rows above and below it; the radius matches theirs too
        // — one big circle holding small circles.
        "flex shrink-0 items-center justify-center overflow-hidden rounded-full",
        "bg-surface ring-1 ring-border-strong/60",
        className,
      )}
      style={{ width: size, height: size, padding: pad }}
      aria-hidden
    >
      <div
        className="grid"
        style={{ gridTemplateColumns: `repeat(${cols}, ${tile}px)`, gap }}
      >
        {Array.from({ length: cells }).map((_, i) => {
          const member = resolved[i];
          if (!member) {
            // Empty cell → light-gray placeholder circle.
            return (
              <div
                key={i}
                className="rounded-full bg-surface-hover"
                style={{ width: tile, height: tile }}
              />
            );
          }
          return (
            <MemberAvatar
              key={i}
              member={member}
              size={tile}
              // The member faces stay circles (their own default radius),
              // and their per-tile ring is dropped — the gap and the
              // container background already separate them.
              className="!ring-0"
            />
          );
        })}
      </div>
    </div>
  );
}
