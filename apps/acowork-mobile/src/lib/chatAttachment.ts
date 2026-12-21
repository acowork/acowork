/**
 * Chat attachments on the mobile surfaces — the twin of Desktop's
 * `openChatAttachment`, split the same way: everything that can be decided
 * without a DOM lives here and is unit-tested, the components only paint.
 *
 * The rule this module exists to enforce: a chat attachment is a *file the
 * user uploaded*, so it is tappable and it says what it is (name + size) —
 * not `📎 name` in body text. The execution surface's `exec_attachments` stay
 * inert (ADR-100): those bytes belong to that run, not to this chat.
 */

import { fetchChatAttachmentBlob, fetchUserChatAttachmentBlob } from './api'

/** One row attachment as the chat store receives it (user service vocabulary:
 *  the wire field is `filename`, written server-side at upload — a client never
 *  sends a name, so naming this field anything else reads as always empty). */
export interface ChatAttachment {
  id: string
  filename: string
  mime: string
  size: number
}

export type AttachmentKind = 'image' | 'text' | 'other'

/** Text previews are capped: a 20 MB log is not a preview, it is a hang. */
export const TEXT_PREVIEW_MAX_BYTES = 2 * 1024 * 1024

/**
 * How tapping this attachment behaves. Derived from the mime the store
 * recorded at upload time — never from the filename, which the user controls.
 */
export function attachmentKind(mime: string): AttachmentKind {
  if (mime.startsWith('image/')) return 'image'
  if (isTextual(mime)) return 'text'
  return 'other'
}

/**
 * Textual enough to show in-app. `application/json` / `+xml` / `+json` are
 * text with extra syllables; a `text/*` type the platform cannot decode
 * (e.g. `text/csv` with an odd charset) still renders acceptably as UTF-8.
 */
export function isTextual(mime: string): boolean {
  const m = mime.toLowerCase()
  return (
    m.startsWith('text/') ||
    m === 'application/json' ||
    m.endsWith('+json') ||
    m.endsWith('+xml') ||
    m === 'application/xml' ||
    m === 'application/javascript' ||
    m === 'application/yaml' ||
    m === 'application/x-yaml'
  )
}

/** `900B` / `12KB` / `3.4MB` — the same shape the router's own `human_size`
 *  writes into `[attachments]` lines, so a file weighs the same here as in the
 *  context the router decides from. (Desktop's capsule writes `12.0 KB` for the
 *  same file; the two are cosmetic siblings, not one function — see
 *  `AttachmentCapsule.formatAttachmentSize`.) */
export function humanSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0B'
  if (bytes < 1024) return `${Math.round(bytes)}B`
  const kb = bytes / 1024
  if (kb < 1024) return `${Math.round(kb)}KB`
  return `${(kb / 1024).toFixed(1)}MB`
}

/**
 * Where one attachment's bytes come from.
 *
 * Two channels, two blob stores: a group/agent turn lives under a chat session
 * (`/api/chat-sessions/{id}/files/{aid}`), a 1:1 human thread under the users
 * service (`/api/users/{me}/chats/{cid}/files/{aid}`). The viewer must not know
 * which — it paints bytes — so the route is injected as a source, and `scope`
 * namespaces the object-URL cache because an id is only unique inside its
 * channel.
 */
export interface AttachmentSource {
  scope: string
  /** `thumb` asks for the sidecar the service wrote at upload (a downscaled
   *  jpeg / the opening lines) — what a row paints. The viewer always fetches
   *  the full blob. */
  blob: (attachmentId: string, opts?: { thumb?: boolean }) => Promise<Blob>
}

const sources = new Map<string, AttachmentSource>()

/** Cached by scope so a screen re-rendering on a poll tick hands the viewer the
 *  same object identity (the load effect keys on it). */
function sourceFor(
  scope: string,
  blob: (attachmentId: string, opts?: { thumb?: boolean }) => Promise<Blob>,
): AttachmentSource {
  let s = sources.get(scope)
  if (!s) {
    s = { scope, blob }
    sources.set(scope, s)
  }
  return s
}

/** A chat session's attachments (group chat, agent 1:1). */
export function chatSessionSource(chatSessionId: string): AttachmentSource {
  return sourceFor(
    `session/${chatSessionId}`,
    (id, opts) => fetchChatAttachmentBlob(chatSessionId, id, opts),
  )
}

/** A 1:1 human thread's attachments (the users channel). */
export function userChatSource(me: string, chatId: string): AttachmentSource {
  return sourceFor(
    `user/${me}/${chatId}`,
    (id, opts) => fetchUserChatAttachmentBlob(me, chatId, id, opts),
  )
}

/**
 * Object URLs for attachment bytes, one per attachment (and one per variant: a
 * thumbnail and its full file are different bytes, so different URLs).
 *
 * Memoized because a thread re-renders on every poll tick and each miss would
 * otherwise re-download the same blob. Failures are evicted so a flaky fetch is
 * not cached as permanent.
 *
 * It is a bounded LRU and an evicted URL is REVOKED. "A URL dies with the
 * WebView" is not true of a session that is scrolled for an hour: every blob a
 * thread ever showed stays resident, and a screenshot-heavy group reaches
 * hundreds of megabytes of pixels the screen is not looking at. The bound sits
 * far above the number of tiles a viewport can hold, so an entry is freed long
 * before the row that used it can be on screen.
 */
const BLOB_CACHE_MAX = 48
const blobUrls = new Map<string, Promise<string>>()
/** Keys whose object URL exists. A settled flag is what makes an entry
 *  evictable: revoking an in-flight one hands its awaiting caller a dead URL —
 *  a broken image, not a cache miss. */
const settled = new Set<string>()

/** Move an entry to the young end (Map order is the recency order). */
function touch(key: string, url: Promise<string>): Promise<string> {
  blobUrls.delete(key)
  blobUrls.set(key, url)
  return url
}

/**
 * Free the least recently used URLs until the cache is inside its bound.
 *
 * `keep` is the entry the caller is about to paint, so a burst of first loads
 * cannot evict each other's results; when nothing else may go, the cache runs
 * one entry over its bound until those downloads finish.
 */
function evictOldest(keep: string): void {
  while (blobUrls.size > BLOB_CACHE_MAX) {
    let victim: [string, Promise<string>] | null = null
    for (const pair of blobUrls) {
      if (pair[0] !== keep && settled.has(pair[0])) {
        victim = pair
        break
      }
    }
    if (!victim) return
    blobUrls.delete(victim[0])
    settled.delete(victim[0])
    victim[1].then(
      (u) => URL.revokeObjectURL(u),
      () => {},
    )
  }
}

export function attachmentObjectUrl(
  source: AttachmentSource,
  attachmentId: string,
  opts?: { thumb?: boolean },
): Promise<string> {
  const key = `${source.scope}/${attachmentId}${opts?.thumb ? '#thumb' : ''}`
  const hit = blobUrls.get(key)
  if (hit) return touch(key, hit)
  const url = source.blob(attachmentId, opts).then((blob) => {
    const objectUrl = URL.createObjectURL(blob)
    // Only now is this entry a legal victim — and the eviction the download
    // triggers is the one that keeps the bound while a burst is in flight.
    if (blobUrls.get(key) === url) settled.add(key)
    else URL.revokeObjectURL(objectUrl)
    evictOldest(key)
    return objectUrl
  })
  url.catch(() => {
    // Only drop the entry this fetch created — a retry may have replaced it.
    if (blobUrls.get(key) === url) {
      blobUrls.delete(key)
      settled.delete(key)
    }
  })
  touch(key, url)
  evictOldest(key)
  return url
}

/** Test seam: drop the cache, revoking what it still holds. */
export function resetAttachmentObjectUrls(): void {
  for (const url of blobUrls.values()) {
    url.then(
      (u) => URL.revokeObjectURL(u),
      () => {},
    )
  }
  blobUrls.clear()
  settled.clear()
}

/**
 * The attachment's opening lines, or `null` when there is nothing to show
 * (binary, oversized, gone). Callers treat `null` as "fall back to the
 * external-open path", never as an error to surface.
 */
export async function fetchAttachmentText(
  source: AttachmentSource,
  attachment: ChatAttachment,
): Promise<string | null> {
  if (attachment.size > TEXT_PREVIEW_MAX_BYTES) return null
  try {
    const blob = await source.blob(attachment.id)
    const text = await blob.text()
    return text.trim() ? text.slice(0, TEXT_PREVIEW_MAX_BYTES) : null
  } catch {
    return null
  }
}