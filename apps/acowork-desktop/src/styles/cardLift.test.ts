/**
 * The elevation ladder, pinned at the two ends that keep getting confused.
 *
 * A content card sits ON a pane, so it gets a face brighter than that pane and
 * the shared lift (`--shadow-card`, mobile's two layers). A nested sub-surface
 * is a hole IN a surface, so it stays a wash and wears no shadow — two floats
 * stacked read as nothing floating. The home views used to hand-roll the wash
 * card four times; this pins them to the one `cardSurface` instead.
 *
 * jsdom applies no stylesheet, so the source IS the spec (as in
 * `surfaceLadder.test.ts`).
 */
import { describe, expect, it } from 'vitest'
import { readFileSync, readdirSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'
import { cardSurface } from '../lib/ui-styles'

const __dirname = dirname(fileURLToPath(import.meta.url))
const read = (...parts: string[]) =>
  readFileSync(resolve(__dirname, '..', ...parts), 'utf8').replace(/\r\n/g, '\n')
const STYLES = read('styles', 'globals.css')
const THEMES_DIR = resolve(__dirname, 'themes')

/** The lightness a pack's colour token ends at (`hsl(h s 96%)`, `white`). */
function lightness(value: string): number {
  if (/^\s*white\s*$/i.test(value)) return 100
  const m = value.match(/([\d.]+)%\s*\)/)
  expect(m, `no lightness found in "${value.trim()}"`).not.toBeNull()
  return parseFloat(m![1]!)
}

/** The first declaration of a token in a pack = its light scope. */
function firstValue(css: string, token: string): string {
  const m = css.match(new RegExp(token + ':\\s*([^;]+);'))
  expect(m, `${token} is declared`).not.toBeNull()
  return m![1]!
}

describe('the card elevation step', () => {
  it('is a token pair, flipped by .dark', () => {
    expect(STYLES).toMatch(/\.card-lift\s*\{[^}]*box-shadow: var\(--shadow-card\)/)
    expect(STYLES).toMatch(/\.dark \.card-lift\s*\{[^}]*box-shadow: var\(--shadow-card-dark\)/)
  })

  it('gives the content card a face, not the plane colour', () => {
    // `--color-panel-inset` is the brightest step of every pack's ladder, which
    // is what a lifted face has to be; `--color-bg` looked right in the default
    // pack and was 1 point under the plane in the tinted ones.
    expect(cardSurface).toContain('card-lift')
    expect(cardSurface).toContain('bg-panel-inset')
    expect(cardSurface).toContain('dark:bg-panel-block')
    expect(cardSurface).not.toContain('bg-black/[0.04]')
  })

  it('keeps every pack plane one step under that face', () => {
    // `--color-page-bg` used to equal the face in the default pack: a white card
    // on a white home plane, 0 points of fill contrast, and a 4% shadow with
    // nothing to fall onto. The relation is the design decision, so it is pinned
    // per pack rather than trusted to one file.
    for (const file of readdirSync(THEMES_DIR).filter((f) => f.endsWith('.css'))) {
      const css = readFileSync(resolve(THEMES_DIR, file), 'utf8')
      const face = lightness(firstValue(css, '--color-panel-inset'))
      const plane = lightness(firstValue(css, '--color-page-bg'))
      expect(plane, `${file}: page plane (${plane}%) must sit under the card face (${face}%)`)
        .toBeLessThanOrEqual(face - 3)
    }
  })

  it('is worn by every content block that IS the pane, through cardSurface', () => {
    for (const file of [
      ['views', 'doc', 'LibraryLanding.tsx'],
      ['views', 'pm', 'ProjectsHome.tsx'],
      ['views', 'pm', 'WorkflowsHome.tsx'],
      ['components', 'apps', 'AppsHome.tsx'],
      ['views', 'pm', 'PmDashboard.tsx'],
      // The library overview's Contents block is the payload the user opened
      // the pane for — it floats exactly like a home card, on the panel
      // instead of on the page.
      ['views', 'doc', 'LibraryOverview.tsx'],
    ]) {
      const src = read(...file)
      expect(src, `${file[file.length - 1]} uses the shared card`).toContain('cardSurface')
      expect(src, `${file[file.length - 1]} states a wash card`).not.toMatch(
        /rounded-\[14px\] bg-black\/\[0\.04\]/,
      )
    }
  })

  it('leaves the nested sub-surfaces as washes', () => {
    // The line is payload vs chrome: a block that GROUPS controls stays a
    // well, because lifting it would stack two floats and the ladder would
    // say nothing. Rows inside a lifted card are hairlines, never cards.
    for (const file of [
      ['components', 'settings', 'SettingsSection.tsx'],
    ]) {
      const src = read(...file)
      expect(src, `${file[file.length - 1]} stays a well`).toContain('bg-black/[0.04]')
      expect(src, `${file[file.length - 1]} floats nowhere`).not.toContain('card-lift')
    }
  })
})
