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
    }
    // A task is the payload of its column and the rail's switch pill already
    // floats — but it is a REPEATED card inside a 92% panel, so it takes the
    // quieter rung (98%, the pill's own face) rather than the 100% home face.
    expect(read('views', 'pm', 'TaskCard.tsx'), 'task card floats').toContain(
      'cardSurfaceQuiet',
    )
    // None of them may hand-roll the old wash as its TOP level.
    for (const file of [
      ['views', 'doc', 'LibraryLanding.tsx'],
      ['views', 'pm', 'ProjectsHome.tsx'],
      ['views', 'pm', 'WorkflowsHome.tsx'],
      ['components', 'apps', 'AppsHome.tsx'],
      ['views', 'pm', 'PmDashboard.tsx'],
      ['views', 'doc', 'LibraryOverview.tsx'],
    ]) {
      const src = read(...file)
      expect(src, `${file[file.length - 1]} states a wash card`).not.toMatch(
        /rounded-\[14px\] bg-black\/\[0\.04\]/,
      )
    }
    // TaskCard is the one file allowed to keep a wash: it is the SUBTASK
    // level (`depth > 0`), which must not float inside a floating parent.
    const taskCard = read('views', 'pm', 'TaskCard.tsx')
    expect(taskCard, 'subtask level stays a wash').toContain('depth > 0')
    expect(taskCard, 'subtask level keeps the soft fill').toContain('bg-black/[0.04]')
  })

  it('floats the workflow nodes off their plane', () => {
    // The Bug: both workflow canvases painted their nodes as `bg-black/[0.06]`
    // over a `chat-body` (99%) plane — a wash sitting ON a near-white page is
    // DARKER than the page, so the node read as a hole, and the node library
    // rows matched it. The fix is two-sided: the plane drops to `page-bg`
    // (96%), and the node takes the raised face.
    const canvas = read('views', 'pm', 'workflow', 'WorkflowCanvas.tsx')
    const run = read('views', 'pm', 'workflow', 'WorkflowRunView.tsx')
    expect(canvas, 'editor plane is the page, not the chat body').toContain(
      'inset-0 flex bg-page-bg',
    )
    expect(canvas, 'editor node floats').toContain('bg-panel-inset dark:bg-panel-block card-lift')
    // The palette is a PANE of the editor, not a second nav rail: it sits on
    // the page plane (96%) and its rows float on the node face (100%) — at
    // `right-panel` (92%) it welded into the app nav and read as one field.
    expect(canvas, 'palette rail is a pane, not the nav').toContain('bg-page-bg')
    expect(canvas, 'palette rows float').toContain(
      'bg-panel-inset dark:bg-panel-block card-lift',
    )
    // A palette row and a canvas node are the SAME object before and after the
    // drop, so they must agree on face AND corner — the row used to be 12px
    // while the node (and the drag ghost) were 14px, so the card visibly
    // changed shape mid-drag.
    const raised = canvas.match(/rounded-\[14px\] bg-panel-inset dark:bg-panel-block card-lift/g) ?? []
    expect(raised.length, 'node face + corner shared by palette row and node').toBeGreaterThanOrEqual(2)
    expect(run, 'run plane is the page').toContain('inset-0 flex flex-col bg-page-bg')
    expect(run, 'run node floats').toContain('bg-panel-inset text-text dark:bg-panel-block card-lift')
  })

  it('never nests a float inside a float', () => {
    // The Apps home shipped exactly this: the shelf wrapped its tiles in
    // `cardSurface` while the tiles wore `cardSurface` too, so a white card sat
    // in a white capsule and neither had an edge. A group is a title + a
    // footer, not a second surface.
    const apps = read('components', 'apps', 'AppsHome.tsx')
    expect(apps, 'tiles still float').toContain('cardSurface')
    expect(apps, 'the shelf carries no surface of its own').not.toMatch(
      /SOFT_SURFACE_CN|cn\(cardSurface, "px-3 py-3"\)/,
    )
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
