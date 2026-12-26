/**
 * The elevation ladder, pinned at the two ends that keep getting confused.
 *
 * A content card sits ON a pane, so it gets an opaque face and the shared lift
 * (`--shadow-card`, mobile's two layers). A nested sub-surface is a hole IN a
 * surface, so it stays a wash and wears no shadow — a shadow under a
 * translucent well reads as dirt, and two floats stacked read as nothing
 * floating. The home views used to hand-roll the wash card four times; this
 * pins them to the one `cardSurface` instead.
 *
 * jsdom applies no stylesheet, so the source IS the spec (as in
 * `surfaceLadder.test.ts`).
 */
import { describe, expect, it } from 'vitest'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'
import { cardSurface } from '../lib/ui-styles'

const __dirname = dirname(fileURLToPath(import.meta.url))
const read = (...parts: string[]) =>
  readFileSync(resolve(__dirname, '..', ...parts), 'utf8').replace(/\r\n/g, '\n')
const STYLES = read('styles', 'globals.css')

describe('the card elevation step', () => {
  it('is a token pair, flipped by .dark', () => {
    expect(STYLES).toMatch(/\.card-lift\s*\{[^}]*box-shadow: var\(--shadow-card\)/)
    expect(STYLES).toMatch(/\.dark \.card-lift\s*\{[^}]*box-shadow: var\(--shadow-card-dark\)/)
  })

  it('gives the content card the bubble face, not the plane colour', () => {
    // The lift needs a face that is not the plane it sits on. The home panes
    // paint `bg-page-bg` = white, so a `bg-bg` card had 0 points of fill
    // contrast; the transcript's bubble sits ~2.5 points off its plane and
    // reads — so the card wears the same face.
    expect(cardSurface).toContain('card-lift')
    expect(cardSurface).toContain('bg-chat-bubble')
    expect(cardSurface).toContain('dark:bg-panel-block')
    expect(cardSurface).not.toContain('bg-black/[0.04]')
    expect(cardSurface).not.toContain('bg-bg ')
  })

  it('is worn by every home card through cardSurface, never re-declared', () => {
    for (const file of [
      ['views', 'doc', 'LibraryLanding.tsx'],
      ['views', 'pm', 'ProjectsHome.tsx'],
      ['views', 'pm', 'WorkflowsHome.tsx'],
      ['components', 'apps', 'AppsHome.tsx'],
      ['views', 'pm', 'PmDashboard.tsx'],
    ]) {
      const src = read(...file)
      expect(src, `${file[file.length - 1]} uses the shared card`).toContain('cardSurface')
      expect(src, `${file[file.length - 1]} states a wash card`).not.toMatch(
        /rounded-\[14px\] bg-black\/\[0\.04\]/,
      )
    }
  })

  it('leaves the nested sub-surfaces as washes', () => {
    // Inside a pane these are the second level; lifting them would put two
    // floats on top of each other and the ladder would say nothing.
    for (const file of [
      ['components', 'settings', 'SettingsSection.tsx'],
      ['views', 'doc', 'LibraryOverview.tsx'],
    ]) {
      const src = read(...file)
      expect(src, `${file[file.length - 1]} stays a well`).toContain('bg-black/[0.04]')
      expect(src, `${file[file.length - 1]} floats nowhere`).not.toContain('card-lift')
    }
  })
})
