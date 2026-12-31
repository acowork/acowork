/**
 * The v2 surface contract: a GROUPED page with CARDS on it.
 *
 * Why: v1 kept the page white and divided everything with hairlines, so a
 * screen read as a spreadsheet — no object was ever "on" a surface, and the
 * only depth cue was a 0.5px line. v2 moves the page down one step
 * (`--color-page-bg`) and lets the card keep the white, so a list section and
 * a floating field are the same kind of thing: an object lifted off a
 * background by `--shadow-*`. A button is not: its face is a fill
 * (`--color-fill`), no lift. The chrome is the opposite of a card — a frame
 * the page sits inside — and it is painted, not lifted.
 *
 * The contract this pins:
 *   1. Page and card are TWO tokens with two different values, in both themes.
 *      A screen paints the page; a card paints `--color-bg`.
 *   2. A card's edge comes from a shadow token. The elevation ladder lives in
 *      `tokens.css` and every lift in the sheet names one of its steps, so a
 *      hand-typed `0 2px 4px rgba(...)` cannot come back.
 *   3. A hairline survives only INSIDE a card, and at the one boundary that is
 *      not card-against-card: the edge of the chrome. Between two cards there is
 *      a `--card-gap`, never a rule. And a caption binds DOWN — nearer the card
 *      it names than the group that ended above it.
 *   4. A field is sunk, a card is lifted: `--color-field-sunken` with no shadow
 *      against `--color-bg` with `--shadow-1`, so "type here" and "tap this"
 *      can never be the same object. Chrome is neither: it is painted, not
 *      lifted, and carries no radius because it is the frame, not an object.
 *   5. Inside an overlay (`.sheet` / `.drawer`) the card treatment is dropped:
 *      the sheet IS the raised surface, so a white card on a white sheet has
 *      nothing to float off.
 *   6. The chrome is an opaque frame — a solid navbar and a TabBar welded to the
 *      screen edge, each closed by a hairline, nothing scrolling under either —
 *      and a disc that shrank to 36px keeps its 44px floor through the `::after`
 *      expander, so the polish costs the thumb nothing.
 *   7. No colour literal survives in the sheets. `rgba(...)` and `#hex` belong
 *      in `tokens.css`, the one file that decides what a surface is.
 *
 * jsdom applies no stylesheet, so the source IS the spec (as in
 * `button-vocabulary.test.ts` and `composer-capsule.test.ts`).
 */
import { describe, expect, it } from 'vitest'
import { readFileSync, readdirSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'

const __dirname = dirname(fileURLToPath(import.meta.url))
/**
 * The sheets are checked out with CRLF on Windows and a selector list spans
 * lines, so every read is normalised once here rather than at each match.
 */
const read = (rel: string) =>
  readFileSync(resolve(__dirname, '..', rel), 'utf8').replace(/\r\n/g, '\n')

const TOKENS = read('styles/tokens.css')
/** Every `.tsx` under `src/screens` + `src/components`, so a structural rule
 *  can be checked against all call sites instead of a hand-kept list. */
function tsxSources(): string[] {
  const out: string[] = []
  for (const dir of ['screens', 'components']) {
    const walk = (d: string) => {
      for (const e of readdirSync(d, { withFileTypes: true })) {
        const p = resolve(d, e.name)
        if (e.isDirectory()) walk(p)
        else if (e.name.endsWith('.tsx')) out.push(p)
      }
    }
    walk(resolve(__dirname, '..', dir))
  }
  return out
}const APP_CSS = read('styles/app.css')
const MOBILE_CSS = read('styles/mobile.css')

/** The light declarations: `:root` up to the dark block. */
const LIGHT = TOKENS.slice(0, TOKENS.indexOf(":root[data-theme='dark']"))
const DARK = TOKENS.slice(TOKENS.indexOf(":root[data-theme='dark']"))

function rule(css: string, selector: string): string {
  const esc = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  // Anchored at line start: a bare `.list-section` must not match the tail of
  // the `.list-section-toggle[...] + .list-section` rule further down.
  const m = css.match(new RegExp('^' + esc + '\\s*\\{[^}]*\\}', 'm'))
  expect(m, `${selector} rule exists`).not.toBeNull()
  return m![0]
}

/** The value a custom property is declared with, inside one theme block. */
function token(block: string, name: string): string {
  const m = block.match(new RegExp(name + ':\\s*([^;]+);'))
  expect(m, `${name} is declared`).not.toBeNull()
  return m![1]!.trim()
}

describe('the page and the card are two surfaces', () => {
  it('defines both, with different values, in both themes', () => {
    for (const block of [LIGHT, DARK]) {
      expect(token(block, '--color-page-bg')).not.toBe(token(block, '--color-bg'))
    }
  })

  it('paints the page on the containers that paint anything', () => {
    // `.scroll` is absent on purpose: it carries no background and lets the
    // page show through, which is the whole point of moving the page off white.
    for (const sel of ['.screen', '.screen-layer', '.scroll-chat']) {
      expect(rule(APP_CSS, sel), `${sel} paints the page`).toContain(
        'background: var(--color-page-bg)',
      )
    }
  })

  it('paints the card face on a card', () => {
    expect(rule(APP_CSS, '.list-section')).toContain('background: var(--color-bg)')
    expect(rule(APP_CSS, '.list-row')).toContain('background: var(--color-bg)')
  })

  it('orders the surfaces by role, and gives dark a step as legible as light', () => {
    // Dark cannot spend a shadow to state an edge — a black drop under a
    // near-black card is nothing — so its card has to clear the page in COLOUR.
    // The old pair was 10 -> 13 while light ran 241 -> 255: cards merged into
    // the page. One order now holds in both: page, sunken field, card, sheet.
    const lum = (hex: string): number => {
      const m = hex.match(/^#([0-9a-f]{6})$/i)
      expect(m, `${hex} is a hex colour`).not.toBeNull()
      const n = parseInt(m![1]!, 16)
      return n >> 16 // these are neutral surfaces; the red channel is the step
    }
    const v = (block: string, name: string) => lum(token(block, name))
    for (const block of [LIGHT, DARK]) {
      expect(v(block, '--color-page-bg'), 'page sits under the card')
        .not.toBe(v(block, '--color-bg'))
      expect(v(block, '--color-field-sunken'), 'a field sits under the card face')
        .toBeLessThan(v(block, '--color-bg'))
      expect(v(block, '--color-bg'), 'a sheet is never below a card')
        .toBeLessThanOrEqual(v(block, '--color-raised'))
    }
    expect(v(DARK, '--color-bg') - v(DARK, '--color-page-bg'))
      .toBeGreaterThanOrEqual(v(LIGHT, '--color-bg') - v(LIGHT, '--color-page-bg'))
    // Inside an overlay the rows go flat with the section: the card face is a
    // step under the sheet, so painting it would stripe the sheet with its own list.
    expect(rule(APP_CSS, '.sheet .list-row,\n.drawer .list-row')).toContain('background: transparent')
  })
})

describe('elevation is a token ladder', () => {
  it('declares the steps in light and re-declares them in dark', () => {
    for (const name of ['--shadow-1', '--shadow-2', '--shadow-3', '--shadow-float']) {
      expect(token(LIGHT, name), `${name} in light`).toContain('rgba(')
      // Dark: a black shadow on a near-black page buys nothing, so every step
      // carries an inset ring — that ring is what states the edge.
      expect(token(DARK, name), `${name} in dark`).toContain('inset')
    }
    // The drawer's lift is the one directional step: it slides in from the
    // left, so the shadow leaves that side and no other.
    expect(token(LIGHT, '--shadow-drawer')).toMatch(/^-8px/)
    expect(token(DARK, '--shadow-drawer')).toMatch(/^-8px/)
  })

  it('names a token at every lift in the sheet', () => {
    // Allowed non-elevation shadows: `box-shadow: none`, and a 1px/2px spread
    // ring built from a colour token (`.list-row-avatar`, `.project-icon`, the
    // focus rings) — a ring is a border that costs no layout, not a lift.
    const offenders = (css: string, file: string) =>
      css
        .split('\n')
        .map((l, i) => [i + 1, l.trim()] as const)
        .filter(([, l]) => l.startsWith('box-shadow:'))
        .filter(([, l]) => !/^box-shadow: none;$/.test(l))
        .filter(([, l]) => !/^box-shadow: var\(--(shadow|ring)[a-z0-9-]*\);/.test(l))
        .filter(([, l]) => !/^box-shadow: 0 0 0 [12]px var\(--color-[a-z-]+\);/.test(l))
        .map(([n, l]) => `${file}:${n} ${l}`)
    const bad = [...offenders(APP_CSS, 'app.css'), ...offenders(MOBILE_CSS, 'mobile.css')]
    expect(bad, 'every lift names an elevation token:\n' + bad.join('\n')).toEqual([])
  })
})

describe('a card is separated by a gap, a row by a hairline', () => {
  it('insets the card from the page edge with tokens', () => {
    const section = rule(APP_CSS, '.list-section')
    expect(section).toContain('margin: 0 var(--card-inset)')
    // ...and the padded page is what insets a card that sits straight on it: a
    // <button> row cannot carry that margin itself, because Blink shrink-wraps
    // its `width: auto` to the content and lets `width: 100%` run past it.
    expect(rule(APP_CSS, '.scroll')).toContain('padding-inline: var(--card-inset)')
    expect(rule(APP_CSS, '.scroll > .list-section')).toContain('margin-inline: 0')
    expect(section).toContain('border-radius: var(--radius-card)')
    expect(section).toContain('box-shadow: var(--shadow-1)')
  })

  it('divides two cards with the gap, never with a rule', () => {
    const pair = rule(APP_CSS, '.list-section + .list-section')
    expect(pair).toContain('margin-top: var(--card-gap)')
    expect(pair).not.toContain('border')
    // A caption is not a second card: the seam under it stays its own 4px, or
    // the header drifts off the group it names.
    expect(APP_CSS).not.toMatch(/\.list-section-title \+ \.list-section\s*\{[^}]*margin-top/)
  })

  it('makes a collapsible group header a card, and its rows grow out of it', () => {
    // A closed group is a tap target with nothing under it; as a caption it
    // reads as a rendering bug. So the toggle carries the card face itself.
    const toggle = rule(APP_CSS, '.list-section-toggle')
    expect(toggle).toContain('background: var(--color-bg)')
    expect(toggle).toContain('box-shadow: var(--shadow-1)')
    expect(toggle).toContain('margin: var(--card-gap) 0 0')
    expect(toggle).toContain('min-height: var(--list-row-h-compact)')
    // Open, it is the head of the SAME card: shared edge squared, no gap, and
    // the row hairline divides the two instead of a second card starting.
    const open = rule(APP_CSS, ".list-section-toggle[aria-expanded='true']")
    expect(open).toContain('border-radius: var(--radius-card) var(--radius-card) 0 0')
    expect(open).toContain('border-bottom: 0.5px solid var(--color-list-sep)')
    const body = rule(APP_CSS, ".list-section-toggle[aria-expanded='true'] + .list-section")
    expect(body).toContain('margin-top: 0')
    expect(body).toContain('border-radius: 0 0 var(--radius-card) var(--radius-card)')
  })

  it('binds a caption to its own group, and keeps the toggle a symmetric card', () => {
    // The toggle carries `.list-section-title` too. A caption's padding is
    // therefore a trap inside a card whose height comes from `min-height`:
    // padding-top does not add space ABOVE the card, it eats the card's own,
    // and flex centring happens in the content box — the label lands below the
    // centre of a collapsed node header. Two contracts, one per element.
    const caption = rule(APP_CSS, '.list-section-title')
    // 16 above / 4 below: nearer the card it names than the group that ended.
    expect(caption).toContain('padding: var(--space-4) var(--space-4) var(--space-1)')
    const toggle = rule(APP_CSS, '.list-section-toggle')
    expect(toggle).toContain('padding: 0 var(--list-row-pad-x)')
    // Order is what makes the toggle immune (same specificity), so pin it.
    expect(APP_CSS.indexOf('.list-section-toggle {'))
      .toBeGreaterThan(APP_CSS.indexOf('.list-section-title {'))
  })

  it('keeps the hairline inside the card', () => {
    // Two rows are two objects of ONE card, so the divider stays.
    expect(APP_CSS).toMatch(
      /\.list-row \+ \.list-row::before\s*\{[\s\S]{0,240}background: var\(--color-list-sep\)/,
    )
  })

  it('keeps a caption out of the card it names', () => {
    // `.list-section-title` paints on the PAGE (`--color-page-bg`), because it
    // is a caption, not a header bar. Nested as a card's first child it cuts a
    // page-coloured band into the card face — in dark mode the 流转 card lost
    // its title that way and read as part of the background. The pair has one
    // owner (`ListSection`); a screen that hand-rolls both halves drifts.
    const nested = tsxSources().filter((f) =>
      /<div className="list-section[^"]*"[^>]*>\s*\n\s*<div className="list-section-title"/.test(
        readFileSync(f, 'utf8').replace(/\r\n/g, '\n'),
      ),
    )
    expect(nested.map((f) => f.replace(/\\/g, '/'))).toEqual([])
  })

  it('drops the card treatment inside an overlay', () => {
    const flat = rule(APP_CSS, '.sheet .list-section,\n.drawer .list-section')
    expect(flat).toContain('box-shadow: none')
    expect(flat).toContain('margin: 0')
  })

  it('makes a row that is not inside a section a card of its own', () => {
    const lone = rule(APP_CSS, '.scroll > .list-row')
    expect(lone).toContain('box-shadow: var(--shadow-1)')
    expect(lone).toContain('width: 100%')
    expect(lone).toContain('margin: 0 0 var(--card-gap)')
  })
})

describe('a control is the size its tokens say', () => {
  it('resets the UA button box, so a declared width is the border box', () => {
    // Measured on device: a 36px nav disc rendered 52px wide, because the UA
    // adds `padding: 1px 6px` and a 2px border ON TOP of the declared width
    // when `box-sizing` is the default `content-box`.
    const reset = rule(APP_CSS, 'button')
    expect(reset).toContain('box-sizing: border-box')
    expect(reset).toContain('padding: 0')
    expect(reset).toContain('border: none')
    expect(reset).toContain('font: inherit')
  })

  it('centres the glyph in the disc and keeps the two slots equal', () => {
    expect(rule(APP_CSS, '.navbar-icon')).toContain('justify-content: center')
    expect(rule(APP_CSS, '.navbar-trail')).toContain('width: var(--nav-icon-size)')
  })
})

describe('the chrome is an opaque frame', () => {
  it('paints the navbar solid and gives it an edge, with no blur on the scroll path', () => {
    const bar = rule(APP_CSS, '.navbar')
    expect(bar).toContain('background: var(--color-chrome)')
    expect(bar).toContain('border-bottom: 0.5px solid var(--color-separator)')
    // The band is in the flow, so the list is CLIPPED at its edge and nothing
    // ever scrolls under it. `backdrop-filter` there was a per-frame GPU cost
    // that could not be seen, and the translucency made the clip look like a
    // bug — a bubble sliced mid-glyph behind a see-through header.
    expect(APP_CSS).not.toMatch(/\.navbar\s*\{[^}]*backdrop-filter/)
    // And the translucency tokens are gone, not merely unused: a token nobody
    // reads is a second answer to a question this file already answered.
    for (const dead of ['--navbar-alpha', '--tabbar-alpha', '--chrome-blur']) {
      expect(TOKENS, `${dead} is retired with the frost`).not.toContain(dead)
    }
  })

  it('makes the search field the head of a tab list, on one seam', () => {
    // A 52dp headline above a box whose placeholder already says 搜索… cost 65dp
    // of list on every tab root. The field is the head; the band keeps the frost.
    const band = rule(APP_CSS, '.navbar--search')
    // The status bar belongs to the head (a padding shorthand that forgets
    // `--safe-top` parks the field under the clock). Below the field the band
    // keeps its own floor, because the chrome hairline IS its bottom edge; the
    // seam to the first card stays the page's (`--card-gap`).
    expect(band).toContain(
      'padding: calc(var(--safe-top) + var(--space-2)) var(--space-4) var(--space-2)',
    )
    expect(rule(APP_CSS, '.search-bar')).toContain('position: relative')
    for (const file of [
      'screens/chat/ChatListScreen.tsx',
      'screens/projects/ProjectListScreen.tsx',
      'screens/docs/DocListScreen.tsx',
    ]) {
      const src = read(file)
      expect(src, `${file} heads with the field`).toContain('className="navbar navbar--search"')
      expect(src, `${file} keeps no headline`).not.toContain('navbar-large')
    }
    // Settings has no field to promote, so it keeps only the safe-area band —
    // and no tab root anywhere still spends 52dp on a headline.
    expect(read('screens/settings/Screens.tsx')).toContain('className="navbar navbar--safe"')
    expect(rule(APP_CSS, '.navbar--safe')).toContain('min-height: 0')
    for (const file of [
      'screens/chat/ChatListScreen.tsx',
      'screens/projects/ProjectListScreen.tsx',
      'screens/docs/DocListScreen.tsx',
      'screens/settings/Screens.tsx',
    ]) {
      expect(read(file), `${file} has no headline`).not.toContain('navbar-large')
    }
    expect(APP_CSS).not.toContain('.navbar-large')
    // The shorthand has to keep folding the status bar in: the first cut of this
    // rule read `padding: var(--space-2) var(--space-4)` and the field landed
    // under the clock on the device.
    expect(band).toContain('--safe-top')
    // And one seam under every header. Before this the gap depended on which
    // object a list happened to start with: a collapsible header carried 12px,
    // a caption 16, a plain section none — the same box sat 20dp above the chat
    // list and 8dp above the docs one.
    expect(rule(APP_CSS, '.scroll')).toContain('padding-top: var(--card-gap)')
    expect(rule(APP_CSS, '.scroll > :first-child')).toContain('margin-top: 0')
    expect(rule(APP_CSS, '.scroll > .list-section-title:first-child')).toContain('padding-top: 0')
  })

  it('welds the tab bar to the screen edge, opaque, with an edge of its own', () => {
    const bar = rule(APP_CSS, '.tabbar')
    // Chrome is a frame: it has the viewport's own edge, so it carries no
    // radius and no lift. A floating capsule left a strip of page UNDER the bar
    // with a sliver of list showing through it — dead space that also rendered
    // rows nobody could tap.
    expect(bar).toContain('border-radius: 0')
    expect(bar).toContain('background: var(--color-chrome)')
    expect(bar).toContain('border-top: 0.5px solid var(--color-separator)')
    expect(bar).not.toContain('box-shadow')
    expect(bar).not.toContain('backdrop-filter')
    // Still out of the flow, for the layout reason: the bar is mounted only at
    // depth 0, so a flex sibling would resize `.screen-root` the moment a push
    // starts and reflow the exiting list mid-slide.
    expect(bar).toContain('position: absolute')
    expect(bar).toContain('left: 0')
    expect(bar).toContain('right: 0')
    expect(bar).toContain('bottom: 0')
    expect(bar).not.toContain('flex: none')
    expect(bar).not.toContain('margin:')
    // The bar PAINTS the system inset: the row keeps `--tabbar-height` and the
    // inset is floor beneath it (`* { box-sizing: border-box }`, so the height
    // has to state both).
    expect(bar).toContain('height: calc(var(--tabbar-height) + var(--safe-bottom))')
    expect(bar).toContain('padding: 0 var(--tabbar-pad-x) var(--safe-bottom)')
    for (const dead of ['--tabbar-float-inset', '--tabbar-float-gap']) {
      expect(TOKENS, `${dead} died with the capsule`).not.toContain(dead)
    }
    // A tab list has to finish above the bar it is clipped by.
    expect(rule(APP_CSS, '.scroll.scroll--tabbar')).toContain('padding-bottom: var(--tabbar-clearance)')
    expect(token(LIGHT, '--tabbar-clearance')).toContain('--tabbar-height')
    expect(token(LIGHT, '--tabbar-clearance')).toContain('--safe-bottom')
    expect(token(LIGHT, '--tabbar-clearance')).not.toContain('--card-gap')
    for (const file of [
      'screens/chat/ChatListScreen.tsx',
      'screens/projects/ProjectListScreen.tsx',
      'screens/docs/DocListScreen.tsx',
      'screens/settings/Screens.tsx',
    ]) {
      expect(read(file), `${file} clears the tab bar`).toContain('scroll scroll--tabbar')
    }
    // A sheet or drawer covers the bar, so the bar must not out-rank a backdrop.
    expect(rule(APP_CSS, '.sheet-backdrop')).toContain('z-index: 100')
  })

  it('centres the tab ink in the capsule whatever the system font is', () => {
    // The label ran on `line-height: 1`, which makes its box SMALLER than the
    // font's content area: the glyphs spill outside it, and which side they
    // spill to is the OEM ascent/descent ratio. Same CSS, ink glued to the top
    // edge of the capsule on one phone and to the bottom edge on another —
    // measured 22px above / 10px below on a 1080-wide test unit.
    expect(rule(APP_CSS, '.tabbar-label')).toContain('line-height: var(--tabbar-label-lh)')
    expect(parseFloat(token(LIGHT, '--tabbar-label-lh'))).toBeGreaterThanOrEqual(1.2)
    // Centring the box is only half of it: the descender's room sits under the
    // baseline, so the box needs extra air below it or the ink still hangs low.
    expect(rule(APP_CSS, '.tabbar-label')).toContain('padding-bottom: var(--tabbar-ink-bias)')
    expect(token(LIGHT, '--tabbar-ink-bias')).toBe('3px')
    // One number owns each axis: centring, not centring plus vertical padding.
    expect(rule(APP_CSS, '.tabbar-item')).toContain('justify-content: center')
    expect(rule(APP_CSS, '.tabbar-item')).toContain('gap: var(--tabbar-gap)')
    expect(rule(APP_CSS, '.tabbar-item')).not.toMatch(/padding(-[a-z]+)?\s*:/)
  })

  it('sinks a field into the page instead of lifting it like a card', () => {
    // The v2 pass made the page gray and the cards white — which quietly turned
    // the search box into a third card: same fill, same lift, same family of
    // rounded objects as the group headers above it. A field is the one thing
    // on a page you type INTO, so it is cut down, not stacked up.
    for (const sel of ['.searchbar-input', '.search-input']) {
      const field = rule(APP_CSS, sel)
      expect(field).toContain('background: var(--color-field-sunken)')
      expect(field).toContain('box-shadow: none')
    }
    // Distinct from the card face in BOTH themes, and from the page too.
    expect(token(LIGHT, '--color-field-sunken')).not.toBe(token(LIGHT, '--color-bg'))
    expect(token(LIGHT, '--color-field-sunken')).not.toBe(token(LIGHT, '--color-page-bg'))
    expect(token(DARK, '--color-field-sunken')).not.toBe(token(DARK, '--color-bg'))
    expect(token(DARK, '--color-field-sunken')).not.toBe(token(DARK, '--color-page-bg'))
  })

  it('marks the selected tab with ink and weight, not a fill behind the glyph', () => {
    // A tinted capsule under one icon read as a sticker inside a floating
    // pill, and it fought the segmented thumb that owns that grammar.
    expect(APP_CSS).not.toMatch(/\.tabbar-item\.is-active \.tabbar-icon\s*\{[^}]*background/)
    expect(APP_CSS).toMatch(
      /\.tabbar-item\.is-active \.tabbar-label\s*\{[^}]*font-weight: var\(--weight-semibold\)/,
    )
    // The glyph box keeps its size anyway, so selecting a tab moves nothing.
    expect(token(LIGHT, '--tabbar-pill-w')).toBe('44px')
    expect(token(LIGHT, '--tabbar-pill-h')).toBe('28px')
  })

  it('keeps the 44px touch floor under the 36px nav discs', () => {
    expect(token(LIGHT, '--nav-icon-size')).toBe('36px')
    for (const sel of ['.navbar-back', '.navbar-icon']) {
      expect(rule(APP_CSS, sel)).toContain('var(--nav-icon-size)')
    }
    // The expander is the contract: a disc may shrink, a target may not.
    for (const sel of ['.navbar-back::after', '.navbar-icon::after']) {
      expect(rule(APP_CSS, sel)).toContain('var(--touch-min)')
    }
  })
})

describe('no colour literal survives in the sheets', () => {
  it('keeps every rgba()/hex value in tokens.css', () => {
    const offenders = (css: string, file: string) =>
      css
        .split('\n')
        .map((l, i) => [i + 1, l.trim()] as const)
        .filter(([, l]) =>
          /(^|;)\s*(background|background-color|color|border|border-color|outline-color|fill)[^;]*?(rgba?\(|#[0-9a-fA-F]{3,8})/.test(
            l,
          ),
        )
        // A mask gradient's stop is the mechanism, not a colour choice.
        .filter(([, l]) => !/mask-image/.test(l))
        .map(([n, l]) => `${file}:${n} ${l}`)
    const bad = [...offenders(APP_CSS, 'app.css'), ...offenders(MOBILE_CSS, 'mobile.css')]
    expect(bad, 'colour literals belong in tokens.css:\n' + bad.join('\n')).toEqual([])
  })
})
