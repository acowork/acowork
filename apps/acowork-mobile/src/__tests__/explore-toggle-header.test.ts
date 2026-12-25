/**
 * An explore run's header is ONE line, always.
 *
 * jsdom applies no stylesheet, so the CSS source IS the spec here (same
 * reason as `button-vocabulary.test.ts`).
 *
 * Why: the header row is a flex row whose items were sized by their content.
 * A flex item without `min-width: 0` shrinks to its MIN-content width, so a
 * long run name wrapped onto several lines — the header then grew TALLER as
 * the window got NARROWER. The fix is the same one the desktop card got: the
 * items may shrink past their content (`min-width: 0`) and the text shortens
 * with an ellipsis (`text-overflow: ellipsis` + `white-space: nowrap`)
 * instead of wrapping.
 */
import { describe, expect, it } from 'vitest'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'

const __dirname = dirname(fileURLToPath(import.meta.url))
const appCss = readFileSync(resolve(__dirname, '..', 'styles', 'app.css'), 'utf8')

function rule(selector: string): string {
  const m = appCss.match(new RegExp(`\\${selector}\\s*\\{[^}]*\\}`))
  expect(m, `${selector} rule exists in app.css`).not.toBeNull()
  return m![0]
}

describe('an explore run header never wraps', () => {
  it('the header is a flex row', () => {
    expect(rule('.explore-toggle')).toContain('display: flex')
  })

  // Desktop draws an explore run as a LINE of the transcript (`bg-transparent`
  // + a hover wash), never as a filled card. Mobile had given it a filled
  // surface, which made one tool run read as a separate message; these three
  // rules keep it flat, and `:active` is this platform's stand-in for hover.
  it('paints no surface of its own', () => {
    expect(rule('.explore-toggle')).toContain('background: transparent')
    expect(rule('.explore-body')).toContain('background: transparent')
    expect(appCss).toContain('.explore-toggle:active')
  })

  it('the label shrinks and shortens with an ellipsis', () => {
    const label = rule('.explore-toggle-label')
    expect(label).toContain('min-width: 0')
    expect(label).toContain('overflow: hidden')
    expect(label).toContain('text-overflow: ellipsis')
    expect(label).toContain('white-space: nowrap')
    // It may shrink, but it must not grow past the room the summary needs.
    expect(label).not.toMatch(/flex:\s*1/)
  })

  it('the summary truncates the same way', () => {
    const summary = rule('.explore-toggle-summary')
    expect(summary).toContain('min-width: 0')
    expect(summary).toContain('overflow: hidden')
    expect(summary).toContain('text-overflow: ellipsis')
    expect(summary).toContain('white-space: nowrap')
  })
})
