/**
 * sidebarGroupIcons.tsx — the three sidebar group glyphs, drawn for this app.
 *
 * The group banners (Chat groups / Project groups / Workflow groups) all wore
 * the same lucide silhouette at the same size in the same 26px tile, so the
 * left column of the tree was a row of near-identical grey squares: the label
 * was the only thing telling the three apart, and a label needs reading, while
 * a shape is recognised in one fixation.
 *
 * These three are drawn to be told apart at 14px, before reading:
 *
 *   chat      — one speech bubble, two dots of "someone is in here"
 *   project   — a parent node branching to two children (a project IS a tree)
 *   workflow  — a four-point spark (the app's own "agent ran something" mark)
 *
 * Rules they all keep: 16px box, 1.5 stroke, `currentColor`, round caps/joins,
 * nothing filled. Same optical weight as the lucide glyphs still used elsewhere
 * in the tree, so a custom mark never looks heavier than its neighbour.
 */

type IconProps = { className?: string };

const base = {
  viewBox: "0 0 16 16",
  fill: "none",
  stroke: "currentColor",
  strokeWidth: 1.6,
  strokeLinecap: "round" as const,
  strokeLinejoin: "round" as const,
  "aria-hidden": true as const,
};

/** Chat groups: a single bubble with two dots. */
export function ChatGroupIcon({ className }: IconProps) {
  return (
    <svg {...base} className={className}>
      <path d="M13.5 7.6c0 2.7-2.2 4.9-5 4.9-1 0-1.9-.3-2.7-.8L3 12.5l.9-2.2A4.7 4.7 0 0 1 2.5 7.6c0-2.7 2.2-4.9 5-4.9s6 2.2 6 4.9Z" />
      <path d="M6.2 7.7h.01M9.8 7.7h.01" strokeWidth={1.8} />
    </svg>
  );
}

/** Project groups: an org chart — one root over three members. Distinct from
 *  the L1 `Workflows` glyph (two boxes joined by a corner), which it used to
 *  echo: a project is a *membership*, so the mark hangs children off a bar. */
export function ProjectGroupIcon({ className }: IconProps) {
  return (
    <svg {...base} className={className}>
      <rect x="4.6" y="2.1" width="6.8" height="3.2" rx="1.1" />
      <path d="M8 5.3v2.1M2.9 7.4h10.2M2.9 7.4v2.6M8 7.4v2.6M13.1 7.4v2.6" />
      <circle cx="2.9" cy="11.6" r="1.6" />
      <circle cx="8" cy="11.6" r="1.6" />
      <circle cx="13.1" cy="11.6" r="1.6" />
    </svg>
  );
}

/** Workflow groups: one large spark with a small one beside it — a run is a
 *  sequence of steps, and this is the app's own "an agent did something" mark. */
export function WorkflowGroupIcon({ className }: IconProps) {
  return (
    <svg {...base} className={className}>
      <path d="M7.2 1.9c.55 3.4 1.7 4.6 5.1 5.1-3.4.55-4.55 1.7-5.1 5.1-.55-3.4-1.7-4.55-5.1-5.1 3.4-.5 4.55-1.7 5.1-5.1Z" />
      <path d="M13 10.6c.25 1.5.75 2 2.25 2.25-1.5.25-2 .75-2.25 2.25-.25-1.5-.75-2-2.25-2.25 1.5-.25 2-.75 2.25-2.25Z" />
    </svg>
  );
}
