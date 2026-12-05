import { useLayoutEffect, type RefObject } from "react";

/**
 * Height (border-box px) for a composer field whose content is `contentPx`
 * tall: grow with the text, but never past `maxLines` lines plus the field's
 * own vertical padding — beyond that the field scrolls instead.
 */
export function clampFieldHeight(
  contentPx: number,
  linePx: number,
  paddingPx: number,
  maxLines: number,
): number {
  return Math.min(contentPx, Math.round(linePx * maxLines) + paddingPx);
}

/** One-line border-box height for the field's current metrics. */
export function oneLineFieldHeight(linePx: number, paddingPx: number): number {
  return Math.round(linePx) + paddingPx;
}

/**
 * Design-token floor for the chat composer field: `leading-[22px]` +
 * `py-[5px]` × 2. Call sites pin the same number via inline `height` so the
 * first paint matches before this hook runs; the empty-state path below
 * re-asserts it so a WebView that sizes an empty `<textarea>` to its
 * wrapped placeholder cannot stretch the capsule.
 */
export const COMPOSER_FIELD_ONE_LINE_PX = 32;

function lockOneLine(el: HTMLTextAreaElement): void {
  const px = `${COMPOSER_FIELD_ONE_LINE_PX}px`;
  // Lock all three so flex `min-height: auto` / intrinsic sizing cannot grow
  // the field past one line while the draft is empty.
  if (
    el.style.height === px &&
    el.style.minHeight === px &&
    el.style.maxHeight === px
  ) {
    return;
  }
  el.style.height = px;
  el.style.minHeight = px;
  el.style.maxHeight = px;
}

/**
 * Auto-growing composer textarea: one line when empty, one line taller per
 * wrapped line, capped at `maxLines` — past the cap the field keeps its height
 * and `overflow-y-auto` takes over (the overlay scrollbar the rest of the app
 * paints renders from there).
 *
 * Why JS and not `field-sizing: content`: Chromium supports it, the WKWebView
 * macOS ships does not, so the field would silently lose its growth there.
 *
 * `useLayoutEffect` (not `useEffect`): first paint must already be one line.
 * An empty field's `scrollHeight` is often inflated on the initial layout
 * pass (font / line-box not settled, or the placeholder wrapping to two
 * lines); trusting it stretched the capsule until the next keystroke
 * re-measured.
 */
export function useAutoGrowTextarea(
  ref: RefObject<HTMLTextAreaElement | null>,
  value: string,
  maxLines = 6,
): void {
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;

    // Empty / whitespace-only: force one line. Do not trust scrollHeight —
    // WebViews often report a multi-line box for an empty field whose
    // placeholder wraps, which is exactly the "tall until I type" bug.
    if (!value.trim()) {
      lockOneLine(el);
      // Fonts / layout can settle a frame later and re-inflate intrinsic
      // sizing; re-assert when the box moves so the capsule stays one line
      // without waiting for a keystroke. `lockOneLine` is a no-op when the
      // lock is already in place, so the observer cannot loop.
      const ro = new ResizeObserver(() => {
        if (ref.current === el) lockOneLine(el);
      });
      ro.observe(el);
      return () => ro.disconnect();
    }

    // Growing draft: drop the empty-state ceiling.
    el.style.minHeight = "";
    el.style.maxHeight = "";
    // Collapse first so a shrinking draft can shed the previous height.
    el.style.height = "auto";
    const cs = getComputedStyle(el);
    const fontSize = parseFloat(cs.fontSize) || 14;
    // `line-height: normal` parses as NaN — fall back to 1.5× font.
    const parsedLine = parseFloat(cs.lineHeight);
    const linePx =
      Number.isFinite(parsedLine) && parsedLine > 0 ? parsedLine : fontSize * 1.5;
    const paddingPx =
      (parseFloat(cs.paddingTop) || 0) + (parseFloat(cs.paddingBottom) || 0);
    const oneLine = oneLineFieldHeight(linePx, paddingPx);
    const contentPx = el.scrollHeight;
    if (contentPx <= 0) {
      el.style.height = `${oneLine}px`;
      return;
    }
    el.style.height = `${clampFieldHeight(contentPx, linePx, paddingPx, maxLines)}px`;
  }, [ref, value, maxLines]);
}
