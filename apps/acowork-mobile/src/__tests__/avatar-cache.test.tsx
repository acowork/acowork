/**
 * Avatar cache: paint first, re-validate second.
 *
 * An avatar URL is a path that can be overwritten in place, so the device's
 * copy can be neither trusted nor dropped by URL alone. The contract pinned
 * here is the three-step one that makes a re-read free:
 *
 *   1. first read — no cache, plain fetch, the `ETag` it answers with is kept;
 *   2. second read — the cached picture is on screen *before* the network
 *      answers, and the request carries `If-None-Match` with that etag; a
 *      `304` changes nothing (no second download);
 *   3. the picture changed — a `200` with a new etag replaces it.
 *
 * Plus persistence: the cache must survive a restart, which is the point of
 * having one — the second cold start is the one that costs nothing.
 */
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { AuthImage } from '../components/AuthImage'
import { useAuthStore } from '../stores/authStore'
import {
  clearAvatarCache,
  flushAvatarCache,
  getCachedAvatar,
  putCachedAvatar,
} from '../lib/avatarCache'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const SRC = 'http://gw.test/api/agents/a-1/avatar-file?path=assets/avatar.png'
const PICTURE = 'data:image/png;base64,AAA'

interface Call {
  url: string
  headers: Record<string, string>
}

let host: HTMLDivElement
let root: Root
let calls: Call[]
let answer: (url: string, headers: Record<string, string>) => Promise<Response>

function imageResponse(body: string, etag: string, status = 200): Response {
  return {
    ok: status === 200,
    status,
    headers: new Headers(etag ? { ETag: etag } : {}),
    blob: async () => new Blob([body]),
  } as unknown as Response
}

beforeEach(() => {
  calls = []
  clearAvatarCache()
  useAuthStore.setState({ accessToken: 'tok' })
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  answer = async () => imageResponse('AAA', '"etag-1"')
  globalThis.fetch = vi.fn((url: string, init?: RequestInit) => {
    const headers = (init?.headers ?? {}) as Record<string, string>
    calls.push({ url, headers })
    return answer(url, headers)
  }) as unknown as typeof fetch
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
  clearAvatarCache()
})

/** The `i`-th request's headers (fails loudly when the request never went out). */
function header(i: number, name: string): string | undefined {
  const call = calls[i]
  if (!call) throw new Error(`request #${i} was never sent`)
  return call.headers[name]
}

/** Let the fetch → blob → FileReader chain finish (FileReader is a macrotask). */
async function settle(): Promise<void> {
  for (let i = 0; i < 5; i += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0))
    })
  }
}

/** Mount one AuthImage and let the read settle. */
async function renderOne(src: string): Promise<void> {
  await act(async () => {
    root.render(<AuthImage src={src} fallback={<span>fallback</span>} />)
  })
  await settle()
}

describe('avatar cache', () => {
  it('keeps the ETag of the first read and sends it back as If-None-Match', async () => {
    await renderOne(SRC)
    expect(header(0, 'If-None-Match')).toBeUndefined()
    expect(header(0, 'Authorization')).toBe('Bearer tok')
    expect(getCachedAvatar(SRC)?.etag).toBe('"etag-1"')

    // Second mount: the cached picture is on screen without waiting for the
    // network, and the request asks "still this one?".
    act(() => root.unmount())
    root = createRoot(host)
    answer = async () => imageResponse('', '"etag-1"', 304)

    await act(async () => {
      root.render(<AuthImage src={SRC} fallback={<span>fallback</span>} />)
    })
    // Before the revalidation settles the row already shows the picture.
    expect(host.querySelector('img')?.getAttribute('src')).toMatch(/^data:/)
    await settle()
    expect(header(1, 'If-None-Match')).toBe('"etag-1"')
    // A 304 is not a failure: the picture stays and no new bytes are stored.
    expect(host.querySelector('img')?.getAttribute('src')).toBe(getCachedAvatar(SRC)?.dataUrl)
  })

  it('replaces the cached picture when the server answers 200 with a new etag', async () => {
    await renderOne(SRC)
    expect(getCachedAvatar(SRC)?.etag).toBe('"etag-1"')

    act(() => root.unmount())
    root = createRoot(host)
    answer = async () => imageResponse('BBB', '"etag-2"')

    await act(async () => {
      root.render(<AuthImage src={SRC} fallback={<span>fallback</span>} />)
    })
    await settle()
    expect(header(1, 'If-None-Match')).toBe('"etag-1"')
    expect(getCachedAvatar(SRC)?.etag).toBe('"etag-2"')
  })

  it('survives a restart: a fresh module reads the persisted copy', async () => {
    putCachedAvatar(SRC, { dataUrl: PICTURE, etag: '"etag-1"' })
    flushAvatarCache()
    vi.resetModules()
    const fresh = await import('../lib/avatarCache')
    const entry = fresh.getCachedAvatar(SRC)
    expect(entry?.etag).toBe('"etag-1"')
    expect(entry?.dataUrl).toBe(PICTURE)
  })

  it('shows the fallback when the fetch fails and nothing is cached', async () => {
    answer = async () => imageResponse('', '', 404)
    await renderOne('http://gw.test/api/agents/a-2/avatar-file?path=assets/none.png')
    expect(host.querySelector('img')).toBeNull()
    expect(host.textContent).toBe('fallback')
  })
})

describe('avatar cache budget', () => {
  it('drops the least-recently-used entries when it overflows', () => {
    // One entry larger than the whole budget: it must not survive, and the
    // newest must.
    const big = 'data:image/png;base64,' + 'A'.repeat(1_500_001)
    putCachedAvatar('http://gw.test/old.png', { dataUrl: big, etag: '"old"' })
    putCachedAvatar('http://gw.test/new.png', { dataUrl: PICTURE, etag: '"new"' })
    flushAvatarCache()
    expect(getCachedAvatar('http://gw.test/old.png')).toBeNull()
    expect(getCachedAvatar('http://gw.test/new.png')?.etag).toBe('"new"')
  })
})
