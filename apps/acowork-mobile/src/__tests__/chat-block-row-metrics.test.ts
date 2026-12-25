/**
 * The composer keeps ONE line, and the global touch floor stays the number the
 * rest of the app sizes against.
 *
 * jsdom applies no stylesheet, so the CSS source IS the spec here (same
 * reason as `button-vocabulary.test.ts` and `explore-toggle-header.test.ts`).
 *
 * Why: `button { min-height: var(--touch-min) }` (44px, `tokens.css`) applies
 * to EVERY button, so the floor is stated once here; and a flex row with
 * `align-items: flex-end` puts the TOPS of unequal children out of line — the
 * composer's textarea was 40px against a 44px send button, so the two halves of
 * one control read as two rows.
 */
import { describe, expect, it } from 'vitest'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'

const __dirname = dirname(fileURLToPath(import.meta.url))
const appCss = readFileSync(resolve(__dirname, '..', 'styles', 'app.css'), 'utf8')
const tokensCss = readFileSync(resolve(__dirname, '..', 'styles', 'tokens.css'), 'utf8')

function rule(css: string, selector: string): string {
  const m = css.match(new RegExp(`\\${selector}\\s*\\{[^}]*\\}`))
  expect(m, `${selector} rule exists`).not.toBeNull()
  return m![0]
}

describe('the composer is one row', () => {
  it('the touch floor the global button rule forces really is 44px', () => {
    expect(tokensCss).toContain('--touch-min: 44px')
  })

  it('keeps the field and its two circles on one baseline', () => {
    // `flex-end`, not `center`: a draft that wraps to six lines must grow
    // UPWARD out of the capsule instead of dragging the circles down with it.
    expect(rule(appCss, '.composer')).toContain('align-items: flex-end')
  })

  it('the field is as tall as the circles beside it', () => {
    const inputH = rule(appCss, '.composer-input').match(/min-height:\s*(\d+)px/)
    const circle = appCss.match(
      /\.composer-send,\s*\n\.composer-address,\s*\n\.composer-settings\s*\{[^}]*\}/,
    )
    const sendH = circle?.[0].match(/height:\s*(\d+)px/)
    expect(inputH, 'the composer textarea declares a height').not.toBeNull()
    expect(sendH, 'the composer circle declares a height').not.toBeNull()
    expect(inputH![1]).toBe(sendH![1])
  })
})
