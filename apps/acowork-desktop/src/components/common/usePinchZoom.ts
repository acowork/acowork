// SPDX-License-Identifier: Apache-2.0
// Copyright the ACowork project contributors.
//
// The gesture half of image zooming: turn raw wheel / multi-pointer events into
// "zoom by this factor, anchored here".
//
// Why a hook and not per-component listeners: two surfaces zoom pictures (the
// chat lightbox and the workspace image viewer) and a third may follow. The
// event plumbing is identical on both and easy to get wrong in ways that only
// show up on real hardware — a passive listener whose `preventDefault()` is
// silently ignored, a pinch that fights the drag handler, a second pointer that
// never gets removed on `pointercancel`. The *arithmetic* lives in
// `imageViewerGeometry.ts`; this module owns only *when* it is called.
//
// Three gesture sources, because a "pinch" is not one event:
//
//   - trackpad pinch  → `wheel` with `ctrlKey` (Chromium / WebView2)
//   - mouse wheel     → `wheel` without `ctrlKey`
//   - touch / pen     → two `pointer` events, zoom = spread ratio
//
// A mouse pointer is deliberately NOT a pinch pointer: the workspace viewer
// binds single-pointer drags to crop-selection, and hijacking one on the
// arrival of a second mouse pointer would corrupt it.
import { useEffect, useRef } from "react";
import type { RefObject } from "react";
import {
  pinchZoomFactor,
  wheelZoomFactor,
  type ImagePoint,
} from "../editor/imageViewerGeometry";

export interface PinchZoomHandlers {
  /**
   * Multiply the current zoom by `factor`, keeping the picture pixel under
   * `anchor` (client-space) under it. Called once per gesture event, so the
   * caller must be able to answer it repeatedly and cheaply.
   */
  onZoom: (factor: number, anchor: ImagePoint) => void;
  /**
   * A two-pointer gesture took the surface (`true`) or released it (`false`).
   * A caller with a competing single-pointer drag uses this to drop the drag —
   * otherwise the picture both pans and zooms under the second finger.
   */
  onGestureChange?: (active: boolean) => void;
  /**
   * Set when the surface wants the wheel for zooming only under `ctrlKey`
   * (trackpad pinch) and leaves a plain wheel to the element's own scrolling.
   * Off by default: a picture viewport has nothing to scroll at fit size.
   */
  pinchOnly?: boolean;
  /**
   * Bind the listeners only while this holds. The surfaces that need it mount
   * their scroller lazily (an overlay exists only once an image is opened), so
   * an effect keyed on the ref alone would bind nothing on the first render
   * and never retry.
   */
  enabled?: boolean;
}

/** Touch and pen only — see the module note on why a mouse is excluded. */
function isPinchPointer(e: PointerEvent): boolean {
  return e.pointerType === "touch" || e.pointerType === "pen";
}

function pointOf(e: { clientX: number; clientY: number }): ImagePoint {
  return { x: e.clientX, y: e.clientY };
}

function spreadOf(points: ImagePoint[]): number {
  if (points.length < 2) return 0;
  return Math.hypot(points[1].x - points[0].x, points[1].y - points[0].y);
}

function centreOf(points: ImagePoint[]): ImagePoint {
  if (points.length < 2) return points[0] ?? { x: 0, y: 0 };
  return { x: (points[0].x + points[1].x) / 2, y: (points[0].y + points[1].y) / 2 };
}

/**
 * Attach the gesture listeners to `ref`'s element.
 *
 * The element is read inside the effect, not captured at call time: these
 * surfaces mount their scroller lazily (the overlay only exists once an image
 * is opened), so a listener bound to a `null` ref would never arrive.
 */
export function usePinchZoom(
  ref: RefObject<HTMLElement | null>,
  handlers: PinchZoomHandlers,
): void {
  // Latest handlers without re-binding the listeners on every render: the
  // callbacks close over component state that changes constantly.
  const handlersRef = useRef(handlers);
  useEffect(() => {
    handlersRef.current = handlers;
  });

  const pinchOnly = handlers.pinchOnly === true;
  const enabled = handlers.enabled !== false;

  useEffect(() => {
    const el = ref.current;
    if (!el || !enabled) return;

    // ── wheel: mouse notch, or a trackpad pinch reported as ctrl+wheel ──
    // Non-passive on purpose: React's synthetic `onWheel` is registered
    // passively, where `preventDefault()` is a no-op and the browser would
    // zoom the whole page instead of the picture.
    const onWheel = (e: WheelEvent) => {
      const factor = e.ctrlKey
        ? pinchZoomFactor(e.deltaY)
        : pinchOnly
          ? 1
          : wheelZoomFactor(e.deltaY);
      if (factor === 1) return;
      e.preventDefault();
      e.stopPropagation();
      handlersRef.current.onZoom(factor, pointOf(e));
    };
    el.addEventListener("wheel", onWheel, { passive: false });

    // ── pointers: a real two-finger pinch ─────────────────────────────
    const active = new Map<number, ImagePoint>();
    let startSpread = 0;
    let startZoomApplied = 1;

    const snapshot = () => Array.from(active.values());

    const release = (e: PointerEvent) => {
      if (!active.delete(e.pointerId)) return;
      if (active.size < 2) {
        startSpread = 0;
        handlersRef.current.onGestureChange?.(false);
      }
      // One finger left after a pinch: re-anchor the surviving pointer's drag
      // on where it actually is, so the picture does not jump by the whole
      // distance it travelled during the pinch.
      if (active.size === 1) el.releasePointerCapture?.(e.pointerId);
    };

    const onPointerDown = (e: PointerEvent) => {
      if (!isPinchPointer(e)) return;
      active.set(e.pointerId, pointOf(e));
      if (active.size === 2) {
        startSpread = spreadOf(snapshot());
        startZoomApplied = 1;
        handlersRef.current.onGestureChange?.(true);
        // Own the stream: without capture a finger sliding off the picture
        // stops delivering moves and the pinch freezes mid-gesture.
        el.setPointerCapture?.(e.pointerId);
      }
    };

    const onPointerMove = (e: PointerEvent) => {
      if (!active.has(e.pointerId)) return;
      active.set(e.pointerId, pointOf(e));
      if (active.size < 2 || startSpread <= 0) return;
      const points = snapshot();
      const spread = spreadOf(points);
      if (spread <= 0) return;
      // Report the INCREMENT since the last event, not the ratio to the
      // gesture's start: the caller multiplies into live state, and a
      // start-relative factor would double-count every previous event.
      const ratio = spread / startSpread;
      const factor = ratio / startZoomApplied;
      startZoomApplied = ratio;
      handlersRef.current.onZoom(factor, centreOf(points));
    };

    el.addEventListener("pointerdown", onPointerDown, true);
    el.addEventListener("pointermove", onPointerMove, true);
    el.addEventListener("pointerup", release, true);
    el.addEventListener("pointercancel", release, true);
    el.addEventListener("lostpointercapture", release, true);

    return () => {
      el.removeEventListener("wheel", onWheel);
      el.removeEventListener("pointerdown", onPointerDown, true);
      el.removeEventListener("pointermove", onPointerMove, true);
      el.removeEventListener("pointerup", release, true);
      el.removeEventListener("pointercancel", release, true);
      el.removeEventListener("lostpointercapture", release, true);
    };
  }, [ref, pinchOnly, enabled]);
}
