/**
 * `railMagnification.ts` — Dock-style proximity magnification for the rail.
 *
 * The property that matters: the peak is at the pointer, the falloff is smooth
 * (no corner where the influence ends — a corner reads as a click under a moving
 * pointer), and away from the strip every mark is exactly 1. A hover-per-mark
 * would satisfy none of these: it jumps one mark at a time and leaves the
 * neighbours dead.
 */
import { describe, expect, it } from "vitest";
import { isPinReleased, magnificationAt, scaleAtCentre } from "./railMagnification";

describe("magnificationAt", () => {
    it("peaks at distance 0 and returns to exactly 1 at the radius", () => {
        expect(magnificationAt(0, 56, 1.9)).toBeCloseTo(1.9, 6);
        expect(magnificationAt(56, 56, 1.9)).toBe(1);
        expect(magnificationAt(999, 56, 1.9)).toBe(1);
    });

    it("is symmetric around the pointer", () => {
        expect(magnificationAt(-20, 56, 1.9)).toBeCloseTo(magnificationAt(20, 56, 1.9), 9);
    });

    it("falls monotonically with distance", () => {
        const samples = [0, 8, 16, 24, 32, 40, 48, 56].map((d) => magnificationAt(d, 56, 1.9));
        for (let i = 1; i < samples.length; i++) expect(samples[i]!).toBeLessThan(samples[i - 1]!);
    });

    it("has no corner at the radius: the last step is smaller than the middle one", () => {
        const mid = magnificationAt(24, 56, 1.9) - magnificationAt(32, 56, 1.9);
        const edge = magnificationAt(48, 56, 1.9) - magnificationAt(56, 56, 1.9);
        expect(edge).toBeLessThan(mid);
        // The curve flattens toward the radius: at half the influence the drop
        // per 8px is several times the one at the edge.
        expect(edge).toBeLessThan(mid / 2);
        // And the slope vanishes at the radius itself.
        const slopeAtEdge = magnificationAt(55.9, 56, 1.9) - magnificationAt(56, 56, 1.9);
        expect(Math.abs(slopeAtEdge)).toBeLessThan(0.001);
    });

    it("degrades to a no-op instead of NaN for unusable input", () => {
        expect(magnificationAt(Number.NaN, 56, 1.9)).toBe(1);
        expect(magnificationAt(10, 0, 1.9)).toBe(1);
    });
});

describe("scaleAtCentre", () => {
    // A mark whose own box puts its centre at y=200, pointer anywhere on the strip.
    it("peaks on the mark under the pointer and decays with distance", () => {
        expect(scaleAtCentre(200, 200)).toBeCloseTo(3, 6);
        expect(scaleAtCentre(192, 200)).toBeLessThan(scaleAtCentre(200, 200));
        expect(scaleAtCentre(192, 200)).toBeGreaterThan(1);
        expect(scaleAtCentre(200 - 72, 200)).toBe(1);
    });

    it("follows the pointer down the strip — no growing offset", () => {
        // The regression this pins: an assumed equal-share pitch put the hump
        // further above the cursor the further down it went. With real centres
        // the peak tracks the pointer everywhere.
        for (const pointerY of [40, 200, 360, 520]) {
            expect(scaleAtCentre(pointerY, pointerY)).toBeCloseTo(3, 6);
            expect(scaleAtCentre(pointerY + 8, pointerY)).toBeLessThan(3);
            expect(scaleAtCentre(pointerY - 8, pointerY)).toBeLessThan(3);
        }
    });

    it("is a no-op while the pointer is away", () => {
        expect(scaleAtCentre(200, null)).toBe(1);
    });

    it("is a no-op for unusable geometry", () => {
        expect(scaleAtCentre(Number.NaN, 200)).toBe(1);
        expect(scaleAtCentre(200, 200, 0)).toBe(1);
    });
});

describe("isPinReleased", () => {
    it("keeps the clicked hump through the pointer's own jitter", () => {
        expect(isPinReleased({ x: 10, y: 100 }, { x: 11, y: 100 })).toBe(false);
        expect(isPinReleased({ x: 10, y: 100 }, { x: 12, y: 101 })).toBe(false);
    });

    it("releases once the reader actually moves the pointer", () => {
        expect(isPinReleased({ x: 10, y: 100 }, { x: 10, y: 104 })).toBe(true);
        expect(isPinReleased({ x: 10, y: 100 }, { x: 20, y: 100 })).toBe(true);
    });

    it("has nothing to release when no pin was taken", () => {
        expect(isPinReleased(null, { x: 0, y: 0 })).toBe(false);
    });
});
