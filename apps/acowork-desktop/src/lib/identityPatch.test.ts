/**
 * Unit contract for the identity-preserving write middleware.
 *
 * These are the guarantees every store write path relies on, pinned once here
 * instead of re-proved per store: an unchanged patch must hand back the *same*
 * object, a changed patch must rebuild only the entries it touches, and a
 * poll-rebuilt map must be comparable to the one already in state.
 */
import { describe, expect, it } from "vitest";
import {
  changedFields,
  mergeIfChanged,
  patchEntry,
  sameRecordMap,
  sameValue,
} from "./identityPatch";

describe("sameValue", () => {
  it("treats primitives by identity, including NaN", () => {
    expect(sameValue(1, 1)).toBe(true);
    expect(sameValue("online", "online")).toBe(true);
    expect(sameValue(Number.NaN, Number.NaN)).toBe(true);
    expect(sameValue(1, 2)).toBe(false);
    expect(sameValue(null, undefined)).toBe(false);
  });

  it("compares nested members by content, not by reference", () => {
    const shared = { id: "x" };
    expect(sameValue({ a: shared, b: 1 }, { a: shared, b: 1 })).toBe(true);
    // A nested member rebuilt by a poll (`{...progress, rebuilt: 5}`) carries
    // the same contents — that is not a change.
    expect(sameValue({ a: { id: "x" } }, { a: { id: "x" } })).toBe(true);
    expect(sameValue({ a: { id: "x" } }, { a: { id: "y" } })).toBe(false);
    expect(sameValue({ a: 1 }, { a: 1, b: 2 })).toBe(false);
    expect(sameValue({ a: 1, b: 2 }, { a: 1, b: 3 })).toBe(false);
  });

  it("compares arrays element-wise", () => {
    expect(sameValue(["a", "b"], ["a", "b"])).toBe(true);
    expect(sameValue(["a", "b"], ["a"])).toBe(false);
    expect(sameValue(["a"], "a")).toBe(false);
  });

  it("does not confuse an object with a primitive", () => {
    expect(sameValue({}, "x")).toBe(false);
    expect(sameValue(null, {})).toBe(false);
  });
});

describe("changedFields", () => {
  it("returns only the fields that differ", () => {
    const base = { status: "connected", alive: true, latency: 7 };
    expect(changedFields(base, { status: "connected", alive: false })).toEqual({ alive: false });
  });

  it("returns null — not an empty object — when nothing differs", () => {
    const base = { status: "connected", alive: true };
    expect(changedFields(base, { status: "connected", alive: true })).toBeNull();
    expect(changedFields(base, {})).toBeNull();
  });
});

describe("mergeIfChanged", () => {
  it("hands back the same object for an unchanged patch", () => {
    const base = { status: "ok", count: 3 };
    expect(mergeIfChanged(base, { status: "ok" })).toBe(base);
    expect(mergeIfChanged(base, {})).toBe(base);
  });

  it("builds a new object for a real patch, keeping untouched fields by reference", () => {
    const detail = { id: "t-1" };
    const base = { status: "ok", detail };
    const next = mergeIfChanged(base, { status: "error" });
    expect(next).not.toBe(base);
    expect(next).toEqual({ status: "error", detail });
    expect(next.detail).toBe(detail);
    expect(base.status).toBe("ok");
  });

  it("keeps nested identities when a sibling field changes and the nest is deep-equal", () => {
    // Poll / heartbeat shape: one field really moves, another arrives as a
    // freshly allocated object with the same contents. Spreading the whole
    // patch would replace `detail` and break memo subscribers; only the
    // delta may land.
    const detail = { id: "t-1", n: 1 };
    const base = { status: "ok", detail, count: 3 };
    const next = mergeIfChanged(base, {
      status: "error",
      detail: { id: "t-1", n: 1 },
      count: 3,
    });
    expect(next).not.toBe(base);
    expect(next.status).toBe("error");
    expect(next.detail).toBe(detail);
    expect(next.count).toBe(3);
  });
});

describe("patchEntry", () => {
  it("returns the same map when the entry already holds the patched values", () => {
    const map = { a: { loading: true }, b: { loading: false } };
    expect(patchEntry(map, "a", { loading: true })).toBe(map);
  });

  it("rebuilds only the patched entry", () => {
    const map = { a: { loading: false }, b: { loading: false } };
    const next = patchEntry(map, "a", { loading: true });
    expect(next).not.toBe(map);
    expect(next.a).toEqual({ loading: true });
    expect(next.b).toBe(map.b);
  });

  it("creates a missing entry (a new key is a real change)", () => {
    const map: Record<string, { loading: boolean }> = {};
    const next = patchEntry(map, "a", { loading: true });
    expect(next).not.toBe(map);
    expect(next.a).toEqual({ loading: true });
  });

  it("composes for the nested per-server shape: the inner map also keeps identity", () => {
    const inner = { "server-1": true as const };
    const map = { agent1: inner };
    expect(patchEntry(map, "agent1", { "server-1": true })).toBe(map);
    expect(inner).toBe(map.agent1);
  });
});

describe("sameRecordMap", () => {
  it("sees two poll-rebuilt maps with the same contents as equal", () => {
    const a = { x: { done: false, rebuilt: 10 }, y: { done: true, rebuilt: 0 } };
    const b = { x: { done: false, rebuilt: 10 }, y: { done: true, rebuilt: 0 } };
    expect(a).not.toBe(b);
    expect(sameRecordMap(a, b)).toBe(true);
  });

  it("sees a changed field, a new key or a dropped key as different", () => {
    const a = { x: { rebuilt: 10 }, y: { rebuilt: 0 } };
    expect(sameRecordMap(a, { x: { rebuilt: 11 }, y: { rebuilt: 0 } })).toBe(false);
    expect(sameRecordMap(a, { x: { rebuilt: 10 }, y: { rebuilt: 0 }, z: { rebuilt: 0 } })).toBe(
      false,
    );
    expect(sameRecordMap(a, { x: { rebuilt: 10 } })).toBe(false);
  });
});