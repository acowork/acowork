/**
 * Mobile chat attachments (P3): capsule semantics, the viewer's three shapes,
 * and the row wiring that connects them.
 *
 * The bug these exist for is a parity bug: the chat's uploaded files rendered
 * as `📎 name` body text — no size, no icon, no tap — while the same file on
 * the desktop surface was a capsule that opened. So the assertions are about
 * what the pixels promise: a `<button>` (not a span), a name, a size, and a
 * tap that reaches the parent's viewer.
 */
import { describe, expect, it, vi, beforeEach, afterEach } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { renderToStaticMarkup } from 'react-dom/server'
import type { ChatMessageRow } from '../lib/types'
import type { ChatAttachment } from '../lib/chatAttachment'
import {
  attachmentKind,
  attachmentObjectUrl,
  humanSize,
  isTextual,
  resetAttachmentObjectUrls,
  chatSessionSource,
} from '../lib/chatAttachment'
import { ChatAttachmentCapsule } from '../components/ChatAttachmentCapsule'
import { MessageAttachments } from '../components/MessageAttachments'
import { AttachmentViewer } from '../components/AttachmentViewer'
import { RowView, type RowProps } from '../screens/chat/AgentChatScreen'

// Partial mock: only the bytes fetch is stubbed. `setAuthBridge` (installed by
// authStore at module load) must stay real, or importing the chat screen blows
// up before a single assertion runs.
vi.mock('../lib/api', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../lib/api')>()),
  fetchChatAttachmentBlob: vi.fn(),
}))

const api = await import('../lib/api')

const PNG: ChatAttachment = { id: 'att-1', filename: 'shot.png', mime: 'image/png', size: 348_160 }
const LOG: ChatAttachment = { id: 'att-2', filename: 'build.log', mime: 'text/plain', size: 2_048 }
const PDF: ChatAttachment = { id: 'att-3', filename: 'report.pdf', mime: 'application/pdf', size: 12_288 }

describe('attachment classification', () => {
  it('classifies by mime, never by filename', () => {
    expect(attachmentKind('image/png')).toBe('image')
    expect(attachmentKind('text/plain')).toBe('text')
    expect(attachmentKind('application/json')).toBe('text')
    expect(attachmentKind('application/pdf')).toBe('other')
    // A user-named "shot.png" carrying a PDF mime is a PDF: the store's mime
    // is what was uploaded, the name is what the user typed.
    expect(attachmentKind('application/octet-stream')).toBe('other')
  })

  it('treats json/xml/js as text and binary as not', () => {
    expect(isTextual('application/json')).toBe(true)
    expect(isTextual('application/problem+json')).toBe(true)
    expect(isTextual('image/svg+xml')).toBe(true)
    expect(isTextual('application/javascript')).toBe(true)
    expect(isTextual('application/zip')).toBe(false)
    expect(isTextual('image/png')).toBe(false)
  })

  it('formats sizes the way the desktop chip and the router do', () => {
    expect(humanSize(0)).toBe('0B')
    expect(humanSize(900)).toBe('900B')
    expect(humanSize(12_288)).toBe('12KB')
    expect(humanSize(348_160)).toBe('340KB')
    expect(humanSize(3_565_158)).toBe('3.4MB')
    // A tombstoned row can carry nonsense; the chip must still paint.
    expect(humanSize(Number.NaN)).toBe('0B')
  })
})

describe('attachment capsule', () => {
  it('is a real button carrying name and size', () => {
    const html = renderToStaticMarkup(
      <ChatAttachmentCapsule attachment={PNG} onOpen={() => {}} />,
    )
    expect(html).toContain('<button')
    expect(html).toContain('chat-attachment-tappable')
    expect(html).toContain('shot.png')
    expect(html).toContain('340KB')
    // The old rendering: `📎 shot.png` as body text. Gone.
    expect(html).not.toContain('📎')
    expect(html).toContain('aria-label="shot.png，图片，340KB"')
  })

  it('spells the file type out for a screen reader', () => {
    expect(
      renderToStaticMarkup(<ChatAttachmentCapsule attachment={LOG} onOpen={() => {}} />),
    ).toContain('，文本，')
    expect(
      renderToStaticMarkup(<ChatAttachmentCapsule attachment={PDF} onOpen={() => {}} />),
    ).toContain('，文件，')
  })
})

describe('chat row wiring', () => {
  let container: HTMLDivElement
  let root: Root

  beforeEach(() => {
    resetAttachmentObjectUrls()
    // A row now paints a thumbnail tile for an image, and a tile needs bytes:
    // without these two stubs the image branch is the failure branch, which is
    // not what these cases are about.
    Object.defineProperty(URL, 'createObjectURL', {
      configurable: true,
      value: () => 'blob:test-url',
    })
    Object.defineProperty(URL, 'revokeObjectURL', { configurable: true, value: () => {} })
    vi.mocked(api.fetchChatAttachmentBlob).mockResolvedValue(new Blob(['png']))
    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
  })

  afterEach(() => {
    act(() => root.unmount())
    container.remove()
  })

  function rowWith(attachments: ChatAttachment[]): ChatMessageRow {
    return {
      seq: 1,
      ts: 1,
      from: 'u1',
      kind: 'user_message',
      body: '看看这个',
      to: 'a1',
      meta: {},
      attachments,
    } as unknown as ChatMessageRow
  }

  function propsWith(row: ChatMessageRow, onOpenAttachment: (a: ChatAttachment) => void): RowProps {
    return {
      row,
      chatSessionId: 'cs-1',
      isSelf: true,
      selfAvatar: 'me',
      selfName: 'me',
      agentAvatar: 'ag',
      agentName: 'agent',
      onJumpToExec: () => {},
      onReplyToRound: () => {},
      onOpenAttachment,
    }
  }

  it('renders one tappable capsule per uploaded file and reports the tap', () => {
    const opened: ChatAttachment[] = []
    act(() => {
      root.render(<RowView {...propsWith(rowWith([PNG, LOG]), (a) => opened.push(a))} />)
    })

    const capsules = container.querySelectorAll<HTMLButtonElement>('.chat-attachment-tappable')
    expect(capsules).toHaveLength(2)
    expect(capsules[0]!.textContent).toContain('shot.png')
    expect(capsules[1]!.textContent).toContain('build.log')

    act(() => capsules[1]!.click())
    expect(opened).toHaveLength(1)
    expect(opened[0]!.filename).toBe('build.log')
  })

  it('keeps an execution surface label inert (ADR-100 D12)', () => {
    const row = {
      ...rowWith([]),
      meta: { exec_attachments: [{ filename: 'report.docx', size: 10 }] },
    } as unknown as ChatMessageRow
    act(() => {
      root.render(<RowView {...propsWith(row, () => {})} />)
    })
    expect(container.querySelector('.chat-attachment-label')).not.toBeNull()
    expect(container.querySelectorAll('.chat-attachment-tappable')).toHaveLength(0)
  })
})

describe('attachment viewer', () => {
  let container: HTMLDivElement
  let root: Root

  beforeEach(() => {
    resetAttachmentObjectUrls()
    // jsdom implements neither: the viewer mint a `blob:` URL from fetched
    // bytes, and without a stub every image path would land in its failure
    // branch instead of the one under test.
    Object.defineProperty(URL, 'createObjectURL', {
      configurable: true,
      value: () => 'blob:test-url',
    })
    Object.defineProperty(URL, 'revokeObjectURL', { configurable: true, value: () => {} })
    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
  })

  afterEach(() => {
    act(() => root.unmount())
    container.remove()
    vi.clearAllMocks()
  })

  it('renders nothing when closed', () => {
    act(() => {
      root.render(<AttachmentViewer source={chatSessionSource('cs-1')} attachment={null} onClose={() => {}} />)
    })
    expect(container.innerHTML).toBe('')
  })

  it('opens an image full-screen and closes on a tap anywhere', async () => {
    vi.mocked(api.fetchChatAttachmentBlob).mockResolvedValue(new Blob(['png']))
    let closed = 0
    await act(async () => {
      root.render(
        <AttachmentViewer source={chatSessionSource('cs-1')} attachment={PNG} onClose={() => (closed += 1)} />,
      )
    })

    const img = container.querySelector<HTMLImageElement>('.attachment-lightbox-img')
    expect(img).not.toBeNull()
    expect(img!.getAttribute('src')).toContain('blob:')
    expect(container.textContent).toContain('shot.png')
    expect(container.textContent).toContain('340KB')

    act(() => container.querySelector<HTMLButtonElement>('.attachment-lightbox-surface')!.click())
    expect(closed).toBe(1)
  })

  it('says so when the blob is gone instead of showing a broken image', async () => {
    const { GatewayError } = await import('../lib/api')
    vi.mocked(api.fetchChatAttachmentBlob).mockRejectedValue(new GatewayError(404, 'gone'))
    await act(async () => {
      root.render(<AttachmentViewer source={chatSessionSource('cs-1')} attachment={PNG} onClose={() => {}} />)
    })
    expect(container.querySelector('.attachment-lightbox-img')).toBeNull()
    expect(container.textContent).toContain('图片已不可用')
  })

  it('previews a text attachment in a sheet', async () => {
    // jsdom's Blob has no `text()` (real WebViews do), so the reader is stubbed
    // rather than the module: what is under test is the cap/trim decision, not
    // the platform's blob decoder.
    vi.mocked(api.fetchChatAttachmentBlob).mockResolvedValue({
      text: async () => 'line one\nline two',
    } as unknown as Blob)
    await act(async () => {
      root.render(<AttachmentViewer source={chatSessionSource('cs-1')} attachment={LOG} onClose={() => {}} />)
    })
    // One extra microtask turn: the sheet starts in `loading` and settles on
    // the promise chain of the fetch, which act() alone does not drain.
    await act(async () => {})
    const pre = container.querySelector('.attachment-text')
    expect(pre).not.toBeNull()
    expect(pre!.textContent).toContain('line one')
    // The sheet names the file and its size, so a reader who scrolled past the
    // capsule still knows what they are looking at.
    expect(container.textContent).toContain('build.log · 2KB')
  })

  it('tells the truth about a type this build cannot paint', async () => {
    await act(async () => {
      root.render(<AttachmentViewer source={chatSessionSource('cs-1')} attachment={PDF} onClose={() => {}} />)
    })
    expect(container.querySelector('.attachment-text')).toBeNull()
    expect(container.textContent).toContain('无法在应用内预览')
    // A binary never triggers a download of bytes it cannot show.
    expect(api.fetchChatAttachmentBlob).not.toHaveBeenCalled()
  })
})
describe('the attachment row above a bubble', () => {
  let container: HTMLDivElement
  let root: Root
  const PNG = { id: 'att-1', filename: 'shot.png', mime: 'image/png', size: 4 * 1024 * 1024 }
  const LOG = { id: 'att-2', filename: 'run.log', mime: 'text/plain', size: 900 }

  beforeEach(() => {
    resetAttachmentObjectUrls()
    Object.defineProperty(URL, 'createObjectURL', {
      configurable: true,
      value: () => 'blob:test-url',
    })
    Object.defineProperty(URL, 'revokeObjectURL', { configurable: true, value: () => {} })
    vi.mocked(api.fetchChatAttachmentBlob).mockResolvedValue(new Blob(['png']))
    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
  })

  afterEach(() => {
    act(() => root.unmount())
    container.remove()
    vi.clearAllMocks()
  })

  it('paints nothing for a turn with no files', () => {
    act(() => {
      root.render(
        <MessageAttachments attachments={[]} source={chatSessionSource('cs-1')} onOpen={() => {}} side="own" />,
      )
    })
    expect(container.innerHTML).toBe('')
  })

  it('paints an image as a thumbnail tile, fetched at thumbnail size', async () => {
    act(() => {
      root.render(
        <MessageAttachments
          attachments={[PNG]}
          source={chatSessionSource('cs-1')}
          onOpen={() => {}}
          side="own"
        />,
      )
    })
    // While the bytes are still coming, the capsule describes the file; the
    // tile replaces it once there is something to draw.
    expect(container.querySelector('.chat-attachment-tappable')).not.toBeNull()
    await act(async () => {})
    // The tile is the row's own shape, and the request is the sidecar — a
    // thread of screenshots must not download every original to draw 56px.
    expect(container.querySelector('.attachment-thumb')).not.toBeNull()
    expect(container.querySelector('img.attachment-thumb-img')?.getAttribute('src')).toBe(
      'blob:test-url',
    )
    expect(api.fetchChatAttachmentBlob).toHaveBeenCalledWith('cs-1', 'att-1', { thumb: true })
  })

  it('keeps a name+size capsule for a non-image, and aligns the row to the turn', () => {
    act(() => {
      root.render(
        <MessageAttachments
          attachments={[LOG]}
          source={chatSessionSource('cs-1')}
          onOpen={() => {}}
          side="peer"
        />,
      )
    })
    expect(container.querySelector('.msg-attachments-peer')).not.toBeNull()
    expect(container.querySelector('.chat-attachment-tappable')).not.toBeNull()
    expect(container.querySelector('.attachment-thumb')).toBeNull()
    expect(container.textContent).toContain('run.log')
  })
})

describe('attachmentObjectUrl cache', () => {
  // A thread is scrolled for an hour at a time, so the blob cache is the one
  // place in the app where "the page will clean it up" is not true: every URL
  // kept is pixels the WebView cannot free.
  let created: string[] = []
  let revoked: string[] = []

  beforeEach(async () => {
    created = []
    revoked = []
    Object.defineProperty(URL, 'createObjectURL', {
      configurable: true,
      value: () => {
        const u = `blob:${created.length}`
        created.push(u)
        return u
      },
    })
    Object.defineProperty(URL, 'revokeObjectURL', {
      configurable: true,
      value: (u: string) => revoked.push(u),
    })
    resetAttachmentObjectUrls()
    // The reset above revokes the *previous* test's cache through `.then`, so
    // those revocations would otherwise land in this test's `revoked`.
    await new Promise((r) => setTimeout(r, 0))
    revoked = []
  })

  it('bounds itself and revokes what it drops', async () => {
    let fetched = 0
    const source = {
      scope: 'thread',
      blob: async () => {
        fetched += 1
        return new Blob([String(fetched)])
      },
    }
    for (let i = 0; i < 49; i += 1) await attachmentObjectUrl(source, `a${i}`)
    expect(created).toHaveLength(49)
    // One over the bound: the least recently used URL is gone and revoked.
    expect(revoked).toEqual(['blob:0'])

    // A hit renews the entry instead of re-downloading it…
    const before = fetched
    await attachmentObjectUrl(source, 'a48')
    expect(fetched).toBe(before)
    // …and that renewal is what keeps it alive while older ones are dropped:
    // the two new entries take `a1` and `a2` as victims, not `a48`.
    for (let i = 49; i < 51; i += 1) await attachmentObjectUrl(source, `a${i}`)
    expect(revoked).toEqual(['blob:0', 'blob:1', 'blob:2'])
  })

  it('never revokes a URL that is still downloading', async () => {
    // A thread whose images are all in flight is exactly when the bound is
    // crossed hardest, and exactly when evicting a pending entry would paint a
    // broken tile: the caller is still awaiting that very promise.
    const release: ((blob: Blob) => void)[] = []
    const source = {
      scope: 'thread',
      blob: () => new Promise<Blob>((resolve) => release.push(resolve)),
    }
    const pending = Array.from({ length: 49 }, (_, i) => attachmentObjectUrl(source, `a${i}`))
    await Promise.resolve()
    expect(revoked).toEqual([])

    release.forEach((resolve, i) => resolve(new Blob([String(i)])))
    const urls = await Promise.all(pending)
    await new Promise((r) => setTimeout(r, 0))
    // One over the bound, so exactly one settled victim goes — and it is the
    // least recently used, never the entry the caller is about to paint.
    expect(urls).toHaveLength(49)
    expect(revoked).toEqual(['blob:0'])
  })
})
