/**
 * The mobile zoom arithmetic (`lib/imageZoom.ts`).
 *
 * These are the numbers a hand gets wrong: a pinch that drifts away from the
 * fingers, a fit that enlarges a small icon, a clamp that lets a NaN zoom
 * blank the picture. None of it needs a DOM, so none of it is tested through
 * one — the component test below only checks that the gestures reach these.
 */
import { describe, expect, it } from 'vitest'
import {
  MAX_ZOOM,
  MIN_ZOOM,
  clampZoom,
  distance,
  fitScale,
  midpoint,
  wheelZoomFactor,
  zoomAnchorDrift,
} from '../lib/imageZoom'

describe('clampZoom', () => {
  it('holds the range and survives a broken measurement', () => {
    expect(clampZoom(2)).toBe(2)
    expect(clampZoom(0.2)).toBe(MIN_ZOOM)
    expect(clampZoom(99)).toBe(MAX_ZOOM)
    // An unmeasured element yields NaN/0; collapsing to 1 keeps the picture
    // visible instead of painting it away.
    expect(clampZoom(Number.NaN)).toBe(1)
    expect(clampZoom(0)).toBe(1)
  })
})

describe('fitScale', () => {
  it('shrinks a big picture to the screen', () => {
    expect(fitScale({ width: 4000, height: 2000 }, { width: 800, height: 800 })).toBeCloseTo(0.2, 6)
  })

  it('never enlarges a small one', () => {
    // An icon blown up to fill the screen looks broken; 1:1 is the ceiling.
    expect(fitScale({ width: 100, height: 100 }, { width: 800, height: 800 })).toBe(1)
  })

  it('fits at 1 before the first layout pass', () => {
    expect(fitScale({ width: 800, height: 600 }, { width: 0, height: 0 })).toBe(1)
  })
})

describe('pinch geometry', () => {
  it('measures the spread and the anchor of two fingers', () => {
    const a = { x: 100, y: 100 }
    const b = { x: 100, y: 300 }
    expect(distance(a, b)).toBe(200)
    expect(midpoint(a, b)).toEqual({ x: 100, y: 200 })
  })
})

describe('wheelZoomFactor', () => {
  it('treats one mouse notch as one step', () => {
    expect(wheelZoomFactor(-100)).toBeCloseTo(1.25, 6)
    expect(wheelZoomFactor(100)).toBeCloseTo(1 / 1.25, 6)
  })

  it('interpolates a trackpad’s small deltas instead of snapping', () => {
    expect(wheelZoomFactor(-10)).toBeGreaterThan(1)
    expect(wheelZoomFactor(-10)).toBeLessThan(1.25)
    expect(wheelZoomFactor(0)).toBe(1)
  })
})

describe('zoomAnchorDrift', () => {
  it('keeps the point under the finger when the picture overflows', () => {
    // The picture's box does not move (already overflowing, auto margins are
    // zero), so the drift is exactly the growth away from the finger.
    const drift = zoomAnchorDrift({
      pointer: { x: 200, y: 100 },
      originBefore: { x: 0, y: 0 },
      originAfter: { x: 0, y: 0 },
      prevScale: 1,
      nextScale: 2,
    })
    expect(drift.x).toBe(200)
    expect(drift.y).toBe(100)
  })

  it('subtracts the way the centring itself moved while the picture still fit', () => {
    // Fitting → overflowing: the origin slid left as the auto margins
    // collapsed, and a ratio-only formula would miss that.
    const drift = zoomAnchorDrift({
      pointer: { x: 300, y: 300 },
      originBefore: { x: 100, y: 100 },
      originAfter: { x: 0, y: 0 },
      prevScale: 1,
      nextScale: 1.5,
    })
    expect(drift.x).toBeCloseTo((300 - 100) * 1.5 + 0 - 300, 6)
    expect(drift.y).toBeCloseTo((300 - 100) * 1.5 + 0 - 300, 6)
  })

  it('does nothing for an unusable scale', () => {
    expect(zoomAnchorDrift({
      pointer: { x: 1, y: 1 },
      originBefore: { x: 0, y: 0 },
      originAfter: { x: 0, y: 0 },
      prevScale: 0,
      nextScale: 2,
    })).toEqual({ x: 0, y: 0 })
  })
})
