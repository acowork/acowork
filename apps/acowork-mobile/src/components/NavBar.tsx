/**
 * The navigation bar's three zones — back · title · one trailing action.
 *
 * Every screen used to hand-roll this header and the copies drifted apart: the
 * trailing slot is a fixed 44px column sized for an icon, so the chat screen's
 * TEXT button ("历史") overflowed the column into the page padding and clipped
 * at the screen edge, the group screen's "成员" did the same, the chat detail
 * drew its own chevron while the others shipped the lucide one plus a "返回"
 * label. The slot geometry and the icon-button styling live here once; a
 * screen only picks the glyph, its accessible name and what it does.
 *
 * An action is an icon button and shows no text: `label` is its accessible
 * name, and the only thing a screen reader or a long-press tooltip has to go
 * on. Two screens whose glyphs mean different things (a history clock vs a
 * "more" ellipsis) therefore stay distinguishable without either spelling
 * itself out.
 */
import type { ReactNode } from 'react'
import { ChevronLeft } from 'lucide-react'
import { useT } from '../i18n/useT'

/**
 * The geometry every glyph inside a nav disc is drawn with — the back chevron
 * here, and the trailing action each screen passes in.
 *
 * It is a shared number because the discs are one object repeated: a 36px
 * `--color-fill` circle (the secondary button face) with a `::after` touch
 * expander. Lucide's default stroke (2) at 22px paints 1.83px of ink, which is
 * the weight of the CONTENT icons (the Settings rows), while the chrome family
 * — the TabBar at 1.5 @ 26px ≈ 1.63px, the composer's circles at 2 @ 20px ≈
 * 1.67px — is lighter. A default stroke on the header discs therefore read as
 * a heavier, unrelated kit, and it was hand-numbered at four call sites instead
 * of stated once next to the disc it belongs to. 1.75 @ 22px ≈ 1.60px: chrome
 * ink.
 */
export const NAV_GLYPH = { size: 22, strokeWidth: 1.75 } as const

export interface NavAction {
  /** Decorative glyph; the accessible name is `label`. */
  icon: ReactNode
  /** Accessible name — the button shows no text of its own. */
  label: string
  onClick: () => void
}

export interface NavBarProps {
  title: ReactNode
  /** Omitted on a root screen; otherwise the chevron-only back button. */
  onBack?: () => void
  /** Accessible name of the back button (defaults to the i18n "back"). */
  backLabel?: string
  action?: NavAction
  /** Extra class for the header, e.g. `navbar--chat` for the chat title scale. */
  className?: string
}

export function NavBar({ title, onBack, backLabel, action, className }: NavBarProps) {
  const tr = useT()
  return (
    <header className={className ? `navbar ${className}` : 'navbar'}>
      {onBack ? (
        <button
          type="button"
          className="navbar-back"
          onClick={onBack}
          aria-label={backLabel ?? tr('返回')}
        >
          <ChevronLeft {...NAV_GLYPH} aria-hidden />
        </button>
      ) : (
        <span className="navbar-trail" />
      )}
      <span className="navbar-title">{title}</span>
      {action ? (
        <button
          type="button"
          className="navbar-icon"
          onClick={action.onClick}
          aria-label={action.label}
        >
          {action.icon}
        </button>
      ) : (
        <span className="navbar-trail" />
      )}
    </header>
  )
}
