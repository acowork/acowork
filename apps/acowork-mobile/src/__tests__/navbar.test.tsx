/**
 * The navigation bar is one component now (`components/NavBar.tsx`), and this
 * pins the two properties that made the old hand-rolled copies break:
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
import { History, Ellipsis } from 'lucide-react'
import { NavBar } from '../components/NavBar'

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
