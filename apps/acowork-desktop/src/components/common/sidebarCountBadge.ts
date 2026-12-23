/**
 * sidebarCountBadge.ts — the one number-pill shape every count badge wears.
 *
 * The PM board already dressed its column counts as bubbles (`rounded-full`
 * + zinc fill + `tabular-nums`), while the chat sidebar's group banners
 * (Users / Project groups) still rendered theirs as bare dimmed text. The
 * same number then read as a different kind of element depending on which
 * pane it was in.
 *
 * Two constants, not one:
 *   - `COUNT_BADGE_BASE_CN`   — the shape only (rounding, padding, type
 *     scale, tabular figures). Every bubble uses it, so the three places
 *     cannot drift apart on geometry.
 *   - `COUNT_BADGE_NEUTRAL_CN` — the shape plus the neutral zinc fill, for
 *     counts that carry no special meaning. Callers that need a tinted
 *     variant (PM's amber "submitted" column) compose the base + their own
 *     colours instead of copying the whole class list.
 *
 * `tabular-nums` keeps the pill from jittering as the count changes.
 */
export const COUNT_BADGE_BASE_CN =
  "rounded-full px-1.5 py-px text-10 font-medium tabular-nums";

export const COUNT_BADGE_NEUTRAL_CN =
  `${COUNT_BADGE_BASE_CN} bg-surface-hover text-text-secondary`;

/**
 * The same number without the fill — for counts BELOW the top level.
 *
 * A filled pill is an affordance: it says "this number belongs to a thing you
 * can act on". When every level of the tree wears one, six grey bubbles sit in
 * a 240px column and all six claim the same weight, so none of them reads as
 * information and the column reads as chrome. The pill stays on the L1
 * section headers (where the count summarises a whole branch); L2 banners and
 * row-level counts are the same digits, same type scale, no background — the
 * number is still tabular and still parked at the right edge, it just stops
 * competing with the rows it is counting.
 */
export const COUNT_BADGE_PLAIN_CN =
  `${COUNT_BADGE_BASE_CN} text-text-tertiary`;
