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

  it('turns every card shadow off in flat mode, in both scopes', () => {
    // Appearance → Card style: flat. `:root.card-flat .card-lift` is three
    // classes to `.dark .card-lift`'s two, so ONE rule covers light and dark —
    // a `:root.dark.card-flat` twin would mean the specificity argument broke.
    expect(STYLES).toMatch(/:root\.card-flat \.card-lift\s*\{[^}]*box-shadow: none/)
    // The side-pane seam shadows go too — they are the shell's drop shadows.
    expect(STYLES).toMatch(/:root\.card-flat \.pane-seam\s*\{[^}]*box-shadow: none/)
    // Same for the dialog navs' seam (settings, bot panels).
    expect(STYLES).toMatch(/:root\.card-flat \.pane-shadow-right\s*\{[^}]*box-shadow: none/)
    expect(STYLES).not.toMatch(/card-flat\.dark|\.dark\.card-flat/)
  })

  it('gives the content card a face, not the plane colour', () => {
    // The face is its OWN token (`--color-card-face`), so "how bright is a
    // card" is one number per pack. It deliberately is not `panel-inset` (the
    // brightest step, which the chat bubble keeps) and not `panel-block` (which
    // also paints header bands and embedded blocks, so tuning it moves chrome).
    expect(cardSurface).toContain('card-lift')
    expect(cardSurface).toContain('bg-card-face')
    expect(cardSurface).not.toMatch(/bg-panel-inset|bg-black\/\[0\.04\]/)
  })

  it('declares the card face in both scopes of every pack', () => {
    for (const file of readdirSync(THEMES_DIR).filter((f) => f.endsWith('.css'))) {
      const css = readFileSync(resolve(THEMES_DIR, file), 'utf8')
      const light = css.slice(css.indexOf(`:root.theme-${file.slice(0, -4)} {`))
      const dark = css.slice(css.indexOf(`:root.theme-${file.slice(0, -4)}.dark {`))
      expect(light, `${file}: light --color-card-face`).toMatch(/--color-card-face:\s*hsl/)
      expect(dark, `${file}: dark --color-card-face`).toMatch(/--color-card-face:\s*hsl/)
    }
  })

  it('keeps every pack plane one step under that face', () => {
    // `--color-page-bg` used to equal the face in the default pack: a white card
    // on a white home plane, 0 points of fill contrast, and a 4% shadow with
    // nothing to fall onto. The relation is the design decision, so it is pinned
    // per pack rather than trusted to one file.
    // The floor is 2, not 3: at 3 the card face had to stay at 98% while the
    // plane sat at 95%, and the transcript cards beside it read as a different
    // material. Two points of fill plus the `card-lift` drop is what actually
    // reads on a matte screen; 0–1 is the "invisible card" bug this test exists
    // for, so that stays banned.
    for (const file of readdirSync(THEMES_DIR).filter((f) => f.endsWith('.css'))) {
      const css = readFileSync(resolve(THEMES_DIR, file), 'utf8')
      const face = lightness(firstValue(css, '--color-card-face'))
      const plane = lightness(firstValue(css, '--color-page-bg'))
      expect(plane, `${file}: page plane (${plane}%) must sit under the card face (${face}%)`)
        .toBeLessThanOrEqual(face - 2)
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
    // A task is the payload of its column, so it wears the same face as every
    // other raised object — the earlier "quieter rung" for repeated cards is
    // what made a task card and a chat bubble look like two materials.
    expect(read('views', 'pm', 'TaskCard.tsx'), 'task card floats').toContain(
      'cardSurface',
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
    expect(canvas, 'editor node floats').toContain('bg-card-face card-lift')
    // The palette is a PANE of the editor, not a second nav rail: it sits on
    // the page plane (96%) and its rows float on the node face (100%) — at
    // `right-panel` (92%) it welded into the app nav and read as one field.
    expect(canvas, 'palette rail is a pane, not the nav').toContain('bg-page-bg')
    expect(canvas, 'palette rows float').toContain(
      'bg-card-face card-lift',
    )
    // A palette row and a canvas node are the SAME object before and after the
    // drop, so they must agree on face AND corner — the row used to be 12px
    // while the node (and the drag ghost) were 14px, so the card visibly
    // changed shape mid-drag.
    const raised = canvas.match(/rounded-\[14px\] bg-card-face card-lift/g) ?? []
    expect(raised.length, 'node face + corner shared by palette row and node').toBeGreaterThanOrEqual(2)
    expect(run, 'run plane is the page').toContain('inset-0 flex flex-col bg-page-bg')
    expect(run, 'run node floats').toContain("bg-card-face text-text card-lift")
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

  it('lifts the settings card and keeps its rows flat', () => {
    // Settings / Bot Setup carry the same ladder as the main window: the
    // section body is the shared card (face + shadow), and what stays inside
    // it is chrome — rows separated by hairlines, never a second float.
    // Two stacked lifts would say nothing, which is why the nested blocks
    // (`SettingsRow` / `SettingsBlock`) paint no surface at all.
    const section = read('components', 'settings', 'SettingsSection.tsx')
    expect(section, 'the section body is the shared card').toContain(
      'bg-card-face card-lift',
    )
    expect(section, 'the section body is not a wash any more').not.toContain(
      'rounded-[14px] bg-black/[0.04]',
    )
    // Rows/blocks: hairline separators only, no fill of their own.
    const rows = section.match(/border-t border-black\/\[0\.04\]/g) ?? []
    expect(rows.length, 'two chrome rows keep their hairline').toBe(2)
    expect(section, 'no nested fill inside the card').not.toMatch(
      /className=\{cn\(\s*"border-t[^"]*bg-/,
    )
  })

  it('puts the settings dialogs on the same ladder as the window', () => {
    // The Bug: both dialogs painted their content column `bg-modal-surface`
    // (100, the brightest rung in the pack) and their section card a 4% wash —
    // so the card was DARKER than the plane it floated on and the ladder was
    // inverted inside the very surfaces that carry the app's card grammar.
    // Now the dialogs read rail → plane → face, like the main window.
    const dialogs = [
      ['SettingsPage', read('components', 'settings', 'SettingsPage.tsx')],
      ['AgentPanelsDialog', read('components', 'right-panel', 'AgentPanelsDialog.tsx')],
    ] as const
    for (const [name, src] of dialogs) {
      expect(src, `${name}: content column sits on the plane`).toContain(
        'flex-1 flex-col overflow-hidden bg-page-bg',
      )
      expect(src, `${name}: the nav stays the rail`).toContain('bg-nav-surface')
      expect(src, `${name}: no white wall behind the cards`).not.toContain('bg-modal-surface')
    }
    // The setup dialog re-hosts panels that paint themselves `bg-right-panel`
    // (the rail tone). Inside a dialog that body is content, so the token must
    // land on the plane — otherwise the cards sit on 92 and float 5 points.
    expect(STYLES).toMatch(
      /\.dialog-panel-surface\s*\{\s*--color-right-panel:\s*var\(--color-page-bg\);\s*\}/,
    )
  })
})
