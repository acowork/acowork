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
    // Secondary: a translucent lift off the pill, no border of its own.
    const secondary = rule('.composer-address')
    expect(secondary).toContain('#78788033')
    expect(secondary).not.toContain('1px solid')
  })
})