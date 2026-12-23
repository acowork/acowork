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
import { readFileSync, readdirSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'

const __dirname = dirname(fileURLToPath(import.meta.url))
const read = (name: string) => readFileSync(resolve(__dirname, '..', 'styles', name), 'utf8')
/** Comments are not selectors: a prose mention of `.chat-newpill` above a rule
 *  would otherwise be read as part of that rule's selector list. */
const strip = (css: string) => css.replace(/\/\*[\s\S]*?\*\//g, '')
const APP = strip(read('app.css'))
const MOBILE = strip(read('mobile.css'))
const TOKENS = strip(read('tokens.css'))

/** The declarations of a control, wherever it is declared. A control's shape
 *  and its tone/size can sit in different rules (the pill family shares one
 *  height rule), so every exact match is merged — the first one alone would
 *  make a shared rule shadow the real one. */
function decls(selector: string): string {
  const found: string[] = []
  for (const sheet of [APP, MOBILE]) {
    const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
    for (const m of sheet.matchAll(new RegExp(`(?:^|\\n)([^{}]*${escaped}[^{}]*)\\{([^{}]*)\\}`, 'g'))) {
      const sel = m[1] ?? ''
      const body = m[2] ?? ''
      if (sel.split(',').some((s) => s.trim() === selector)) found.push(body)
    }
  }
  if (!found.length) throw new Error(`${selector} has no rule in app.css or mobile.css`)
  return found.join(';')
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
  '.btn-danger',
  '.btn-success',
  '.review-btn',
  '.boot-primary',
  '.boot-secondary',
  '.segmented-item',
  '.question-option',
  '.chat-sheet-option',
  '.chat-sheet-send',
  '.chat-block-continue',
  '.chat-block-hole-action',
  '.chat-attachment-chip',
  '.chat-scroll-pill',
  '.chat-ref-chip',
  '.chat-newpill',
  '.row-action',
]

/** Text fields wear the same pill: the composer set that shape, and a search
 *  box with 8px corners next to it is the same drift in a different control. */
const FIELDS = [
  '.searchbar-input',
  '.search-input',
  '.boot-input',
  '.chat-sheet-input',
  '.question-answer .input-field',
]

/** The compact pill family: label-sized, with the 44px floor paid by an
 *  invisible expander. Rows (`.list-row`, `.menu-row`, `.chat-sheet-option`) and
 *  full-width CTAs (`.boot-primary`, `.btn-block`, the 44px icon circle
 *  `.chat-scroll-pill`) are a line tall by design and are NOT in this list. */
const PILLS = [
  '.btn',
  '.review-btn',
  '.chat-newpill',
  '.chat-sheet-send',
  '.chat-block-continue',
  '.chat-block-hole-action',
  '.question-option',
  '.chat-ref-chip',
  '.chat-attachment-chip',
]

/** Every declaration block whose selector list names this class (or pseudo). */
function rulesFor(className: string): string[] {
  const out: string[] = []
  for (const sheet of [APP, MOBILE, TOKENS]) {
    for (const m of sheet.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
      const escaped = className.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
      const sel = m[1] ?? ''
      const body = m[2] ?? ''
      if (new RegExp(`\\.${escaped}(?![\\w-])`).test(sel)) out.push(body)
    }
  }
  return out
}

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
      // `.btn` is the shape and `.segmented-item` is the tab label — the
      // segmented control's fill is its thumb, one measured object the whole
      // control shares, not a background per segment.
      if (['.btn', '.segmented-item'].includes(selector)) continue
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

  it('keeps the text-only button classes out of the sheets', () => {
    // The drift this pins: a screen invents a bare-word "link" for its action
    // (`retry-link`, `drawer-close`, the panel's own `pm-btn`), the contract
    // never sees it because the class is new, and the app grows a fourth kit.
    // The fix is never "restyle the link" — the action takes a pill.
    const sources = [
      'screens/projects/TaskDetailScreen.tsx',
      'screens/chat/ChatDetailScreen.tsx',
      'screens/chat/AgentDrawer.tsx',
      'components/ExploreBlock.tsx',
      'components/GroupPanelSheets.tsx',
    ]
    for (const file of sources) {
      const src = readFileSync(resolve(__dirname, '..', file), 'utf8')
      for (const dead of ['retry-link', 'drawer-close', 'pm-btn', 'row-title tint']) {
        expect(src, `${file} still uses the text button .${dead}`).not.toContain(dead)
      }
    }
  })

  it('sizes every pill to its label and pays the touch floor invisibly', () => {
    // The measured complaint: a 13px label inside a 44px capsule is two thirds
    // empty. The family therefore takes `--pill-h` / `--pill-h-sm`, and each one
    // extends its hit box with `::after` so the finger keeps its 44px. A pill
    // that grows back to the touch floor, or that loses its expander, breaks one
    // half of that bargain — both are checked here.
    for (const selector of PILLS) {
      const cls = selector.slice(1)
      const heights = rulesFor(cls)
        .flatMap((body) =>
          [...body.matchAll(/(?:^|;|\s)(?:min-)?height:\s*([^;]+)/g)].map((m) => (m[1] ?? '').trim()),
        )
        .filter((h) => h !== 'auto')
      for (const h of heights) {
        if (selector === '.btn') {
          // `.btn` states the default and `.btn-sm` the compact one.
          expect(h, `${selector} states a pill height`).toMatch(/^var\(--pill-h(?:-sm)?\)$/)
          continue
        }
        expect(h, `${selector} states a pill height, not the touch floor`).toMatch(
          /^var\(--pill-h(?:-sm)?\)$/,
        )
      }
      const expanders = rulesFor(`${cls}::after`)
      expect(expanders.length, `${selector} has no hit-area expander`).toBeGreaterThan(0)
      expect(
        expanders.some((b) => /inset:\s*-(?:5|8)px/.test(b)),
        `${selector} expander never reaches the 44px floor`,
      ).toBe(true)
    }
  })

  it('never lets a control face be the colour of the surface under it', () => {
    // The root cause behind "that is just text": `--color-raised` equals
    // `--color-bg` in light and `--color-composer-bg` in dark, so every control
    // painted with it disappeared on one of the two themes (the logout pill on
    // the white settings page, the segmented thumb on its own track in dark).
    // A control's face is now `--color-control`, a field's is `--color-field`,
    // and `--color-raised` is reserved for the two overlay SURFACES that own it.
    const tokens = readFileSync(resolve(__dirname, '..', 'styles', 'tokens.css'), 'utf8')
    const block = (sel: string) => {
      const at = tokens.indexOf(sel)
      return tokens.slice(at, tokens.indexOf('\n}', at))
    }
    const hex = (body: string, name: string) =>
      body.match(new RegExp(`--${name}:\\s*(#[0-9a-f]{3,8})`))?.[1]?.toLowerCase() ?? null
    for (const [theme, sel] of [
      ['light', ':root {'],
      ['dark', ":root[data-theme='dark'] {"],
    ] as const) {
      const body = block(sel)
      const control = hex(body, 'color-control')
      const field = hex(body, 'color-field')
      expect(control, `${theme}: --color-control missing`).toBeTruthy()
      expect(field, `${theme}: --color-field missing`).toBeTruthy()
      // The thumb must read against its track, the field against the page and
      // against the sheet it is dropped into.
      expect(control, `${theme}: control sinks into the track`).not.toBe(hex(body, 'color-composer-bg'))
      expect(field, `${theme}: field sinks into the page`).not.toBe(hex(body, 'color-bg'))
      expect(field, `${theme}: field sinks into a sheet`).not.toBe(hex(body, 'color-raised'))
      expect(field, `${theme}: field is the control face`).not.toBe(control)
    }
    // And the token may not be used as a control fill any more.
    for (const [file, sheet] of [
      ['app.css', APP],
      ['mobile.css', MOBILE],
    ] as const) {
      for (const m of sheet.replace(/\/\*[\s\S]*?\*\//g, '').matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
        if (!/background:\s*var\(--color-raised\)/.test(m[2] ?? '')) continue
        const selectors = (m[1] ?? '').replace(/\s+/g, ' ').trim()
        expect(
          ['.sheet', '.drawer'].some((s) => selectors === s),
          `${file} paints --color-raised on ${selectors}: a control face, not a surface`,
        ).toBe(true)
      }
    }
  })

  it('never paints a button tone inline at a call site', () => {
    // `style={{ color: 'var(--color-tint)' }}` on a button is the vocabulary
    // being re-invented per screen: the tone belongs in a class the contract
    // can check, not in a prop that only this call site can see.
    const bases = [resolve(__dirname, '..', 'screens'), resolve(__dirname, '..', 'components')]
    const files = bases.flatMap((base) =>
      readdirSync(base, { recursive: true })
        .filter((f) => String(f).endsWith('.tsx'))
        .map((f) => resolve(base, String(f))),
    )
    for (const file of files) {
      const src = readFileSync(file, 'utf8')
      // A window after each `<button`: attributes span lines and contain `=>`,
      // so a tag-shaped regex would stop at the first arrow function.
      const offenders = src
        .split('<button')
        .slice(1)
        .filter((chunk) => /style=\{\{\s*color:/.test(chunk.slice(0, 400)))
      expect(offenders, `${file} sets a button colour inline`).toEqual([])
    }
  })
})