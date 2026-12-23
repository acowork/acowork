/**
 * The single tab primitive (`components/Segmented.tsx`).
 *
 * What is pinned here is the behaviour a hand-rolled pill row never had: one
 * measured thumb for the whole control, selection that does not re-fire, and a
 * tab that keeps itself in view when the row scrolls.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { renderToStaticMarkup } from 'react-dom/server'
import { Segmented } from '../components/Segmented'

const OPTIONS = [
  { value: 'all', label: '全部', count: 12 },
  { value: 'pending', label: '待处理', count: 3 },
  { value: 'done', label: '已完成' },
]

function tabByText(host: HTMLElement, text: string): HTMLButtonElement {
  const el = [...host.querySelectorAll<HTMLButtonElement>('[role=tab]')].find((b) =>
    (b.textContent ?? '').startsWith(text),
  )
  if (!el) throw new Error(`no tab labelled ${text}`)
  return el
}

describe('Segmented', () => {
  let host: HTMLDivElement
  let root: Root

  beforeEach(() => {
    // jsdom implements neither layout nor scrolling.
    Element.prototype.scrollIntoView = vi.fn()
    host = document.createElement('div')
    document.body.append(host)
    root = createRoot(host)
  })

  afterEach(() => {
    act(() => root.unmount())
    host.remove()
  })

  const render = (ui: Parameters<Root['render']>[0]) => act(() => root.render(ui))

  it('renders one tab per option under the group name', () => {
    render(<Segmented options={OPTIONS} value="all" onChange={() => {}} ariaLabel="状态筛选" />)
    const tabs = [...host.querySelectorAll('[role=tab]')]
    expect(tabs.map((t) => t.textContent)).toEqual(['全部12', '待处理3', '已完成'])
    expect(host.querySelector('[role=tablist]')?.getAttribute('aria-label')).toBe('状态筛选')
    expect(tabs.map((t) => t.getAttribute('aria-selected'))).toEqual(['true', 'false', 'false'])
  })

  it('carries the selection on ONE thumb, hidden until it is measured', () => {
    const html = renderToStaticMarkup(<Segmented options={OPTIONS} value="all" onChange={() => {}} />)
    // A server render runs no layout effect, so there is nothing to measure: the
    // thumb must not paint at x=0 and then slide — it appears once measured.
    expect(html.match(/segmented-thumb/g)).toHaveLength(1)
    expect(html).not.toContain('is-ready')

    render(<Segmented options={OPTIONS} value="all" onChange={() => {}} />)
    expect(host.querySelector('.segmented-thumb')?.className).toContain('is-ready')
  })

  it('fires only on a change, and keeps the chosen tab in view', () => {
    const onChange = vi.fn()
    render(<Segmented options={OPTIONS} value="all" onChange={onChange} />)
    act(() => tabByText(host, '待处理').click())
    expect(onChange).toHaveBeenCalledWith('pending')
    expect(Element.prototype.scrollIntoView).toHaveBeenCalled()

    onChange.mockClear()
    act(() => tabByText(host, '全部').click())
    expect(onChange).not.toHaveBeenCalled()
  })

  it('leaves a count out when the option has none', () => {
    render(<Segmented options={OPTIONS} value="done" onChange={() => {}} />)
    expect(tabByText(host, '已完成').textContent).toBe('已完成')
    expect(tabByText(host, '已完成').getAttribute('aria-selected')).toBe('true')
  })

  it('keeps the capsule and its scroller as two objects', () => {
    render(<Segmented options={OPTIONS} value="all" onChange={() => {}} />)
    const track = host.querySelector('.segmented')
    const scroll = track?.querySelector(':scope > .segmented-scroll')
    expect(scroll, 'the track must not be the scroller: the mask would eat the capsule').toBeTruthy()
    expect(scroll?.querySelector(':scope > .segmented-thumb')).toBeTruthy()
    expect(scroll?.querySelectorAll(':scope > [role=tab]')).toHaveLength(OPTIONS.length)
  })

  it('fades only the edge that still has more to show', () => {
    render(<Segmented options={OPTIONS} value="all" onChange={() => {}} />)
    const scroll = host.querySelector<HTMLElement>('.segmented-scroll')!
    // jsdom lays nothing out, so the geometry is stated and the row scrolled.
    Object.defineProperty(scroll, 'clientWidth', { value: 200, configurable: true })
    Object.defineProperty(scroll, 'scrollWidth', { value: 420, configurable: true })
    act(() => scroll.dispatchEvent(new Event('scroll')))
    expect(scroll.className).toContain('is-fade-end')
    expect(scroll.className).not.toContain('is-fade-start')

    Object.defineProperty(scroll, 'scrollLeft', { value: 120, configurable: true })
    act(() => scroll.dispatchEvent(new Event('scroll')))
    expect(scroll.className).toContain('is-fade-start')

    Object.defineProperty(scroll, 'scrollLeft', { value: 220, configurable: true })
    act(() => scroll.dispatchEvent(new Event('scroll')))
    expect(scroll.className).not.toContain('is-fade-end')
  })
})
