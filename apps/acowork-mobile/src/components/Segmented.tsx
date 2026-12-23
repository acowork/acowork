/**
 * The app's ONE tab primitive — the iOS segmented control.
 *
 * It exists because the app had three different answers to "switch between the
 * sections of this screen": the segmented control under Settings › Appearance,
 * a row of grey pills on the board's status filter, and a second row of pills
 * in the agent drawer. Two of those three were hand-written `<button>`s with a
 * label and a background, which is what makes a screen read as a demo rather
 * than as an app: nothing slides, nothing is aligned, and the selected state is
 * a colour change nobody notices.
 *
 * The control itself is the platform pattern (UISegmentedControl): a recessed
 * track, one raised thumb that carries the selection, and labels that only
 * change weight and ink. A `count` is allowed because a filter bar has to say
 * how much is behind each tab; it is set in type, never in a badge, so the
 * thumb stays the only painted object.
 *
 * Width policy: segments share the row when they fit (`flex: 1 0 auto`) and the
 * row scrolls when they do not, with the selected one kept in view. A fixed
 * equal split at six Chinese labels truncates the text; a non-scrolling row
 * hides the last tab with no hint it is there.
 *
 * The scroll edge is the part that separates a real control from a demo: a
 * label sliced by the capsule's own curve looks broken, so the scroller
 * dissolves its ink under a mask — and only on the side that actually has more
 * to show. It carries no inline padding of its own: the thumb has to be able to
 * sit flush with the capsule, which is what iOS does at both ends.
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { ReactNode } from 'react'

export interface SegmentedOption<T extends string> {
  value: T
  /** Visible label. Translated by the caller, like every other string here. */
  label: ReactNode
  /** How many items sit behind this tab; omit to draw the label alone. */
  count?: number
}

export function Segmented<T extends string>({
  options,
  value,
  onChange,
  ariaLabel,
}: {
  options: SegmentedOption<T>[]
  value: T
  onChange: (v: T) => void
  ariaLabel?: string
}) {
  const row = useRef<HTMLDivElement>(null)
  const items = useRef(new Map<T, HTMLButtonElement | null>())
  const [thumb, setThumb] = useState<{ x: number; w: number } | null>(null)
  const [fade, setFade] = useState<{ start: boolean; end: boolean }>({ start: false, end: false })

  // The thumb is measured, not guessed: equal flex widths are a CSS fact, the
  // scrolled offset of a wrapped row is not. Identity is preserved when nothing
  // moved — a scroll event must not re-render a control that did not change.
  const measure = useCallback(() => {
    const el = row.current
    if (!el) return
    const active = items.current.get(value)
    if (active) {
      const next = { x: active.offsetLeft, w: active.offsetWidth }
      setThumb((prev) => (prev && prev.x === next.x && prev.w === next.w ? prev : next))
    }
    const next2 = {
      start: el.scrollLeft > 1,
      end: el.scrollLeft + el.clientWidth < el.scrollWidth - 1,
    }
    setFade((prev) => (prev.start === next2.start && prev.end === next2.end ? prev : next2))
  }, [value])

  useLayoutEffect(measure, [measure, options])

  // A rotation, a late font load or a count that changes a label's width all
  // move the segments under a thumb measured earlier.
  useEffect(() => {
    const el = row.current
    if (!el) return
    el.addEventListener('scroll', measure, { passive: true })
    if (typeof ResizeObserver === 'undefined') return () => el.removeEventListener('scroll', measure)
    const ro = new ResizeObserver(measure)
    ro.observe(el)
    return () => {
      el.removeEventListener('scroll', measure)
      ro.disconnect()
    }
  }, [measure])

  const classes = ['segmented-scroll']
  if (fade.start) classes.push('is-fade-start')
  if (fade.end) classes.push('is-fade-end')

  return (
    <div className="segmented" role="tablist" aria-label={ariaLabel}>
      <div className={classes.join(' ')} ref={row}>
        <span
          className={`segmented-thumb${thumb ? ' is-ready' : ''}`}
          style={thumb ? { transform: `translateX(${thumb.x}px)`, width: `${thumb.w}px` } : undefined}
          aria-hidden
        />
        {options.map((o) => {
          const active = o.value === value
          return (
            <button
              key={o.value}
              type="button"
              role="tab"
              aria-selected={active}
              className={`segmented-item${active ? ' is-active' : ''}`}
              ref={(el) => {
                items.current.set(o.value, el)
              }}
              onClick={() => {
                if (!active) onChange(o.value)
                // `nearest` on both axes: the row scrolls sideways, the screen
                // must not jump up or down because a tab was tapped.
                items.current.get(o.value)?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
              }}
            >
              {o.label}
              {o.count !== undefined ? <span className="segmented-count">{o.count}</span> : null}
            </button>
          )
        })}
      </div>
    </div>
  )
}
