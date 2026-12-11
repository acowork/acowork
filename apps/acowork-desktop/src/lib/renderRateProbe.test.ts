import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";

const warn = vi.hoisted(() => vi.fn());

vi.mock("./logger", () => ({
  log: { warn: (msg: string) => warn(msg) },
}));

// The probe keeps module-level state (commits in the current window, the
// timestamp of the last warning), so every case re-imports a fresh module.
async function freshProbe() {
  vi.resetModules();
  return await import("./renderRateProbe");
}

describe("renderRateProbe", () => {
  beforeEach(() => {
    warn.mockClear();
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("stays quiet below the threshold", async () => {
    const { installRenderRateProbe, noteCommit } = await freshProbe();
    installRenderRateProbe();
    for (let i = 0; i < 10; i += 1) noteCommit("root", "update", 3);
    vi.advanceTimersByTime(1000);
    expect(warn).not.toHaveBeenCalled();
  });

  it("warns with the rate and the worst commit when the storm starts", async () => {
    const { installRenderRateProbe, noteCommit } = await freshProbe();
    installRenderRateProbe();
    for (let i = 0; i < 100; i += 1) noteCommit("root", "update", 12);
    vi.advanceTimersByTime(1000);
    expect(warn).toHaveBeenCalledTimes(1);
    const msg = warn.mock.calls[0][0] as string;
    expect(msg).toContain("commits/s");
    expect(msg).toContain("worst commit 12ms");
  });

  it("rate-limits the warnings so a storm cannot flood the log", async () => {
    const { installRenderRateProbe, noteCommit } = await freshProbe();
    installRenderRateProbe();
    for (let i = 0; i < 100; i += 1) noteCommit("root", "update", 12);
    vi.advanceTimersByTime(1000);
    expect(warn).toHaveBeenCalledTimes(1);

    // A second storm inside the cooldown window stays silent.
    for (let i = 0; i < 100; i += 1) noteCommit("root", "update", 12);
    vi.advanceTimersByTime(1000);
    expect(warn).toHaveBeenCalledTimes(1);

    // Past the cooldown it reports again.
    vi.advanceTimersByTime(11000);
    for (let i = 0; i < 100; i += 1) noteCommit("root", "update", 12);
    vi.advanceTimersByTime(1000);
    expect(warn).toHaveBeenCalledTimes(2);
  });
});
