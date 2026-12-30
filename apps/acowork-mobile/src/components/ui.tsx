/**
 * Layout primitives. Deliberately tiny: these are the mobile analogues of
 * Desktop's shadcn/ui set, reduced to the components the IM shell needs.
 * A component earns its place only when at least two screens use it —
 * no speculative variants (ADR-086 §被否决方案 C).
 */

import { t as tr } from '../i18n'
import type { CSSProperties, ReactNode } from 'react'

/** The grouped-list container — the single most-used iOS surface.
 *  `title` is a ReactNode so a section header can carry markup (the inbox's
 *  group titles render a leading glyph beside the name, plus a status dot
 *  for a node).
 *
 *  `open` makes it collapsible: the header becomes the toggle and a closed
 *  section renders no children at all — not hidden ones. That is the point
 *  (Desktop's `AgentList` does the same): a closed group costs nothing, so a
 *  gateway with a hundred bots on twenty nodes does not mount a hundred rows,
 *  fire a hundred avatar reads and re-render a hundred rows on every update
 *  before the user has asked to see any of them. */
export function ListSection({
  title,
  children,
  open,
  onToggle,
}: {
  title?: ReactNode
  children: ReactNode
  /** Omit for a section that is always expanded. */
  open?: boolean
  onToggle?: () => void
}) {
  if (open === undefined) {
    return (
      <>
        {title ? <div className="list-section-title">{title}</div> : null}
        {/* The caption is the card's accessible name, so the group keeps the
            label the caption carries visually (a string title only). */}
        <div
          className="list-section"
          role="group"
          aria-label={typeof title === 'string' ? title : undefined}
        >
          {children}
        </div>
      </>
    )
  }
  return (
    <>
      <button
        type="button"
        className="list-section-title list-section-toggle"
        aria-expanded={open}
        onClick={onToggle}
      >
        <span className="list-section-toggle-caret" data-open={open ? 'true' : 'false'} aria-hidden />
        <span className="list-section-toggle-label">{title}</span>
      </button>
      {open ? <div className="list-section">{children}</div> : null}
    </>
  )
}

/**
 * The list's avatar slot edge, in px. MUST equal `--avatar-size` in
 * `tokens.css` (48px): the slot is sized by CSS, but a *picture* avatar
 * (`ProjectIcon`) sets its own `<img>` size from JS, so the two numbers have
 * to be kept in step by hand. `__tests__/entity-list-rows.test.ts` pins them
 * equal — a slot that grows while its picture does not is the drift this
 * constant exists to stop.
 */
export const LIST_AVATAR_SIZE = 48

/** One row. `value` renders right-aligned secondary text; `arrow` the chevron.
 *  `avatar` shows a 48px left image/initial block (WeChat chat-list style).
 *  `icon` shows a 24px leading icon (WeChat settings style). */
export function ListRow({
  label,
  value,
  arrow,
  onClick,
  disabled,
  destructive,
  hint,
  badge,
  avatar,
  avatarClass,
  icon,
  iconColor,
  selected,
  attention,
  expand,
}: {
  label: ReactNode
  value?: ReactNode
  arrow?: boolean
  onClick?: () => void
  disabled?: boolean
  destructive?: boolean
  hint?: string
  /** Count bubble. Only ever a NUMBER the server actually reported. */
  badge?: number
  /** Avatar element (image or initials block) rendered 48px left.
   *  A server `badge` renders as a red number bubble. Agent presence and
   *  working status are shown beside the name, not on the avatar.
   *  There is deliberately NO unread dot for agent sessions: without a push
   *  channel a client-side "seen" baseline cannot tell a reply from your own
   *  message. The Desktop sidebar works the same way (ADR parity).
   *  A row WITHOUT an avatar has no corner to sit on and keeps the bubble in
   *  the trail. */
  avatar?: ReactNode
  avatarClass?: string
  /** Leading icon element (24px) for settings-style rows. */
  icon?: ReactNode
  /** Optional glyph color (a `--color-icon-*` token) — WeChat Discover-style
   *  multicolor. Falls back to the dim gray when omitted (e.g. disabled rows). */
  iconColor?: string
  /** Mark the row as the current selection. Pairs with a check icon
   *  in the trail so the picker matches Desktop's `listRowSelected`
   *  highlight; a row that is both `selected` and `disabled` is rare,
   *  but the class is the same as the desktop's "active entry" so the
   *  styling wins regardless. */
  selected?: boolean
  /** Red dot meaning "this row is blocked on YOU" — an agent session parked on
   *  a tool approval / `ask_user_question` card, or paused at the iteration
   *  limit, all of which expire on their own if nobody answers. The value is
   *  the accessible label ("等待你确认"), never a count.
   *
   *  Three signals, three different truths — do not merge them: `badge` is a
   *  count the server reported, the dot beside the name is presence/working,
   *  and this one is an obligation. It sits on the avatar's corner when the
   *  row has one (it outranks the working dot the way "needs you" outranks
   *  "busy") and in the trail when it does not. */
  attention?: string
  /** Tree/disclosure row: the trail chevron points right while collapsed and
   *  down while expanded. Deliberately NOT `arrow` — that one means "this
   *  goes somewhere else", this one means "this opens right here". Same two
   *  glyph classes (`.chevron` / `.chevron-down`) the app already uses for
   *  disclosure, so a tree row reads like every other expander. */
  expand?: boolean
}) {
  const Tag = onClick ? 'button' : 'div'
  // Two-line (label + hint) is the default. Single-line collapses to the
  // compact height via [data-row='single'] so the row isn't 30%+ taller
  // than its label. See --list-row-h-compact in tokens.css.
  const isSingle = !hint
  return (
    <Tag
      className={`list-row${disabled ? ' is-disabled' : ''}${destructive ? ' is-destructive' : ''}${selected ? ' is-selected' : ''}`}
      data-row={isSingle ? 'single' : undefined}
      onClick={disabled ? undefined : onClick}
      type={onClick ? 'button' : undefined}
      role={onClick ? 'button' : undefined}
    >
      {avatar ? (
        <div className="list-row-avatar-wrap">
          <div className={`list-row-avatar${avatarClass ? ' ' + avatarClass : ''}`}>{avatar}</div>
          {/* The count outranks everything: a row that knows how many is not
              served a vaguer signal. Agent rows have no `badge` and no
              unread dot, so the green working dot below stands alone. */}
          {badge && badge > 0 ? (
            <span className="avatar-unread-count">{badge > 99 ? '99+' : badge}</span>
          ) : null}
          {attention ? (
            <span className="avatar-attention-dot" role="img" aria-label={attention} title={attention} />
          ) : null}
        </div>
      ) : null}
      {icon && !avatar ? (
        <div
          className="list-row-icon"
          style={iconColor ? ({ '--row-icon-color': iconColor } as CSSProperties) : undefined}
        >
          {icon}
        </div>
      ) : null}
      <div className="list-row-main">
        <div className="list-row-label">{label}</div>
        {hint ? <div className="list-row-hint">{hint}</div> : null}
      </div>
      <div className="list-row-trail">
        {attention && !avatar ? (
          <span className="trail-attention-dot" role="img" aria-label={attention} title={attention} />
        ) : null}
        {badge && badge > 0 && !avatar ? (
          <span className="badge-count">{badge > 99 ? '99+' : badge}</span>
        ) : null}
        {value !== undefined ? <div className="list-row-value">{value}</div> : null}
        {arrow ? <span className="chevron" aria-hidden /> : null}
        {expand === undefined ? null : <span className={expand ? 'chevron-down' : 'chevron'} aria-hidden />}
      </div>
    </Tag>
  )
}

/** iOS Switch. */
export function Switch({
  checked,
  onChange,
  disabled,
  label,
}: {
  checked: boolean
  onChange: (v: boolean) => void
  disabled?: boolean
  label: string
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      className={`switch${checked ? ' is-on' : ''}${disabled ? ' is-disabled' : ''}`}
      onClick={() => !disabled && onChange(!checked)}
    >
      <span className="switch-knob" />
    </button>
  )
}

/** iOS Stepper. */
export function Stepper({
  value,
  onChange,
  min = 0,
  max = 100,
  label,
}: {
  value: number
  onChange: (v: number) => void
  min?: number
  max?: number
  label: string
}) {
  return (
    <div className="stepper" role="group" aria-label={label}>
      <button
        type="button"
        aria-label={tr('减少')}
        disabled={value <= min}
        onClick={() => onChange(Math.max(min, value - 1))}
      >
        −
      </button>
      <span className="stepper-value">{value}</span>
      <button
        type="button"
        aria-label={tr('增加')}
        disabled={value >= max}
        onClick={() => onChange(Math.min(max, value + 1))}
      >
        +
      </button>
    </div>
  )
}

/** Full-screen modal layer (session switcher, pickers). `className` lets a
 *  caller variant inset its content (the chat decision/addressing sheets)
 *  without touching the edge-to-edge list look of the other sheets. */
export function Sheet({ open, onClose, children, title, className }: { open: boolean; onClose: () => void; children: ReactNode; title?: string; className?: string }) {
  if (!open) return null
  return (
    <div className="sheet-backdrop" onClick={onClose} role="presentation">
      <div className={`sheet${className ? ` ${className}` : ''}`} onClick={(e) => e.stopPropagation()} role="dialog" aria-modal="true" aria-label={title}>
        <div className="sheet-grabber" />
        {title ? <div className="sheet-title">{title}</div> : null}
        <div className="sheet-body">{children}</div>
      </div>
    </div>
  )
}

/** Inline banner for read-only sessions and connection problems. */
export function Banner({ tone, children }: { tone: 'info' | 'warning' | 'error'; children: ReactNode }) {
  return <div className={`banner banner-${tone}`} role="status">{children}</div>
}
