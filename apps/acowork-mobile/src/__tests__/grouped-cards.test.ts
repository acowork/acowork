/**
 * The v2 surface contract: a GROUPED page with CARDS on it.
 *
 * Why: v1 kept the page white and divided everything with hairlines, so a
 * screen read as a spreadsheet — no object was ever "on" a surface, and the
 * only depth cue was a 0.5px line. v2 moves the page down one step
 * (`--color-page-bg`) and lets the card keep the white, so a list section, a
 * floating field, a nav disc and the TabBar are all the same kind of thing: an
 * object lifted off a background by `--shadow-*`.
 *
 * The contract this pins:
 *   1. Page and card are TWO tokens with two different values, in both themes.
 *      A screen paints the page; a card paints `--color-bg`.
 *   2. A card's edge comes from a shadow token. The elevation ladder lives in
 *      `tokens.css` and every lift in the sheet names one of its steps, so a
 *      hand-typed `0 2px 4px rgba(...)` cannot come back.
 *   3. A hairline survives only INSIDE a card. Between two cards there is a
 *      `--card-gap`, never a rule.
 *   4. Inside an overlay (`.sheet` / `.drawer`) the card treatment is dropped:
 *      the sheet IS the raised surface, so a white card on a white sheet has
 *      nothing to float off.
 *   5. The chrome floats and frosts — a translucent navbar over a blurred page,
 *      a pill TabBar with page colour on all four sides — and a disc that
 *      shrank to 36px keeps its 44px floor through the `::after` expander, so
 *      the polish costs the thumb nothing.
 *   6. No colour literal survives in the sheets. `rgba(...)` and `#hex` belong
 *      in `tokens.css`, the one file that decides what a surface is.
 *
 * jsdom applies no stylesheet, so the source IS the spec (as in
 * `button-vocabulary.test.ts` and `composer-capsule.test.ts`).
 */
import { describe, expect, it } from 'vitest'
import { readFileSync } from 'node:fs'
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
const APP_CSS = read('styles/app.css')
const MOBILE_CSS = read('styles/mobile.css')

/** The light declarations: `:root` up to the dark block. */
const LIGHT = TOKENS.slice(0, TOKENS.indexOf(":root[data-theme='dark']"))
const DARK = TOKENS.slice(TOKENS.indexOf(":root[data-theme='dark']"))

function rule(css: string, selector: string): string {
  const esc = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const m = css.match(new RegExp(esc + '\\s*\\{[^}]*\\}'))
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
    expect(section).toContain('border-radius: var(--radius-card)')
    expect(section).toContain('box-shadow: var(--shadow-1)')
  })

  it('divides two cards with the gap, never with a rule', () => {
    const pair = rule(APP_CSS, '.list-section + .list-section,\n.list-section-title + .list-section')
    expect(pair).toContain('margin-top: var(--card-gap)')
    expect(pair).not.toContain('border')
  })

  it('keeps the hairline inside the card', () => {
    // Two rows are two objects of ONE card, so the divider stays.
    expect(APP_CSS).toMatch(
      /\.list-row \+ \.list-row::before\s*\{[\s\S]{0,240}background: var\(--color-list-sep\)/,
    )
  })

  it('drops the card treatment inside an overlay', () => {
    const flat = rule(APP_CSS, '.sheet .list-section,\n.drawer .list-section')
    expect(flat).toContain('box-shadow: none')
    expect(flat).toContain('margin: 0')
  })

  it('makes a row that is not inside a section a card of its own', () => {
    const lone = rule(APP_CSS, '.scroll > .list-row')
    expect(lone).toContain('box-shadow: var(--shadow-1)')
    expect(lone).toContain('margin: 0 var(--card-inset) var(--card-gap)')
  })
})

describe('the chrome floats and frosts', () => {
  it('frosts the navbar over the page, with a solid floor declared first', () => {
    const bar = rule(APP_CSS, '.navbar')
    expect(bar).toContain(
      'color-mix(in srgb, var(--color-page-bg) var(--navbar-alpha), transparent)',
    )
    expect(bar).toContain('blur(var(--chrome-blur))')
    // An old Android WebView drops `color-mix()` outright, and a dropped
    // background leaves a transparent bar over scrolling content. So the solid
    // line is declared BEFORE the frost — never instead of it. (Matched on the
    // declarations, not on `color-mix(`: the comment above says that word too.)
    expect(bar).toMatch(
      /background: var\(--color-chrome\);\s*background: color-mix\(in srgb/,
    )
    expect(token(LIGHT, '--navbar-alpha')).toMatch(/%$/)
  })

  it('lifts the tab bar into a floating pill', () => {
    const bar = rule(APP_CSS, '.tabbar')
    expect(bar).toContain('border-radius: var(--radius-pill)')
    expect(bar).toContain('box-shadow: var(--shadow-2)')
    expect(bar).toContain('margin: 0 var(--tabbar-float-inset)')
    expect(bar).toContain('var(--safe-bottom)')
    // A welded bar had a top hairline; a floating pill has page colour there.
    expect(bar).not.toContain('border-top')
  })

  it('marks the selected tab with a pill, not a colour swap alone', () => {
    expect(rule(APP_CSS, '.tabbar-item.is-active .tabbar-icon')).toContain(
      'background: var(--color-tint-soft)',
    )
    expect(token(LIGHT, '--tabbar-pill-w')).toBe('44px')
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
