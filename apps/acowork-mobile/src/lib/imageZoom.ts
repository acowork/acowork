/**
 * Zoom geometry for the mobile image viewer.
 *
 * The mobile app is a separate bundle from the desktop one, so it cannot
 * import `apps/acowork-desktop/src/components/editor/imageViewerGeometry.ts`;
 * this is the same arithmetic, kept pure and unit-tested on its own.
 *
 * Why a module and not inline maths in the component: every rule here is
 * something a human gets subtly wrong (a zoom that drifts away from the
 * fingers, a pinch that teleports the picture), and none of it needs a DOM
 * to be checked. The component owns *when* to call these; this module owns
 * *what the numbers are*.
 *
 * Coordinate spaces:
 *
 * - `client` — viewport pixels, what a PointerEvent carries.
 * - `screen` — `client` minus the <img> bounding box, i.e. the scaled image.
 *
 * `scale` is image → screen (1 = 100%), so every conversion out of here is a
 * division by the scale.
 */

export interface Pt {
  x: number
  y: number
}

export interface Size {
  width: number
  height: number
}

/** Zoom bounds: 1 = fit to the screen, 8 = the ceiling. */
export const MIN_ZOOM = 1
export const MAX_ZOOM = 8

/** One button click / one wheel notch. */
export const ZOOM_STEP = 1.25

/**
 * Clamp a zoom factor into [MIN_ZOOM, MAX_ZOOM]. A non-finite input (a
 * NaN from an unmeasured element) collapses to 1, so a broken measurement
 * cannot leave the image invisible.
 */
export function clampZoom(scale: number): number {
  if (!Number.isFinite(scale) || scale <= 0) return 1
  return Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, scale))
}

/** The distance between two client-space points — the pinch's spread. */
export function distance(a: Pt, b: Pt): number {
  return Math.hypot(b.x - a.x, b.y - a.y)
}

/** The midpoint of two client-space points — the pinch's anchor. */
export function midpoint(a: Pt, b: Pt): Pt {
  return { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 }
}

/**
 * The scale that fits `image` inside `viewport`, never enlarging past 1:1.
 * A small icon would otherwise be blown up to fill the screen and look
 * broken; a big picture shrinks to fit.
 */
export function fitScale(image: Size, viewport: Size): number {
  if (!(image.width > 0) || !(image.height > 0)) return 1
  if (!(viewport.width > 0) || !(viewport.height > 0)) return 1
  // NOT `clampZoom`: this app's zoom factor is measured FROM the fitted size
  // (`1 = fit`), so its floor of 1 would turn every shrink into 1 and paint a
  // 4000px photo at 4000px inside a 400px stage. The fit scale is its own
  // range, (0, 1].
  const scale = Math.min(1, viewport.width / image.width, viewport.height / image.height)
  return Number.isFinite(scale) && scale > 0 ? scale : 1
}

/**
 * Multiplier for one wheel event (the mobile build also runs in a desktop
 * browser). A mouse notch is `|deltaY| ≈ 100`; a trackpad sends many small
 * deltas, so the response interpolates: one notch is exactly `ZOOM_STEP`.
 *
 * Direction follows the platform convention: wheel up (negative `deltaY`)
 * zooms in.
 */
export function wheelZoomFactor(deltaY: number): number {
  if (!Number.isFinite(deltaY) || deltaY === 0) return 1
  const notches = Math.max(-1, Math.min(1, -deltaY / 100))
  return Math.pow(ZOOM_STEP, notches)
}

/**
 * Scroll offsets that keep the image pixel under the fingers under the
 * fingers across a zoom step.
 *
 * Measured, not derived from an assumed layout: the image is centred with
 * `margin: auto` inside the scrolling stage, so zooming moves the element's
 * origin for two independent reasons (the content grows, and the auto
 * margins shrink while the image still fits). The caller passes the origin
 * BEFORE and AFTER the re-layout and this returns the drift; adding it to
 * `scrollLeft` / `scrollTop` puts the picture back.
 */
export function zoomAnchorDrift(input: {
  pointer: Pt
  originBefore: Pt
  originAfter: Pt
  prevScale: number
  nextScale: number
}): Pt {
  const { pointer, originBefore, originAfter, prevScale, nextScale } = input
  if (!(prevScale > 0) || !(nextScale > 0)) return { x: 0, y: 0 }
  const ratio = nextScale / prevScale
  const offsetX = (pointer.x - originBefore.x) * ratio
  const offsetY = (pointer.y - originBefore.y) * ratio
  return {
    x: originAfter.x + offsetX - pointer.x,
    y: originAfter.y + offsetY - pointer.y,
  }
}
