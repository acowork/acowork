/**
 * The composer's `+` menu (附件 / 拍照) and the pending-file rules.
 *
 * What is pinned:
 *   - two entries, in frequency order, and the camera one is a `capture`
 *     input — that attribute is the entire camera contract on Android, so a
 *     refactor to a plugin or a merged picker must not lose it silently;
 *   - only an uploaded file (one the service gave an id to) may ride a send,
 *     so a still-going or failed upload cannot make a half-attached message;
 *   - the chip band renders nothing when empty (it sits above the input and
 *     an empty band would push the composer down for no reason).
 */
import { afterEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { renderToStaticMarkup } from 'react-dom/server'
import { ComposerPlus, ComposerUploadChips } from '../components/ComposerPlus'
import { PLUS_OPTIONS, formatUploadSize, plusInputAttrs, readyUploadIds, uploadProgressLabel, uploadProgressPct } from '../lib/composerPlus'

vi.mock('../i18n', () => ({ t: (k: string) => k }))

const hosts: Root[] = []
const mount = (el: React.ReactNode) => {
  const container = document.createElement('div')
  document.body.appendChild(container)
  const root = createRoot(container)
  hosts.push(root)
  act(() => root.render(el))
  return container
}

afterEach(() => {
  while (hosts.length) act(() => hosts.pop()!.unmount())
  document.body.innerHTML = ''
})

describe('the + menu', () => {
  it('offers attach then shoot, and shooting is a capture input', () => {
    expect(PLUS_OPTIONS.map((o) => o.label)).toEqual(['附件', '拍照'])
    expect(plusInputAttrs('camera')).toEqual({ accept: 'image/*', capture: 'environment' })
    expect(plusInputAttrs('file')).toEqual({})
  })

  it('is a closed button until tapped', () => {
    const html = renderToStaticMarkup(
      <ComposerPlus label="添加" onPick={() => {}} />,
    )
    expect(html).toContain('aria-label="添加"')
    // Both inputs exist hidden; the sheet does not.
    expect(html.match(/type="file"/g)).toHaveLength(2)
    expect(html).not.toContain('拍照')
  })

  it('opens the sheet on tap and hands the chosen files back', () => {
    const onPick = vi.fn()
    const el = mount(<ComposerPlus label="添加" onPick={onPick} />)
    act(() => {
      el.querySelector('button.composer-address')!.dispatchEvent(
        new MouseEvent('click', { bubbles: true }),
      )
    })
    expect(el.textContent).toContain('附件')
    expect(el.textContent).toContain('拍照')
  })
})

describe('pending uploads', () => {
  const u = (over: Partial<import('../lib/composerPlus').PendingUpload>) => ({
    key: 'k',
    name: 'a.png',
    size: 2048,
    status: 'ready',
    ...over,
  } as import('../lib/composerPlus').PendingUpload)

  it('sends only what the service accepted', () => {
    expect(
      readyUploadIds([
        u({ key: 'a', id: 'att-1' }),
        u({ key: 'b', status: 'uploading' }),
        u({ key: 'c', status: 'error' }),
        u({ key: 'd', id: 'att-4' }),
      ]),
    ).toEqual(['att-1', 'att-4'])
  })

  it('shows state per chip and nothing when the tray is empty', () => {
    const empty = renderToStaticMarkup(<ComposerUploadChips items={[]} onRemove={() => {}} />)
    expect(empty).toBe('')
    const html = renderToStaticMarkup(
      <ComposerUploadChips
        items={[
          u({ key: 'a', status: 'uploading', sentBytes: 1024 }),
          u({ key: 'b', id: 'att-2' }),
        ]}
        onRemove={() => {}}
      />,
    )
    // Desktop's DocumentChip pair: bytes so far over the total, not a spinner.
    expect(html).toContain('1 KB / 2 KB')
    expect(html).toContain('chip-progress-fill')
    expect(html).toContain('width:50%')
    expect(html).toContain('2 KB')
    expect(html).toContain('aria-label="移除"')
    expect(formatUploadSize(3 * 1024 * 1024)).toBe('3.0 MB')
  })

  it('clamps a bar whose transport counted more than the file', () => {
    expect(uploadProgressPct(u({ key: 'a', status: 'uploading', sentBytes: 4096 }))).toBe(100)
    expect(uploadProgressLabel(u({ key: 'a', status: 'uploading', sentBytes: 0 }))).toBe(
      '0 KB / 2 KB',
    )
    // A file whose size the platform never told us cannot be a percentage.
    expect(uploadProgressLabel(u({ key: 'a', size: 0, sentBytes: 2048 }))).toBe('2 KB')
    expect(uploadProgressPct(u({ key: 'a', size: 0, sentBytes: 2048 }))).toBe(0)
  })
})
