/**
 * AuthImage — renders an image the gateway serves behind the bearer token.
 *
 * Rendering order is cache first, network second: the device's cached copy
 * (keyed by URL, `lib/avatarCache`) paints immediately, and the fetch that
 * follows re-validates it with the cached fingerprint instead of re-downloading
 * the picture (`lib/avatarFetch`). Falls back to `fallback` only when neither
 * exists.
 *
 * The avatar-file endpoints require auth; a bare <img src> cannot send the
 * Authorization header, so the bytes are fetched explicitly.
 */
import { useEffect, useState, type CSSProperties, type ReactNode } from 'react'
import { useAuthStore } from '../stores/authStore'
import { getCachedAvatar } from '../lib/avatarCache'
import { loadAvatar } from '../lib/avatarFetch'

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
  /** The re-validated picture, tagged with the URL it belongs to. */
  const [loaded, setLoaded] = useState<{ src: string; dataUrl: string } | null>(null)

  // Synchronous on purpose: a cached avatar must be in the first paint, so the
  // row never flashes its fallback. Only a cache miss waits for the network.
  const cached = src ? getCachedAvatar(src) : null
  const dataUrl = cached?.dataUrl ?? (loaded && loaded.src === src ? loaded.dataUrl : null)

  useEffect(() => {
    if (!src) return
    const token = useAuthStore.getState().accessToken
    let cancelled = false

    loadAvatar(src, token)
      .then((entry) => {
        if (!entry || cancelled) return
        setLoaded((prev) =>
          prev && prev.src === src && prev.dataUrl === entry.dataUrl
            ? prev
            : { src, dataUrl: entry.dataUrl },
        )
      })
      .catch(() => {
        /* network error — the cached copy, if any, is already on screen */
      })

    return () => {
      cancelled = true
    }
  }, [src])

  if (!dataUrl) return <>{fallback}</>
  return <img src={dataUrl} alt={alt ?? ''} className={className} style={style} />
}
