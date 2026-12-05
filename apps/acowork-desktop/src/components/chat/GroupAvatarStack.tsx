/**
 * GroupAvatarStack — the WeChat-style composite avatar for a project group
 * chat row in the sidebar.
 *
 * A group has no single face, so the row shows its members tiled into a
 * square of `size` px — the same footprint as the agent / user avatar beside
 * it (`SIDEBAR_ROW_AVATAR_PX` = 28 on the inbox rows), but deliberately
 * **square**: those single avatars are circles, and a composite stays a
 * rounded square the way a group icon does in every messenger. The tile layout
 * follows WeChat's group-icon rules:
 *
 * - ≤ 4 members  → 2×2 four-grid
 * - 5 – 6 members → 2 rows (3 columns)
 * - > 6 members  → 3×3 nine-grid (the first 9 are shown)
 *
 * Cells past the member count stay as light-gray placeholder blocks, so the
 * composite is always a full square (the shape people recognise as "a group")
 * rather than a ragged cluster.
 *
 * Members are resolved from the group session's `participants` (already in
 * the list payload) through the same PM member resolver the group's
 * right-hand panel uses, so an agent participant shows its agent avatar and
 * a human shows their account avatar.
 */

import { useMemo } from "react";
import { cn } from "../../lib/utils";
import { SIDEBAR_ROW_AVATAR_PX } from "../../lib/ui-styles";
import { MemberAvatar, useResolvedMembers } from "../../views/pm/pmMembers";
import type { PmProjectMember } from "../../lib/pm-types";

/** A session participant as carried on `ChatSessionInfo.participants`. */
interface ParticipantRef {
  id: string;
  identity?: string;
}

/** Grid geometry for a member count inside a `size`×`size` box: columns,
 *  total cells, and the pixel metrics that make the tiles fill the box the
 *  way WeChat's does. Exported as a pure function so the tier boundaries
 *  (≤4 / 5–6 / >6) and the size fit are pinned by a unit test. */
export function gridFor(
  count: number,
  size: number = SIDEBAR_ROW_AVATAR_PX,
): { cols: number; cells: number; tile: number; gap: number; pad: number } {
  const cols = count <= 4 ? 2 : 3;
  const cells = count <= 4 ? 4 : count <= 6 ? 6 : 9;
  // Tighter chrome on the 28px inbox footprint; the old 40px header scale
  // keeps a hair more padding so the tiles do not touch the ring.
  const pad = count <= 4 ? (size <= 28 ? 2 : 3) : size <= 28 ? 1 : 2;
  const gap = count <= 4 ? (size <= 28 ? 1 : 2) : 1;
  const tile = Math.max(
    1,
    Math.floor((size - pad * 2 - (cols - 1) * gap) / cols),
  );
  return { cols, cells, tile, gap, pad };
}

export function GroupAvatarStack({
  participants,
  size = SIDEBAR_ROW_AVATAR_PX,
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
        // up with the rows above and below it; the radius stays square on
        // purpose (a group is not a face — the single avatars are circles).
        "flex shrink-0 items-center justify-center overflow-hidden rounded-lg",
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
            // Empty cell → light-gray placeholder block.
            return (
              <div
                key={i}
                className="rounded-[2px] bg-surface-hover"
                style={{ width: tile, height: tile }}
              />
            );
          }
          return (
            <MemberAvatar
              key={i}
              member={member}
              size={tile}
              // Square the tiny tiles (they are shards of one square group
              // icon; a circle at 8–16px would also read as a dot) and drop
              // their per-tile ring — the gap and the container background
              // already separate them.
              className="!rounded-[2px] !ring-0"
            />
          );
        })}
      </div>
    </div>
  );
}
