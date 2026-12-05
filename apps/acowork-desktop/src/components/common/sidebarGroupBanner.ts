/**
 * sidebarGroupBanner.ts — L2 tree-group header under Chat (node / groups / Users).
 *
 * clean-style: transparent row, no capsule fill. Geometry matches the L1
 * `TreeSectionHeader` (same py / icon slot) so icon / label / chevron share
 * one vertical centre. Nesting uses `TREE_NEST_CN` (12px) per level so L2 /
 * L3 indent is actually readable — the old `pl-1` (4px) disappeared.
 *
 * One constant set, call sites in AgentList + UserList — same reasoning as
 * `sidebarCountBadge.ts`.
 */

/** One tree level of indent (L1→L2, L2→L3). 12px reads; 4px did not. */
export const TREE_NEST_CN = "pl-3";

export const SIDEBAR_GROUP_BANNER_CN =
  "flex w-full items-center rounded-md text-xs font-medium text-text-tertiary";

/** Inner collapse toggle — fixed row height + leading-none for optical centre. */
export const SIDEBAR_GROUP_HEADER_BTN_CN =
  "flex h-8 min-w-0 flex-1 items-center gap-1.5 px-2 text-left leading-none transition-colors duration-150 hover:bg-black/[0.045] dark:hover:bg-white/[0.06]";

/** 26px icon slot — same box as Search/+ and L1 so glyphs share one axis. */
export const SIDEBAR_GROUP_HEADER_ICON_CN =
  "flex h-[26px] w-[26px] shrink-0 items-center justify-center text-text-secondary";
