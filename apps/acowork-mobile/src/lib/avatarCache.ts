/**
 * Avatar cache — the image bytes this device already downloaded, and the
 * fingerprint that proves they are still current.
 *
 * Why a cache at all: an avatar URL is a *path*, not a content address. The
 * same `?path=assets/avatar.png` is overwritten in place when someone picks a
 * new picture, so the URL can neither invalidate the cached copy nor justify
 * trusting it. The server's `ETag` is the answer — it is the fingerprint of
 * the exact bytes it last served, so a conditional read (`If-None-Match`)
 * re-validates at one round trip and zero image bytes, and a `304` means the
 * picture on screen was already right.
 *
 * So a cached entry is (bytes, etag). Both are needed: the bytes so the first
 * paint costs no network, the etag so the revalidation that follows costs no
 * bandwidth.
 *
 * Persistence is `localStorage` (the WebView's only synchronous store — a cold
 * start must render from cache before any network call, which rules out
 * IndexedDB's async read). Writes are coalesced: the list mounts one
 * `AuthImage` per row, and synchronously re-stringifying the whole cache 30
 * times on one frame would cost more than the requests it saves.
 */
/** Storage key. Versioned: a shape change must not be read as the old one. */
const STORAGE_KEY = 'acowork.avatar.cache.v1'

/** Entries kept before the least-recently-used ones go. */
const MAX_ENTRIES = 120

/** Budget for the persisted JSON, in characters (data URLs are strings). */
const MAX_CHARS = 1_500_000

/** Coalescing window for the storage write, in ms. */
const FLUSH_DELAY_MS = 250

/** What the UI needs: the picture, and the token that re-validates it. */
export interface CachedAvatar {
    /** The bytes as a `data:` URL — what `<img src>` renders. */
    dataUrl: string
    /** The server's `ETag` for those bytes (quoted), or `''` if it sent none. */
    etag: string
}

interface Entry extends CachedAvatar {
    /** Last use, ms since epoch — the LRU order. */
    usedAt: number
}

let entries: Map<string, Entry> | null = null
let flushTimer: ReturnType<typeof setTimeout> | null = null

function storage(): Storage | null {
    try {
        return window.localStorage
    } catch {
        return null
    }
}

/** The entry map, loaded from storage on first use. */
function load(): Map<string, Entry> {
    if (entries) return entries
    entries = new Map()
    const raw = storage()?.getItem(STORAGE_KEY)
    if (!raw) return entries
    try {
        const parsed: unknown = JSON.parse(raw)
        if (parsed && typeof parsed === 'object') {
            for (const [src, value] of Object.entries(parsed as Record<string, unknown>)) {
                const entry = asEntry(value)
                if (entry) entries.set(src, entry)
            }
        }
    } catch {
        /* corrupt cache — start empty rather than fail the render */
    }
    return entries
}

function asEntry(value: unknown): Entry | null {
    if (!value || typeof value !== 'object') return null
    const { dataUrl, etag, usedAt } = value as Record<string, unknown>
    if (typeof dataUrl !== 'string' || !dataUrl.startsWith('data:')) return null
    return {
        dataUrl,
        etag: typeof etag === 'string' ? etag : '',
        usedAt: typeof usedAt === 'number' ? usedAt : 0,
    }
}

/** Characters this entry costs in the persisted JSON. */
function sizeOf(src: string, entry: Entry): number {
    return src.length + entry.dataUrl.length + entry.etag.length + 32
}

/** Drop least-recently-used entries until the cache fits its budget. */
function evict(map: Map<string, Entry>): void {
    if (map.size <= MAX_ENTRIES) {
        let total = 0
        for (const [src, entry] of map) total += sizeOf(src, entry)
        if (total <= MAX_CHARS) return
    }
    const byAge = [...map.entries()].sort((a, b) => a[1].usedAt - b[1].usedAt)
    let total = 0
    for (const [src, entry] of map) total += sizeOf(src, entry)
    for (const [src, entry] of byAge) {
        if (map.size <= MAX_ENTRIES && total <= MAX_CHARS) break
        map.delete(src)
        total -= sizeOf(src, entry)
    }
}

/** Write `map` to storage. False when the WebView refused (quota). */
function persist(store: Storage, map: Map<string, Entry>): boolean {
    const plain: Record<string, Entry> = {}
    for (const [src, entry] of map) plain[src] = entry
    try {
        store.setItem(STORAGE_KEY, JSON.stringify(plain))
        return true
    } catch {
        return false
    }
}

/** Write the cache to storage now. Exported for the tests. */
export function flushAvatarCache(): void {
    if (flushTimer !== null) {
        clearTimeout(flushTimer)
        flushTimer = null
    }
    const store = storage()
    if (!store) return
    const map = load()
    evict(map)
    if (persist(store, map)) return

    // The WebView refused the write: shed the oldest half and try once more.
    // The cache is an optimisation, never a correctness requirement — but a
    // copy that survives this session in memory is still worth keeping, so
    // only the shed entries are dropped.
    const oldest = [...map.entries()]
        .sort((a, b) => a[1].usedAt - b[1].usedAt)
        .slice(0, Math.ceil(map.size / 2))
    for (const [src] of oldest) map.delete(src)
    if (persist(store, map)) return
    try {
        store.removeItem(STORAGE_KEY)
    } catch {
        /* ignore */
    }
}

/** The cached copy of `src`, or `null` when the device has none. */
export function getCachedAvatar(src: string): CachedAvatar | null {
    if (!src) return null
    const entry = load().get(src)
    if (!entry) return null
    entry.usedAt = Date.now()
    return entry
}

/** Remember the bytes just fetched for `src`. */
export function putCachedAvatar(src: string, avatar: CachedAvatar): void {
    if (!src) return
    load().set(src, { ...avatar, usedAt: Date.now() })
    if (flushTimer === null) {
        flushTimer = setTimeout(() => {
            flushTimer = null
            flushAvatarCache()
        }, FLUSH_DELAY_MS)
    }
}

/** Forget everything. The cache is derived data — logging out may drop it. */
export function clearAvatarCache(): void {
    entries = new Map()
    if (flushTimer !== null) {
        clearTimeout(flushTimer)
        flushTimer = null
    }
    try {
        storage()?.removeItem(STORAGE_KEY)
    } catch {
        /* ignore */
    }
}
