/**
 * Authenticated image read, re-validated against the cached copy.
 *
 * Every avatar URL here sits behind the gateway bearer token, so a bare
 * `<img src>` cannot load it — the bytes must come through `fetch`. That is
 * also what makes a conditional read possible: the request carries
 * `If-None-Match` with the fingerprint of the bytes this device already holds
 * (`lib/avatarCache`), and the server answers `304` with no body when the
 * picture has not changed.
 *
 * The concurrency cap stays: the chat list mounts one `AuthImage` per row and
 * is not virtualised, so a 30-agent gateway would otherwise open 30 parallel
 * Gateway→Node round trips on one frame. Same 4-way cap the Desktop's
 * `AuthedImage` uses.
 */
import { getCachedAvatar, putCachedAvatar, type CachedAvatar } from './avatarCache'

const FETCH_CONCURRENCY = 4
let fetchActive = 0
const fetchQueue: Array<() => void> = []

function limited<T>(run: () => Promise<T>): Promise<T> {
    return new Promise<T>((resolve, reject) => {
        const start = (): void => {
            fetchActive += 1
            run()
                .then(resolve, reject)
                .finally(() => {
                    fetchActive -= 1
                    fetchQueue.shift()?.()
                })
        }
        if (fetchActive < FETCH_CONCURRENCY) start()
        else fetchQueue.push(start)
    })
}

function blobToDataUrl(blob: Blob): Promise<string> {
    return new Promise<string>((resolve, reject) => {
        const reader = new FileReader()
        reader.onload = () => resolve(String(reader.result))
        reader.onerror = () => reject(reader.error ?? new Error('avatar read failed'))
        reader.readAsDataURL(blob)
    })
}

/**
 * Read `src`, re-validating with the cached copy when there is one.
 *
 * Resolves to the picture to render, or `null` when there is nothing to show
 * (the caller keeps its fallback). A `304` resolves to the cached entry — the
 * bytes on the device were already the server's answer.
 */
export async function loadAvatar(src: string, token: string | null): Promise<CachedAvatar | null> {
    if (!src) return null
    const cached = getCachedAvatar(src)

    const headers: Record<string, string> = {}
    if (token) headers.Authorization = `Bearer ${token}`
    // Only a server that handed us a fingerprint told us how to ask again.
    if (cached?.etag) headers['If-None-Match'] = cached.etag

    const resp = await limited(() => fetch(src, { headers }))
    if (resp.status === 304) return cached
    if (!resp.ok) return null

    const dataUrl = await blobToDataUrl(await resp.blob())
    const entry: CachedAvatar = { dataUrl, etag: resp.headers.get('ETag') ?? '' }
    putCachedAvatar(src, entry)
    return entry
}
