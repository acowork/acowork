/**
 * The navigation bar is one component now (`components/NavBar.tsx`), and this
 * pins the properties that made the old hand-rolled copies break:
 *
 *  1. Both slots are ICON buttons — no visible text. The trailing slot is a
 *     fixed 44px column, so a text button put in it overflowed into the 12px
 *     page padding and clipped at the screen edge (the chat screen's "历史",
 *     the group screen's "成员"). The accessible name is therefore the only
 *     thing carrying the meaning, and it must be there.
 *  2. The two screens' trailing glyphs are different controls (history on the
 *     Chat session, "more" on the execution session) — same bar, distinct
 *     accessible names, so the duplication that prompted this is not
 *     reintroduced by a copy-paste back to one shared label.
 */
import { describe, expect, it } from 'vitest'
import { renderToStaticMarkup } from 'react-dom/server'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'
import { History, Ellipsis } from 'lucide-react'
import { NavBar } from '../components/NavBar'

const __dirname = dirname(fileURLToPath(import.meta.url))

function bar(props: Parameters<typeof NavBar>[0]): string {
  return renderToStaticMarkup(<NavBar {...props} />)
}

/** Visible text of the rendered bar, tags stripped. */
function textOf(html: string): string {
  return html.replace(/<[^>]*>/g, '').trim()
}

describe('NavBar — three zones, two icon slots', () => {
  it('the back slot is a chevron with no 「返回」 text', () => {
    const html = bar({ title: 'Bot', onBack: () => {} })
    expect(html).toContain('class="navbar-back"')
    expect(html).toContain('aria-label="返回"')
    expect(html).toContain('<svg')
    expect(textOf(html)).toBe('Bot')
  })

  it('the trailing action is an icon button whose name is its aria-label', () => {
    const html = bar({
      title: 'Bot',
      onBack: () => {},
      action: { icon: <History size={22} aria-hidden />, label: '历史会话', onClick: () => {} },
    })
    expect(html).toContain('class="navbar-icon"')
    expect(html).toContain('aria-label="历史会话"')
    expect(textOf(html)).toBe('Bot')
    expect(html).not.toContain('navbar-action')
  })

  it('a bar without an action keeps the trailing 44px placeholder', () => {
    const html = bar({ title: '联系人', onBack: () => {} })
    expect(html).toContain('class="navbar-trail"')
    expect(html).not.toContain('navbar-icon')
  })

  it('the execution session and the chat session do not share a glyph', () => {
    const chat = bar({
      title: 'Bot',
      onBack: () => {},
      action: { icon: <History size={22} aria-hidden />, label: '历史会话', onClick: () => {} },
    })
    const exec = bar({
      className: 'navbar--chat',
      title: 'Bot',
      onBack: () => {},
      action: { icon: <Ellipsis size={22} aria-hidden />, label: '更多', onClick: () => {} },
    })
    expect(chat).not.toBe(exec)
    expect(chat).toContain('aria-label="历史会话"')
    expect(exec).toContain('aria-label="更多"')
    // The extra class rides along on the header, not on a wrapper.
    expect(exec).toContain('class="navbar navbar--chat"')
  })
})

/**
 * Two properties the call sites cannot see they are sharing.
 *
 * The bar is a grid of three columns, so the title's box ENDS where a disc's box
 * starts: with no column gap, a long execution-session title or a task title
 * landed 4px from the circle (measured on device) — text welded to a button.
 *
 * And the disc is one object repeated five times (back · history · more ·
 * contacts), so its glyph weight has to be stated once. Lucide's default stroke
 * is the CONTENT weight (the Settings rows: 2 @ 22px ≈ 1.83px of ink); the
 * chrome family — TabBar 1.5 @ 26px ≈ 1.63px, the composer circles 2 @ 20px ≈
 * 1.67px — is lighter, and a header drawn at the content weight looked like it
 * came from a different kit.
 */
describe('NavBar — the title breathes, and the discs share one ink', () => {
  const read = (rel: string) =>
    readFileSync(resolve(__dirname, '..', rel), 'utf8').replace(/\r\n/g, '\n')
  const APP_CSS = read('styles/app.css')

  it('keeps one inset between the title column and both disc columns', () => {
    const bar = APP_CSS.match(/^\.navbar\s*\{[^}]*\}/m)
    expect(bar, '.navbar rule exists').not.toBeNull()
    expect(bar![0]).toContain('column-gap: var(--space-3)')
    // Side inset matches the title/disc gap; vertical inset keeps the discs
    // off the hairline under the bar.
    expect(bar![0]).toContain('padding: var(--space-1) var(--space-3)')
  })

  it('paints the nav discs as fill buttons, not lifted cards', () => {
    // Shadows are the card edge. A header control that wore `--shadow-1` read
    // as a floating sticker welded to the chrome hairline.
    for (const sel of ['.navbar-back', '.navbar-icon']) {
      const rule = APP_CSS.match(new RegExp(`^\\${sel}\\s*\\{[^}]*\\}`, 'm'))
      expect(rule, `${sel} rule exists`).not.toBeNull()
      expect(rule![0], `${sel} is the secondary fill`).toContain('background: var(--color-fill)')
      expect(rule![0], `${sel} carries no lift`).not.toContain('box-shadow')
    }
  })

  it('draws the back chevron with the chrome stroke', () => {
    expect(bar({ title: 'Bot', onBack: () => {} })).toContain('stroke-width="1.75"')
  })

  it('every screen hands its trailing glyph the shared geometry', () => {
    for (const file of [
      'screens/chat/AgentChatScreen.tsx',
      'screens/chat/ChatDetailScreen.tsx',
      'screens/chat/GroupChatScreen.tsx',
      'screens/chat/UserChatScreen.tsx',
    ]) {
      const src = read(file)
      expect(src, `${file} imports the disc geometry`).toContain('NAV_GLYPH')
      expect(src, `${file} does not hand-number a disc glyph`).not.toMatch(
        /icon: <\w+ size=\{22\} aria-hidden/,
      )
    }
  })
})
