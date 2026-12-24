/**
 * The avatar fetch queue.
 *
 * The inbox renders one `AuthImage` per row and is not virtualised, so a
 * 30-agent gateway mounts 30 of them at once. Without the queue every one of
 * them fired its own authenticated request on the same frame — 30 parallel
 * Gateway→Node round trips on a phone connection. This pins the cap: no more
 * than `FETCH_CONCURRENCY` fetches in flight, and the queue drains as they
 * settle (a queue that never hands the slot on would be a hang, not a fix).
 */
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { AuthImage } from '../components/AuthImage'
import { useAuthStore } from '../stores/authStore'
import { clearAvatarCache } from '../lib/avatarCache'

/** A 200 image response — the shape `lib/avatarFetch` reads (status, headers, blob). */
function imageResponse(etag = '"v1"'): Response {
  return {
    ok: true,
    status: 200,
    headers: new Headers({ ETag: etag }),
    blob: async () => new Blob(['x']),
  } as unknown as Response
}

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const rows = 10

let host: HTMLDivElement
let root: Root
let active = 0
let maxActive = 0
let started = 0
const finish: Array<() => void> = []

beforeEach(() => {
  active = 0
  maxActive = 0
  started = 0
  finish.length = 0
  useAuthStore.setState({ accessToken: 'tok' })
  clearAvatarCache()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  // jsdom has no object URLs.
  URL.createObjectURL = vi.fn(() => 'blob:x')
  URL.revokeObjectURL = vi.fn()
  globalThis.fetch = vi.fn(() => {
    active += 1
    started += 1
    maxActive = Math.max(maxActive, active)
    return new Promise((resolve) => {
      finish.push(() => {
        active -= 1
        resolve(imageResponse())
      })
    })
  }) as unknown as typeof fetch
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
})

describe('AuthImage fetch queue', () => {
  it('keeps at most four fetches in flight and drains the queue', async () => {
    await act(async () => {
      root.render(
        <>
          {Array.from({ length: rows }, (_, i) => (
            <AuthImage key={i} src={`http://gw.test/a${i}.png`} fallback={null} />
          ))}
        </>,
      )
    })

    expect(started).toBe(4)
    expect(maxActive).toBe(4)

    // One slot frees up, exactly one queued fetch takes it.
    await act(async () => {
      finish.shift()?.()
    })
    expect(started).toBe(5)
    expect(maxActive).toBe(4)

    // Drain the rest: every row's fetch eventually runs, none twice.
    while (finish.length > 0) {
      await act(async () => {
        finish.shift()?.()
      })
    }
    expect(started).toBe(rows)
    expect(maxActive).toBe(4)
  })
})
