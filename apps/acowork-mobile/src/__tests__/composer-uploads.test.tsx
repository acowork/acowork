/**
 * The composer's upload pipeline: byte progress → chip, and cancel.
 *
 * Two levels are pinned here. The hook owns the pending list's state machine
 * (uploading → ready / error, and an aborted chip that disappears instead of
 * flipping to a failure the user caused). The api owns the transport contract:
 * XHR is the only browser API that reports upload bytes, so the wiring of
 * `upload.onprogress`, the multipart body and the reply normalization is worth
 * a fake transport rather than a comment.
 */
import { describe, expect, it, vi, beforeEach, afterEach } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { useComposerUploads, type ComposerUploads } from '../lib/useComposerUploads'
import { fetchUserChatAttachmentBlob, setAuthBridge, uploadChatAttachment } from '../lib/api'

/** Minimal hook harness — this repo tests hooks by rendering a collector, not
 *  by pulling in a testing-library. */
function mountHook<T>(useHook: () => T): { get current(): T; unmount(): void } {
  let latest!: T
  const roots: Root[] = []
  function Collector() {
    latest = useHook()
    return null
  }
  const container = document.createElement('div')
  document.body.appendChild(container)
  const root = createRoot(container)
  act(() => root.render(<Collector />))
  roots.push(root)
  return {
    get current() {
      return latest
    },
    unmount() {
      for (const r of roots) act(() => r.unmount())
      container.remove()
    },
  }
}

const png = (name = 'a.png') => new File(['x'], name, { type: 'image/png' })

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

describe('useComposerUploads', () => {
  afterEach(() => {
    document.body.innerHTML = ''
  })

  it('turns progress callbacks into per-chip byte counts', async () => {
    let progress!: (sent: number) => void
    let resolve!: (v: { id: string; name: string; size: number }) => void
    const upload = vi.fn(
      (_f: File, onProgress: (sent: number) => void) => {
        progress = onProgress
        return new Promise<{ id: string; name: string; size: number }>((r) => {
          resolve = r
        })
      },
    )
    const hook = mountHook<ComposerUploads>(() => useComposerUploads(upload))

    act(() => hook.current.addFiles([png()]))
    expect(hook.current.uploads).toHaveLength(1)
    expect(hook.current.uploads[0]!.status).toBe('uploading')
    expect(hook.current.uploads[0]!.sentBytes).toBe(0)

    act(() => progress(1024))
    expect(hook.current.uploads[0]!.sentBytes).toBe(1024)
    expect(hook.current.readyIds()).toEqual([])

    await act(async () => {
      resolve({ id: 'att-1', name: 'a.png', size: 2048 })
    })
    expect(hook.current.uploads[0]!.status).toBe('ready')
    expect(hook.current.readyIds()).toEqual(['att-1'])
    // The server's size wins over the local guess (a re-encoded photo differs).
    expect(hook.current.uploads[0]!.size).toBe(2048)
    hook.unmount()
  })

  it('aborts a chip the user removes, and keeps a failure visible', async () => {
    const seen: AbortSignal[] = []
    let reject!: (e: unknown) => void
    const upload = vi.fn(
      (_f: File, _p: (s: number) => void, signal: AbortSignal) => {
        seen.push(signal)
        return new Promise<{ id: string; name: string; size: number }>((_r, rj) => {
          reject = rj
        })
      },
    )
    const hook = mountHook<ComposerUploads>(() => useComposerUploads(upload))

    act(() => hook.current.addFiles([png('a.png'), png('b.png')]))
    expect(hook.current.uploads).toHaveLength(2)
    act(() => hook.current.remove(hook.current.uploads[0]!.key))
    expect(hook.current.uploads.map((u) => u.name)).toEqual(['b.png'])
    expect(seen[0]!.aborted).toBe(true)

    // The survivor fails on its own: the chip stays, marked failed, so a send
    // cannot silently drop the file the user attached.
    act(() => reject(new Error('boom')))
    await act(async () => {})
    expect(hook.current.uploads[0]!.status).toBe('error')
    expect(hook.current.readyIds()).toEqual([])
    hook.unmount()
  })
})

/* ------------------------------------------------------------------ */
/* transport: XHR wiring                                               */
/* ------------------------------------------------------------------ */

class FakeXHR {
  static last: FakeXHR | null = null
  status = 200
  responseText = '{}'
  url = ''
  method = ''
  body: FormData | null = null
  headers: Record<string, string> = {}
  onload: (() => void) | null = null
  onerror: (() => void) | null = null
  ontimeout: (() => void) | null = null
  timeout = 0
  upload: { onprogress: ((e: { lengthComputable: boolean; loaded: number }) => void) | null } = {
    onprogress: null,
  }
  open(method: string, url: string) {
    this.method = method
    this.url = url
    FakeXHR.last = this
  }
  setRequestHeader(k: string, v: string) {
    this.headers[k] = v
  }
  send(body: FormData) {
    this.body = body
  }
  abort = vi.fn()
  finish(status: number, text: string) {
    this.status = status
    this.responseText = text
    this.onload?.()
  }
}

const realXHR = globalThis.XMLHttpRequest

beforeEach(() => {
  FakeXHR.last = null
  globalThis.XMLHttpRequest = FakeXHR as unknown as typeof XMLHttpRequest
  setAuthBridge({
    baseUrl: () => 'http://gw.test:19876',
    accessToken: () => 'tok-1',
    refresh: async () => 'tok-2',
    sessionExpired: () => {},
  })
})
afterEach(() => {
  globalThis.XMLHttpRequest = realXHR
})

describe('uploadChatAttachment', () => {
  it('posts multipart to the session route and normalizes the reply', async () => {
    const sent: number[] = []
    const p = uploadChatAttachment('chat-9', png('shot.jpg'), (n) => sent.push(n))
    const xhr = FakeXHR.last!
    expect(xhr.method).toBe('POST')
    expect(xhr.url).toBe('http://gw.test:19876/api/chat-sessions/chat-9/files')
    expect(xhr.headers['Authorization']).toBe('Bearer tok-1')
    // The boundary belongs to the browser: setting Content-Type by hand is how
    // a multipart body stops being parseable.
    expect(xhr.headers['Content-Type']).toBeUndefined()
    expect((xhr.body!.get('file') as File).name).toBe('shot.jpg')

    xhr.upload.onprogress!({ lengthComputable: true, loaded: 340 })
    expect(sent).toEqual([340])

    xhr.finish(200, JSON.stringify({ document_id: 'doc-1', filename: 'shot.jpg', size_bytes: 340 }))
    await expect(p).resolves.toEqual({ id: 'doc-1', name: 'shot.jpg', size: 340 })
  })

  it('rotates once on 401 and reports the retry as final', async () => {
    const p = uploadChatAttachment('chat-9', png())
    const first = FakeXHR.last!
    first.finish(401, 'unauthorized')
    // The retry is a fresh request; let its microtasks run before judging.
    await act(async () => {})
    expect(first.abort).not.toHaveBeenCalled()
    const second = FakeXHR.last!
    expect(second).not.toBe(first)
    expect(second.headers['Authorization']).toBe('Bearer tok-2')
    second.finish(401, 'unauthorized')
    await expect(p).rejects.toMatchObject({ status: 401 })
  })

  it('bounds a stalled transfer and stops listening once it settles', async () => {
    const controller = new AbortController()
    const p = uploadChatAttachment('chat-9', png(), undefined, controller.signal)
    const xhr = FakeXHR.last!
    // `ontimeout` is wired, so a timeout has to be set: without one a dead
    // socket leaves the chip spinning and the send waiting on nothing.
    expect(xhr.timeout).toBe(5 * 60 * 1000)

    xhr.finish(200, JSON.stringify({ document_id: 'doc-1', filename: 'shot.jpg', size_bytes: 1 }))
    await expect(p).resolves.toMatchObject({ id: 'doc-1' })
    // Settled: the abort rung is detached, so a later cancel cannot reach a
    // finished request (and the listener cannot pile up across uploads).
    controller.abort()
    expect(xhr.abort).not.toHaveBeenCalled()
  })
})

describe('fetchUserChatAttachmentBlob', () => {
  it('reads a 1:1 thread attachment from the users route', async () => {
    const urls: string[] = []
    const realFetch = globalThis.fetch
    globalThis.fetch = (async (url: string) => {
      urls.push(String(url))
      return {
        ok: true,
        status: 200,
        blob: async () => new Blob(['bytes'], { type: 'image/jpeg' }),
      }
    }) as typeof fetch
    try {
      const blob = await fetchUserChatAttachmentBlob('alice', 'alice|bob', 'att-7', {
        thumb: true,
      })
      expect(blob.size).toBe(5)
      // The thread id is the pair key; both halves must survive encoding, and
      // the thumbnail flag is a query, not a path segment.
      expect(urls[0]).toBe(
        'http://gw.test:19876/api/users/alice/chats/alice%7Cbob/files/att-7?thumb=1',
      )
    } finally {
      globalThis.fetch = realFetch
    }
  })
})
