/**
 * The scroll-edge shadow: the band a scrolling region casts on the seam it is
 * sliding under, so a list with more content above reads as cut rather than
 * ended.
 *
 * ONE definition for every scroll root — chat transcript, right panel, file
 * tree. It was three copy-pasted class strings before, which is how the colour
 * drifted into "invisible in light / a black smear in dark" without anyone
 * seeing the two values side by side.
 *
 * The colour is the `--color-scroll-shadow` token (`from-scroll-shadow`), so it
 * follows the theme pack instead of being painted pure black over a tinted
 * surface, and the light/dark pair is tuned in one place per pack.
 *
 * It must stay inside the scroll root's OWN `relative` box: the shadow marks
 * the edge of that scroller, never the panel it happens to sit in.
 */

/** Scroll travel (px) before the shadow appears. A dead zone, not a hair
 *  trigger: in the first few px the transcript's scroll anchoring jitters, and
 *  a 0px threshold made the band flicker on a scroll that had not visibly left
 *  the top. */
export const SCROLL_EDGE_SHADOW_THRESHOLD_PX = 4;

export function ScrollEdgeShadow() {
  return (
    <div
      aria-hidden="true"
      className="pointer-events-none absolute inset-x-0 top-0 z-10 h-2 bg-linear-to-b from-scroll-shadow to-transparent"
    />
  );
}
