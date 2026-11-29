/**
 * The attachment viewer — what a tap on a capsule opens.
 *
 * Three shapes, one component, because they share one lifecycle (open, load,
 * close) and differ only in how the bytes are painted:
 *
 * - `image`: full-screen on a black backdrop, the way every phone photo viewer
 *   does it. A chat screenshot thumbnailed to 56pt is a picture of a picture.
 * - `text`:  a sheet with the opening text, monospaced and capped.
 * - `other`: a sheet that states what the file is and that this build cannot
 *   paint it. Android has no `<a download>` for a `blob:` URL and the Gateway's
 *   attachment route is bearer-guarded, so an external "open with" needs a
 *   FileProvider intent from the native shell (see the note in the sheet).
 *   Saying so is the honest outcome; a dead capsule would just read as broken.
 */
import { t as tr } from '../i18n'
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react'

import { Sheet } from './ui'
import type { ChatAttachment } from '../lib/chatAttachment'
import {
  attachmentKind,
  attachmentObjectUrl,
  fetchAttachmentText,
  humanSize,
} from '../lib/chatAttachment'
import {
  clampZoom,
  distance,
  fitScale,
  midpoint,
  wheelZoomFactor,
  zoomAnchorDrift,
  type Pt,
  type Size,
} from '../lib/imageZoom'

export function AttachmentViewer({
  chatSessionId,
  attachment,
  onClose,
}: {
  chatSessionId: string
  /** `null` = closed. One prop drives open/closed so the load state can never
   *  outlive the file it belongs to. */
  attachment: ChatAttachment | null
  onClose: () => void
}) {
  if (!attachment) return null
  const kind = attachmentKind(attachment.mime)
  if (kind === 'image') {
    return (
      <ImageAttachmentViewer
        chatSessionId={chatSessionId}
        attachment={attachment}
        onClose={onClose}
      />
    )
  }
  return <SheetAttachmentViewer chatSessionId={chatSessionId} attachment={attachment} kind={kind} onClose={onClose} />
}

function ImageAttachmentViewer({
  chatSessionId,
  attachment,
  onClose,
}: {
  chatSessionId: string
  attachment: ChatAttachment
  onClose: () => void
}) {
  const [url, setUrl] = useState<string | null>(null)
  const [failed, setFailed] = useState(false)

  useEffect(() => {
    let cancelled = false
    setUrl(null)
    setFailed(false)
    attachmentObjectUrl(chatSessionId, attachment.id)
      .then((u) => {
        if (!cancelled) setUrl(u)
      })
      .catch(() => {
        if (!cancelled) setFailed(true)
      })
    return () => {
      cancelled = true
    }
  }, [chatSessionId, attachment.id])

  if (url) {
    return (
      <ZoomableImage
        url={url}
        filename={attachment.filename}
        onClose={onClose}
        bar={
          <div className="attachment-lightbox-bar">
            <span className="attachment-lightbox-name">{attachment.filename}</span>
            <span className="attachment-lightbox-size">{humanSize(attachment.size)}</span>
          </div>
        }
      />
    )
  }

  return (
    <div
      className="attachment-lightbox"
      role="dialog"
      aria-modal="true"
      aria-label={attachment.filename}
    >
      <div className="attachment-lightbox-surface">
        <span className="attachment-lightbox-status">
          {failed ? tr('图片已不可用') : tr('加载中…')}
        </span>
      </div>
      <div className="attachment-lightbox-bar">
        <span className="attachment-lightbox-name">{attachment.filename}</span>
        <span className="attachment-lightbox-size">{humanSize(attachment.size)}</span>
      </div>
    </div>
  )
}

/**
 * The zoomable picture.
 *
 * The gestures it owns:
 *
 * - ONE finger drags the picture (only once it is zoomed in; at fit size a
 *   drag is a scroll, and a scroll does nothing here).
 * - TWO fingers pinch to zoom, anchored on the point between them.
 * - A wheel zooms, so the same bundle works in a desktop browser.
 * - A tap on the backdrop closes, as before.
 *
 * Why the maths lives in `lib/imageZoom.ts` and not here: a zoom that drifts
 * away from the fingers is a rule a human gets wrong every time, and it does
 * not need a DOM to be checked.
 *
 * Why the pointers are tracked by hand instead of with `touch-action`:
 * `touch-action: none` would kill the browser's own pinch-to-zoom on the
 * PAGE as well, which is a much bigger loss than this overlay's. The
 * listeners are attached to the image's stage only, and the stage stops the
 * event from reaching the document.
 */
function ZoomableImage({
  url,
  filename,
  onClose,
  bar,
}: {
  url: string
  filename: string
  onClose: () => void
  bar: React.ReactNode
}) {
  const stageRef = useRef<HTMLDivElement | null>(null)
  const imgRef = useRef<HTMLImageElement | null>(null)

  /** 1 = fit to the screen. */
  const [zoom, setZoom] = useState(1)
  const zoomRef = useRef(1)
  /** The intrinsic size of the decoded picture. */
  const [natural, setNatural] = useState<Size | null>(null)
  /** The stage's content box, kept current by a ResizeObserver. */
  const [viewport, setViewport] = useState<Size | null>(null)

  /** The pointers currently down, for a two-finger pinch. */
  const pointers = useRef(new Map<number, Pt>())
  /** A pinch in flight: the spread and the zoom it started from. */
  const pinch = useRef<{ spread: number; zoom: number } | null>(null)
  /** A one-finger drag in flight. */
  const drag = useRef<{ x: number; y: number; left: number; top: number } | null>(null)
  /**
   * Set while a gesture that is not a tap is in flight (a pan past the slop,
   * or a second finger). The browser still fires `click` when such a gesture
   * ends, and dismissing on it would throw the viewer away the instant the
   * user finished zooming — so the click handler consults this first.
   */
  const notATap = useRef(false)
  /** Where the current single finger landed, for the tap slop check. */
  const press = useRef<Pt | null>(null)
  /** The zoom anchor captured before the re-layout, applied after it. */
  const pendingAnchor = useRef<{ pointer: Pt; origin: Pt; prevZoom: number } | null>(null)

  /** The fitted size at zoom 1 — `null` until both sizes are known. */
  const base = useMemo(() => {
    if (!natural || !viewport) return null
    const scale = fitScale(natural, viewport)
    return { width: natural.width * scale, height: natural.height * scale }
  }, [natural, viewport])

  /** Zoom to `next`, keeping the picture pixel under `anchor` put. */
  const zoomTo = useCallback((next: number, anchor?: Pt) => {
    const prev = zoomRef.current
    const clamped = clampZoom(next)
    zoomRef.current = clamped
    const img = imgRef.current
    if (anchor && img) {
      const rect = img.getBoundingClientRect()
      pendingAnchor.current = {
        pointer: anchor,
        origin: { x: rect.left, y: rect.top },
        prevZoom: prev,
      }
    } else {
      pendingAnchor.current = null
    }
    setZoom(clamped)
  }, [])

  // Track the stage's content box: the fitted base is derived from it, so a
  // rotation or a window resize re-derives instead of keeping a stale size.
  useEffect(() => {
    const el = stageRef.current
    if (!el) return
    const measure = () => {
      const style = getComputedStyle(el)
      const px = (value: string) => Number.parseFloat(value) || 0
      setViewport({
        width: el.clientWidth - px(style.paddingLeft) - px(style.paddingRight),
        height: el.clientHeight - px(style.paddingTop) - px(style.paddingBottom),
      })
    }
    measure()
    if (typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(measure)
    observer.observe(el)
    return () => observer.disconnect()
  }, [natural])

  // Wheel = zoom (the mobile bundle also runs in a desktop browser).
  useEffect(() => {
    const el = stageRef.current
    if (!el) return
    const onWheel = (e: WheelEvent) => {
      e.preventDefault()
      const factor = wheelZoomFactor(e.deltaY)
      if (factor === 1) return
      zoomTo(zoomRef.current * factor, { x: e.clientX, y: e.clientY })
    }
    el.addEventListener('wheel', onWheel, { passive: false })
    return () => el.removeEventListener('wheel', onWheel)
  }, [zoomTo])

  // Apply the anchor correction AFTER the re-layout: the correction is a
  // delta in screen pixels, which only exist once the picture has a new box.
  useLayoutEffect(() => {
    const anchor = pendingAnchor.current
    const el = stageRef.current
    const img = imgRef.current
    if (!el) return
    if (anchor && img) {
      pendingAnchor.current = null
      const rect = img.getBoundingClientRect()
      const drift = zoomAnchorDrift({
        pointer: anchor.pointer,
        originBefore: anchor.origin,
        originAfter: { x: rect.left, y: rect.top },
        prevScale: anchor.prevZoom,
        nextScale: zoom,
      })
      el.scrollLeft += drift.x
      el.scrollTop += drift.y
      return
    }
    el.scrollLeft = (el.scrollWidth - el.clientWidth) / 2
    el.scrollTop = (el.scrollHeight - el.clientHeight) / 2
  }, [zoom, base])

  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    pointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY })
    if (pointers.current.size === 2) {
      const [a, b] = Array.from(pointers.current.values())
      if (a && b) {
        pinch.current = { spread: distance(a, b), zoom: zoomRef.current }
        drag.current = null
        // Two fingers is never a tap.
        notATap.current = true
        return
      }
    }
    if (pointers.current.size !== 1) return
    notATap.current = false
    press.current = { x: e.clientX, y: e.clientY }
    const el = stageRef.current
    // At fit size there is nothing to pan: a one-finger drag must not move
    // the picture, or it would fight the browser's own page scroll.
    if (!el || zoomRef.current <= 1) return
    drag.current = { x: e.clientX, y: e.clientY, left: el.scrollLeft, top: el.scrollTop }
  }

  const onPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!pointers.current.has(e.pointerId)) return
    pointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY })

    const gesture = pinch.current
    if (gesture && pointers.current.size >= 2) {
      const [a, b] = Array.from(pointers.current.values())
      if (!a || !b) return
      const spread = distance(a, b)
      if (gesture.spread > 0 && spread > 0) {
        zoomTo(gesture.zoom * (spread / gesture.spread), midpoint(a, b))
      }
      return
    }

    const start = press.current
    if (start && Math.hypot(e.clientX - start.x, e.clientY - start.y) > 10) {
      // It was a swipe, not a tap — the click that follows must not dismiss.
      notATap.current = true
    }

    const pan = drag.current
    const el = stageRef.current
    if (!pan || !el) return
    el.scrollLeft = pan.left - (e.clientX - pan.x)
    el.scrollTop = pan.top - (e.clientY - pan.y)
  }

  const onPointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    pointers.current.delete(e.pointerId)
    if (pointers.current.size < 2) pinch.current = null
    drag.current = null
  }

  const rendered = base ? { width: base.width * zoom, height: base.height * zoom } : null

  return (
    <div
      className="attachment-lightbox"
      role="dialog"
      aria-modal="true"
      aria-label={filename}
    >
      <div
        ref={stageRef}
        className="attachment-lightbox-stage"
        role="button"
        tabIndex={0}
        aria-label={`Close ${filename}`}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerUp}
        onWheel={(e) => {
          // The native listener above already zoomed; this only stops the
          // page from scrolling behind the overlay.
          e.preventDefault()
        }}
        onClick={() => {
          // A tap dismisses — on a phone this overlay has no close button, so
          // it has to stay reachable from anywhere, picture included. What
          // must NOT dismiss is the end of a pan or a pinch, and the browser
          // fires a click for those too: `notATap` is what tells them apart.
          if (notATap.current) return
          onClose()
        }}
        onKeyDown={(e) => {
          // The surface this replaced was a <button>, so Enter and Space
          // dismissed it; keep that for keyboard users.
          if (e.key === 'Enter' || e.key === ' ') onClose()
        }}
      >
        <img
          ref={imgRef}
          className={
            rendered
              ? 'attachment-lightbox-img attachment-lightbox-img-zoomed'
              : 'attachment-lightbox-img'
          }
          src={url}
          alt={filename}
          draggable={false}
          style={rendered ?? undefined}
          onLoad={(e) => {
            const img = e.currentTarget
            if (img.naturalWidth > 0 && img.naturalHeight > 0) {
              setNatural({ width: img.naturalWidth, height: img.naturalHeight })
            }
          }}
        />
      </div>
      {bar}
    </div>
  )
}

function SheetAttachmentViewer({
  chatSessionId,
  attachment,
  kind,
  onClose,
}: {
  chatSessionId: string
  attachment: ChatAttachment
  kind: 'text' | 'other'
  onClose: () => void
}) {
  const [text, setText] = useState<string | null>(null)
  const [state, setState] = useState<'loading' | 'ready' | 'empty'>('loading')

  useEffect(() => {
    if (kind !== 'text') return
    let cancelled = false
    setState('loading')
    fetchAttachmentText(chatSessionId, attachment).then((t) => {
      if (cancelled) return
      setText(t)
      setState(t ? 'ready' : 'empty')
    })
    return () => {
      cancelled = true
    }
  }, [chatSessionId, attachment.id, kind])

  return (
    <Sheet
      open
      onClose={onClose}
      title={`${attachment.filename} · ${humanSize(attachment.size)}`}
    >
      {kind === 'text' ? (
        state === 'ready' ? (
          <pre className="attachment-text">{text}</pre>
        ) : (
          <div className="attachment-void">{state === 'loading' ? tr('加载中…') : tr('没有可显示的内容')}</div>
        )
      ) : (
        <div className="attachment-void">
          {tr('这类文件无法在应用内预览。请在桌面端聊天中打开，或让助手直接把内容读出来。')}
        </div>
      )}
    </Sheet>
  )
}