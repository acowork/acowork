/**
 * The three inbox group glyphs — 自建群 / 项目群 / 工作流群.
 *
 * Ported verbatim from Desktop (`components/common/sidebarGroupIcons.tsx`) so
 * the two inboxes read alike: the three banners wore the same generic
 * "people" silhouette, and a label was the only thing telling them apart —
 * a label needs reading, a shape is recognised before reading.
 *
 *   chat      — one speech bubble with two dots ("someone is in here")
 *   project   — a root branching to three children (a project is a membership)
 *   workflow  — a large spark with a small one (a run is a sequence of steps)
 *
 * Same rules as the desktop set: 16px box, 1.6 stroke, `currentColor`, round
 * caps and joins, nothing filled — so a custom mark never looks heavier than
 * the lucide glyphs beside it.
 */

type IconProps = { className?: string }

const base = {
  viewBox: '0 0 16 16',
  fill: 'none',
  stroke: 'currentColor',
  strokeWidth: 1.6,
  strokeLinecap: 'round' as const,
  strokeLinejoin: 'round' as const,
  'aria-hidden': true as const,
}

/** 自建群: a single bubble with two dots. */
export function ChatGroupIcon({ className }: IconProps) {
  return (
    <svg {...base} className={className}>
      <path d="M13.5 7.6c0 2.7-2.2 4.9-5 4.9-1 0-1.9-.3-2.7-.8L3 12.5l.9-2.2A4.7 4.7 0 0 1 2.5 7.6c0-2.7 2.2-4.9 5-4.9s6 2.2 6 4.9Z" />
      <path d="M6.2 7.7h.01M9.8 7.7h.01" strokeWidth={1.8} />
    </svg>
  )
}

/** 项目群: an org chart — one root over three members. */
export function ProjectGroupIcon({ className }: IconProps) {
  return (
    <svg {...base} className={className}>
      <rect x="4.6" y="2.1" width="6.8" height="3.2" rx="1.1" />
      <path d="M8 5.3v2.1M2.9 7.4h10.2M2.9 7.4v2.6M8 7.4v2.6M13.1 7.4v2.6" />
      <circle cx="2.9" cy="11.6" r="1.6" />
      <circle cx="8" cy="11.6" r="1.6" />
      <circle cx="13.1" cy="11.6" r="1.6" />
    </svg>
  )
}

/** 工作流群: one large spark with a small one beside it. */
export function WorkflowGroupIcon({ className }: IconProps) {
  return (
    <svg {...base} className={className}>
      <path d="M7.2 1.9c.55 3.4 1.7 4.6 5.1 5.1-3.4.55-4.55 1.7-5.1 5.1-.55-3.4-1.7-4.55-5.1-5.1 3.4-.5 4.55-1.7 5.1-5.1Z" />
      <path d="M13 10.6c.25 1.5.75 2 2.25 2.25-1.5.25-2 .75-2.25 2.25-.25-1.5-.75-2-2.25-2.25 1.5-.25 2-.75 2.25-2.25Z" />
    </svg>
  )
}
