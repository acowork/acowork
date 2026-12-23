/**
 * The tab bar and the navigation bar are each allowed ONE implementation.
 *
 * Both drifted the same way: a screen needed a switcher (or a back affordance),
 * hand-rolled it with `<button>`s, and the app ended up with three tab styles
 * and two kinds of "back". Nothing in CSS or TypeScript stops the fourth, so
 * the guard is the source itself — the dead class names may not come back, and
 * every screen that switches sections goes through the one primitive.
 */
import { readFileSync, readdirSync, statSync } from 'node:fs'
import { resolve } from 'node:path'
import { describe, expect, it } from 'vitest'

const SRC = resolve(__dirname, '..')
const CSS = ['styles/app.css', 'styles/mobile.css'].map(
  (f) => [f, readFileSync(resolve(SRC, f), 'utf8')] as const,
)

/** Every .tsx under src, tests excluded. */
function sources(): string[] {
  const out: string[] = []
  const walk = (dir: string) => {
    for (const name of readdirSync(dir)) {
      const p = resolve(dir, name)
      if (statSync(p).isDirectory()) {
        if (name !== '__tests__') walk(p)
      } else if (name.endsWith('.tsx')) out.push(p)
    }
  }
  walk(SRC)
  return out
}

/** Path separators normalised so the exclusions below read the same on Windows. */
const rel = (p: string) => p.replace(/\\/g, '/')

const DEAD = ['.board-nav', '.board-chip', '.board-chip-n', '.drawer-tabs', '.drawer-tab', '.logout-btn']

describe('tab vocabulary', () => {
  it('keeps the hand-rolled switchers dead', () => {
    for (const [file, sheet] of CSS) {
      // Comments may name a dead class (they explain why it is gone); a rule
      // for it is the regression.
      const rules = sheet.replace(/\/\*[\s\S]*?\*\//g, '')
      for (const dead of DEAD) {
        expect(rules, `${file} still styles ${dead}`).not.toMatch(
          new RegExp(`${dead.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}(?![\\w-])\\s*[,{:]`),
        )
      }
    }
    for (const p of sources()) {
      const src = readFileSync(p, 'utf8')
      for (const dead of DEAD) {
        expect(src, `${p} still uses ${dead}`).not.toContain(dead.slice(1))
      }
    }
  })

  it('routes every section switcher through the one primitive', () => {
    // The three surfaces that switch sections, and only these may own a tablist.
    const users = ['screens/projects/BoardScreen.tsx', 'screens/chat/AgentDrawer.tsx', 'screens/settings/Screens.tsx']
    for (const file of users) {
      const src = readFileSync(resolve(SRC, file), 'utf8')
      expect(src, `${file} must use the shared Segmented control`).toContain("from '../../components/Segmented'")
    }
    // A screen that paints its own tablist is the drift this pins. `App.tsx`'s
    // bottom bar is a different control (a tab BAR, not a segmented switcher).
    for (const p of sources()) {
      if (rel(p).endsWith('components/Segmented.tsx') || rel(p).endsWith('App.tsx')) continue
      const src = readFileSync(p, 'utf8')
      expect(src, `${p} hand-rolls a tablist`).not.toContain('role="tablist"')
    }
  })

  it('paints the selection with one thumb, not with a background per label', () => {
    const app = CSS[0]?.[1] ?? ''
    expect(app).toMatch(/\.segmented-thumb\s*\{[^}]*background:\s*var\(--color-control\)/)
    // The label itself must stay transparent, or two thumbs fight on selection.
    const item = app.slice(app.indexOf('.segmented-item {'), app.indexOf('.segmented-count'))
    expect(item).toMatch(/background:\s*none/)
  })

  it('stops the ink before the capsule edge when the row scrolls', () => {
    const app = CSS[0]?.[1] ?? ''
    // The capsule clips: a label that runs out is cut by the curve, not by a
    // hard rectangle.
    const track = app.slice(app.indexOf('.segmented {'), app.indexOf('.segmented-scroll {'))
    expect(track, 'the capsule does not clip its own contents').toMatch(/overflow:\s*hidden/)
    // And the scroller keeps its distance from that curve.
    const scroll = app.slice(
      app.indexOf('.segmented-scroll {'),
      app.indexOf('.segmented-scroll::-webkit-scrollbar'),
    )
    expect(scroll, 'the track must not be the scroller: the mask would eat the capsule').toBeTruthy()
    // The thumb has to be able to reach the capsule's inner edge. An inline
    // padding on the scroller stops it 10px short and shows a crescent of track
    // beside the selected tab — the mask is what keeps the ink off the curve.
    expect(scroll, '.segmented-scroll inset: the thumb cannot sit flush').not.toMatch(/padding-inline/)
    expect(scroll).toMatch(/overflow-x:\s*auto/)
    for (const cls of ['.segmented-scroll.is-fade-start {', '.segmented-scroll.is-fade-end {']) {
      const at = app.indexOf(cls)
      expect(at, `${cls} is missing`).toBeGreaterThan(-1)
      const body = app.slice(at, app.indexOf('}', at))
      expect(body, `${cls} does not dissolve its edge`).toContain('mask-image')
      expect(body).toContain('18px')
    }
  })
})

describe('navigation bar', () => {
  it('gives every sub-screen the icon back button', () => {
    for (const p of sources()) {
      if (rel(p).endsWith('components/NavBar.tsx')) continue
      const src = readFileSync(p, 'utf8')
      expect(src, `${p} hand-rolls the navbar back button`).not.toContain('navbar-back')
    }
    // The screens that can be popped must render <NavBar … onBack.
    for (const file of [
      'screens/projects/BoardScreen.tsx',
      'screens/projects/TaskDetailScreen.tsx',
      'screens/docs/DocReadScreen.tsx',
      'screens/docs/DocReviewScreen.tsx',
      'screens/docs/DocRequestScreen.tsx',
      'screens/settings/Screens.tsx',
    ]) {
      const src = readFileSync(resolve(SRC, file), 'utf8')
      expect(src, `${file} has no NavBar`).toMatch(/<NavBar[\s\S]{0,160}onBack/)
    }
  })
})
