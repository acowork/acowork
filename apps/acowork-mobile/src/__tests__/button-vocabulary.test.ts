/**
 * ONE button visual across the mobile app: the chat composer's.
 *
 * Why this is a test and not a style note: the drift is invisible in review —
 * each new dialog shipped its own bordered, small-radius button and the app
 * ended up looking assembled from several kits (a permission prompt's 12px
 * outlined rectangle next to the composer's pill). The shape is therefore a
 * contract: pill ends, a fill, no frame.
 *
 * jsdom applies no stylesheet, so the CSS source is the spec — same approach as
 * `composer-capsule.test.ts` and `bubble-shape.test.ts`.
 */
import { describe, expect, it } from 'vitest'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'

const __dirname = dirname(fileURLToPath(import.meta.url))
const read = (name: string) => readFileSync(resolve(__dirname, '..', 'styles', name), 'utf8')
const APP = read('app.css')
const MOBILE = read('mobile.css')

/** The declarations of one exact selector, e.g. `.btn` (not `.btn-solid`). */
function block(css: string, selector: string): string | null {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const m = css.match(new RegExp(`(?:^|\\n)${escaped}\\s*\\{([^}]*)\\}`))
  return m?.[1] ?? null
}

/** The declarations of a control, wherever it is declared. */
function decls(selector: string): string {
  for (const sheet of [APP, MOBILE]) {
    const found = block(sheet, selector)
    if (found) return found
  }
  throw new Error(`${selector} has no rule in app.css or mobile.css`)
}

/** The value of one declaration, `null` when the rule does not state it. */
function value(declarations: string, property: string): string | null {
  const m = declarations.match(new RegExp(`(?:^|;|\\s)${property}:\\s*([^;]+);`))
  return m?.[1]?.trim() ?? null
}

/** Every control that is a BUTTON or a button-shaped token. */
const BUTTONS = [
  '.btn',
  '.btn-solid',
  '.btn-accent',
  '.review-btn',
  '.logout-btn',
  '.boot-primary',
  '.boot-secondary',
  '.segmented-item',
  '.drawer-tab',
  '.board-chip',
  '.question-option',
  '.chat-sheet-option',
  '.chat-sheet-send',
  '.chat-block-continue',
  '.chat-block-hole-action',
  '.chat-attachment-chip',
  '.chat-scroll-pill',
]

/** Text fields wear the same pill: the composer set that shape, and a search
 *  box with 8px corners next to it is the same drift in a different control. */
const FIELDS = ['.searchbar-input', '.search-input', '.boot-input', '.chat-sheet-input']

describe('button vocabulary', () => {
  it('shapes every button as the composer’s pill', () => {
    for (const selector of BUTTONS) {
      // Tones (`.btn-*`) inherit the base's radius; the round icon button and
      // the corner pill state theirs.
      if (selector.startsWith('.btn-')) continue
      const radius = value(decls(selector), 'border-radius')
      expect(radius, `${selector} states a radius`).toBeDefined()
      expect(
        ['var(--radius-pill)', '50%'].includes(radius!),
        `${selector} is fully round (got ${radius})`,
      ).toBe(true)
    }
  })

  it('never draws a frame around a button', () => {
    for (const selector of BUTTONS) {
      // A tone inherits `.btn`'s frame declaration; only the shape states it.
      if (selector.startsWith('.btn-')) continue
      const declarations = decls(selector)
      const border = value(declarations, 'border')
      // `border: none` / `border: 0` is how the shape is stated; anything else
      // here is the outline this test exists to keep out.
      expect(border, `${selector} must state border: none`).toBeTruthy()
      expect(border, `${selector} has a frame`).toMatch(/^(?:none|0(?:px)?)$/)
      expect(declarations, `${selector} has no border-* side`).not.toMatch(
        /border-(?:top|right|bottom|left|width|style|color)\s*:/,
      )
    }
  })

  it('fills every button — the fill is the affordance', () => {
    for (const selector of BUTTONS) {
      // `.btn` is the shape; its tones carry the fill, and every other control
      // states its own.
      if (['.btn', '.segmented-item', '.drawer-tab'].includes(selector)) continue
      const background = value(decls(selector), 'background')
      expect(background, `${selector} states a background`).toBeTruthy()
      expect(background, `${selector} is filled`).not.toMatch(/^(?:none|transparent)$/)
    }
  })

  it('shapes the search and form fields as the same pill', () => {
    for (const selector of FIELDS) {
      const declarations = decls(selector)
      expect(value(declarations, 'border-radius'), `${selector} is round`).toBe(
        'var(--radius-pill)',
      )
      // The fill is the affordance here too; a frame would be a second shape.
      expect(value(declarations, 'border'), `${selector} has no frame`).toMatch(
        /^(?:none|0(?:px)?)$/,
      )
    }
  })

  it('keeps the small radii out of the button family', () => {
    // The measured drift: permission prompts and menu buttons at 8–12px.
    for (const selector of BUTTONS) {
      const radius = value(decls(selector), 'border-radius')
      if (!radius) continue
      expect(radius, `${selector} radius`).not.toMatch(/^(?:var\(--radius-(?:sm|md)\)|\d+px)$/)
    }
  })
})