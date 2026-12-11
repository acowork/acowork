import { describe, it, expect, vi } from "vitest";
import {
  getRenderHealth,
  publishRenderHealth,
  resetRenderHealth,
  subscribeRenderHealth,
} from "./renderHealth";

describe("renderHealth", () => {
  it("keeps the snapshot identity when nothing changed", () => {
    resetRenderHealth();
    const before = getRenderHealth();
    publishRenderHealth({ commitsPerSec: before.commitsPerSec });
    expect(getRenderHealth()).toBe(before);
  });

  it("replaces the snapshot and notifies on a real change", () => {
    resetRenderHealth();
    const listener = vi.fn();
    const unsubscribe = subscribeRenderHealth(listener);
    publishRenderHealth({ commitsPerSec: 12, worstCommitMs: 7 });
    expect(listener).toHaveBeenCalledTimes(1);
    expect(getRenderHealth().commitsPerSec).toBe(12);
    expect(getRenderHealth().worstCommitMs).toBe(7);
    unsubscribe();
    publishRenderHealth({ commitsPerSec: 13 });
    expect(listener).toHaveBeenCalledTimes(1);
  });

  it("keeps the last storm timestamp across normal windows", () => {
    resetRenderHealth();
    publishRenderHealth({ storm: true, lastStormAt: 1234, stormWindows: 1 });
    publishRenderHealth({ storm: false, commitsPerSec: 3 });
    const health = getRenderHealth();
    expect(health.lastStormAt).toBe(1234);
    expect(health.stormWindows).toBe(1);
  });
});
