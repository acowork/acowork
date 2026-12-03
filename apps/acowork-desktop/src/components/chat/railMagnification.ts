/**
 * Dock-style magnification for the turn rail.
 *
 * The rail's marks are 2px dashes; a pointer is never exactly on one. macOS Dock
 * solved the same problem by growing items by their DISTANCE to the cursor rather
 * than by hover: the item under the pointer peaks, its neighbours rise and fall
 * off with a smooth shoulder, and the whole strip reads as one continuous
 * gesture. That is what makes the target feel reachable instead of precious.
 *
 * The falloff is a smoothstep, not a linear ramp: a linear one has a corner at the
 * radius' edge, which reads as a click when the pointer crosses it. `t*t*(3-2t)`
 * leaves the derivative zero at both ends.
 *
 * Pure maths, no React and no DOM: the component only converts pointer position
 * into a distance and reads the answer back.
 */

/** How far (px) the pointer's influence reaches. Rows sit 9px apart, so 24px is
 *  a bulge of about five marks: enough to read as a locus, tight enough that it
 *  points AT one exchange instead of shading a third of the rail. */
export const RAIL_MAGNIFY_RADIUS_PX = 24;

/** Peak LENGTH multiplier at distance 0: the bulge is three dashes wide (a dash
 *  is 7px, the peak 21px). Length only — the dash keeps its 2px thickness, so a
 *  bulge cannot grow into its neighbours vertically. */
export const RAIL_MAGNIFY_MAX_SCALE = 3;

/**
 * Raised-cosine (Hann) falloff: `max` at the pointer, exactly 1 at `radius`.
 *
 * Hann rather than smoothstep: both end flat, but Hann's peak is broader and its
 * mid-slope gentler, so the hump spans more marks without a steep shoulder. In a
 * rail whose marks sit ~8px apart, a steep shoulder reads as one mark being
 * enlarged rather than a neighbourhood swelling.
 */
export function magnificationAt(
    distancePx: number,
    radiusPx: number = RAIL_MAGNIFY_RADIUS_PX,
    maxScale: number = RAIL_MAGNIFY_MAX_SCALE,
): number {
    if (!Number.isFinite(distancePx) || radiusPx <= 0) return 1;
    const d = Math.min(Math.abs(distancePx), radiusPx);
    const eased = 0.5 * (1 + Math.cos((Math.PI * d) / radiusPx));
    return 1 + (maxScale - 1) * eased;
}

/**
 * Scale for a mark whose CENTRE sits at `centreY`, for a pointer at `pointerY`.
 *
 * The centre comes from the mark's own box (the component reads it), never from
 * an assumed pitch: an equal-share assumption is what put the hump above the
 * pointer in the first place — the marks do not fill the strip's height, its gaps
 * and centring do.
 */
export function scaleAtCentre(
    centreY: number,
    pointerY: number | null,
    radiusPx: number = RAIL_MAGNIFY_RADIUS_PX,
    maxScale: number = RAIL_MAGNIFY_MAX_SCALE,
): number {
    if (pointerY === null || !Number.isFinite(centreY)) return 1;
    return magnificationAt(pointerY - centreY, radiusPx, maxScale);
}

/**
 * A clicked hump is released by a REAL pointer move, not by the click's own
 * jitter: a hand resting on the button routinely reports a pixel of motion, and
 * releasing on that would drop the hump before it has travelled to the centre.
 */
export const RAIL_PIN_RELEASE_PX = 3;

export function isPinReleased(
    origin: { x: number; y: number } | null,
    point: { x: number; y: number },
): boolean {
    if (origin === null) return false;
    return Math.abs(point.x - origin.x) + Math.abs(point.y - origin.y) > RAIL_PIN_RELEASE_PX;
}
