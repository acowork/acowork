/**
 * AuthImage — fetches an image URL with the gateway bearer token and renders
 * the result as a blob: URL. Falls back to `fallback` on failure or while loading.
 *
 * The avatar-file endpoints require auth; a bare <img src> cannot send the
 * Authorization header, so we fetch explicitly and produce a blob.
 */
import { useEffect, useState, type CSSProperties, type ReactNode } from 'react'
import { useAuthStore } from '../stores/authStore'

/**
 * Cap on in-flight avatar fetches. The inbox renders one `AuthImage` per row
 * and is not virtualised, so a 30-agent gateway mounted 30 parallel requests
 * at once — each one a Gateway→Node round trip, on a phone connection. The
 * same 4-way cap the Desktop's `AuthedImage` uses.
 */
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

export function AuthImage({
  src,
  alt,
  className,
  style,
  fallback,
}: {
  src: string | null
  alt?: string
  className?: string
  style?: CSSProperties
  fallback: ReactNode
}) {
  const [blobUrl, setBlobUrl] = useState<string | null>(null)

  useEffect(() => {
    setBlobUrl(null)
    if (!src) return

    const token = useAuthStore.getState().accessToken
    let cancelled = false
    let objectUrl: string | null = null

    limited(() =>
      fetch(src, {
        headers: token ? { Authorization: `Bearer ${token}` } : {},
      }),
    )
      .then((resp) => {
        if (!resp.ok) return null
        return resp.blob()
      })
      .then((blob) => {
        if (!blob || cancelled) return
        objectUrl = URL.createObjectURL(blob)
        setBlobUrl(objectUrl)
      })
      .catch(() => {
        /* network error — show fallback */
      })

    return () => {
      cancelled = true
      if (objectUrl) URL.revokeObjectURL(objectUrl)
    }
  }, [src])

  if (!blobUrl) return <>{fallback}</>
  return <img src={blobUrl} alt={alt ?? ''} className={className} style={style} />
}
