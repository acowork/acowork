/**
 * The composer is ONE capsule, and both of its ends are the same circle.
 *
 * Why: the row used to be three separate objects — an outlined 44px circle, a
 * rounded-rectangle textarea on a page-coloured gap, and an accent-filled 44px
 * circle — so it read as a toolbar sitting next to a text box. Desktop's
 * composer (`ChatPanel` + `lib/ui-styles.ts`) has always been one pill with
 * `composerPlusButton` / `composerSendButton` (`h-[32px] w-[32px]
 * rounded-full`) inside its ends; this pins mobile to that grammar.
 *
 * Visual-only change: no handler, disabled rule or element order moved, so the
 * behaviour tests keep passing untouched. jsdom applies no stylesheet, so the
 * CSS source IS the spec (same approach as `bubble-shape.test.ts`).
 */
import { describe, expect, it } from 'vitest'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'

const __dirname = dirname(fileURLToPath(import.meta.url))
const APP_CSS = readFileSync(resolve(__dirname, '..', 'styles/app.css'), 'utf8')
const TOKENS = readFileSync(resolve(__dirname, '..', 'styles/tokens.css'), 'utf8')

function rule(selector: string): string {
  const m = APP_CSS.match(new RegExp(`\\${selector}\\s*\\{[^}]*\\}`))
  expect(m, `${selector} rule exists`).not.toBeNull()
  return m![0]
}

describe('composer capsule', () => {
  it('is one pill: the row itself is the surface, fully round at both ends', () => {
    const capsule = rule('.composer')
    expect(capsule).toContain('border-radius: 999px')
    // The surface belongs to the capsule, not to the page behind it.
    expect(capsule).not.toContain('background: var(--color-bg);')
    // Inset by margin, so the gap around the pill is page background and the
    // safe-area clearance survives.
    expect(capsule).toContain('var(--safe-bottom)')
  })

  it('drops the field own surface inside the capsule', () => {
    expect(rule('.composer > .composer-input')).toContain('background: transparent')
    expect(rule('.composer > .composer-input')).toContain('border-radius: 999px')
    // The bare class stays a usable form field (`TaskDetailScreen` reuses it on
    // a card, where an invisible box would disappear).
    expect(rule('.composer-input')).toContain('background: var(--color-bg-elevated)')
  })

  it('keeps the visual circle at 38 so the field beside it is not off-centre', () => {
    // `button { min-width/min-height: var(--touch-min) }` (44px) makes the
    // circles the tallest children of a `flex-end` row, which bottom-aligns the
    // 38px field next to them — measured on device as the draft sitting 3px
    // low and the pill standing 6px too tall.
    const circles = APP_CSS.match(
      /\.composer-send,\s*\.composer-address,\s*\.composer-settings\s*\{[^}]*\}/,
    )
    expect(circles, 'the shared circle rule exists').not.toBeNull()
    expect(circles![0]).toContain('min-height: 38px')
    expect(circles![0]).toContain('min-width: 38px')
    // 38 visual + 5px pill padding on both sides: the row is 48, not 54.
    expect(rule('.composer')).toContain('padding: 5px')
  })

  it('centres the draft instead of leaving it to a fractional line height', () => {
    const field = rule('.composer > .composer-input')
    // 8 + 22 + 8 = the 38px circle beside it: the line box IS the content box,
    // so no fractional `line-height: 1.4` can push the glyph down.
    expect(field).toContain('line-height: 22px')
    expect(field).toContain('padding: 8px 6px')
    expect(field).toContain('display: block')
  })

  it('paints no second frame when the field is focused', () => {
    // The WebView's own focus ring (`-webkit-focus-ring-color`) landed a hair
    // inside the pill, so the row read as double-bordered while typing.
    expect(rule('.composer > .composer-input')).toContain('outline: none')
    const focus = APP_CSS.match(/\.composer > \.composer-input:focus[^{]*\{[^}]*\}/)
    expect(focus, 'the focus state is stated explicitly').not.toBeNull()
    expect(focus![0]).toContain('outline: none')
    expect(focus![0]).toContain('box-shadow: none')
  })

  it('gives both ends the same 38px circle and keeps the 44px touch target', () => {
    const circle = APP_CSS.match(
      /\.composer-send,\s*\n\.composer-address,\s*\n\.composer-settings\s*\{[^}]*\}/,
    )
    expect(circle, 'the three composer controls share one geometry').not.toBeNull()
    expect(circle![0]).toContain('width: 38px')
    expect(circle![0]).toContain('height: 38px')
    expect(circle![0]).toContain('border-radius: 50%')
    // Apple HIG: the visual circle is 38px, the target is not.
    expect(APP_CSS).toMatch(/\.composer-send::after[\s\S]{0,120}inset: -3px/)
  })

  it('separates the two ends by fill only', () => {
    // Primary: the ink circle (desktop's `bg-text` + `text-bg`).
    expect(rule('.composer-send')).toContain('background: var(--color-label)')
    // Secondary: a translucent lift off the pill, no border of its own. The
    // fill is the quiet-fill token — the literal it used to carry was one of
    // ten hand-typed greys in the sheet (`--color-fill`, `styles/tokens.css`).
    const secondary = rule('.composer-address')
    expect(secondary).toContain('background: var(--color-fill)')
    expect(TOKENS).toMatch(/--color-fill:\s*rgba\(120, 120, 128, 0\.16\)/)
    expect(secondary).not.toContain('1px solid')
  })

  it('dims the ink circle when it is disabled — never repaints it grey', () => {
    // Desktop parity: `composerSendButton` keeps `bg-text text-bg` and only the
    // toolbar's `disabled:opacity-50` changes. The grey fill mobile used to
    // paint here was a third tone the composer has no place for, and it made
    // the button read as inert in light mode and as a bright blob in dark.
    const disabled = rule('.composer-send:disabled')
    expect(disabled).toContain('opacity: 0.5')
    expect(disabled).not.toMatch(/background|(^|;)\s*color/)
  })

  it('leaves send enabled while the composer is empty', () => {
    // `composerButtonState`: an empty click is a silent no-op, so the draft
    // length must not be one of the button's gates — that is what kept the
    // circle grey (and now dimmed) in the common case.
    const row = readFileSync(resolve(__dirname, '..', 'components', 'Composer.tsx'), 'utf8')
    const at = row.indexOf('className="composer-send"')
    expect(at, 'the shared row renders the send circle').toBeGreaterThan(-1)
    expect(row.slice(at, at + 400), 'gates send on the draft').not.toMatch(
      /draft\.trim\(\)|!canSend|hasDraft/,
    )
  })

  it('all four chat surfaces render the ONE composer row', () => {
    // Four copies had drifted (only three had a leading button, none could
    // stop a turn) — the row is shared now, so a button added to one is added
    // to all of them.
    for (const screen of [
      'GroupChatScreen',
      'AgentChatScreen',
      'UserChatScreen',
      'ChatDetailScreen',
    ]) {
      const src = readFileSync(resolve(__dirname, '..', 'screens', 'chat', `${screen}.tsx`), 'utf8')
      expect(src, `${screen} renders the shared row`).toContain('<Composer')
      expect(src, `${screen} keeps no private copy`).not.toContain('className="composer-input"')
    }
  })
})