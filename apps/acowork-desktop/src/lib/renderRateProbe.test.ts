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
    const { enableRenderHealth, noteCommit } = await freshProbe();
    enableRenderHealth();
    for (let i = 0; i < 10; i += 1) noteCommit("root", "update", 3);
    vi.advanceTimersByTime(1000);
    expect(warn).not.toHaveBeenCalled();
  });

  it("does not call one hot window a storm", async () => {
    const { enableRenderHealth, noteCommit } = await freshProbe();
    enableRenderHealth();
    for (let i = 0; i < 100; i += 1) noteCommit("root", "update", 12);
    vi.advanceTimersByTime(1000);
    // One window is not evidence — a dialog opening can do this.
    expect(warn).not.toHaveBeenCalled();
  });

  it("warns with the rate and the worst commit after two hot windows", async () => {
    const { enableRenderHealth, noteCommit } = await freshProbe();
    enableRenderHealth();
    for (let i = 0; i < 100; i += 1) noteCommit("root", "update", 12);
    vi.advanceTimersByTime(1000);
    for (let i = 0; i < 100; i += 1) noteCommit("root", "update", 12);
    vi.advanceTimersByTime(1000);
    expect(warn).toHaveBeenCalledTimes(1);
    const msg = warn.mock.calls[0][0] as string;
    expect(msg).toContain("commits/s");
    expect(msg).toContain("worst commit 12ms");
  });

  it("rate-limits the warnings so a storm cannot flood the log", async () => {
    const { enableRenderHealth, noteCommit } = await freshProbe();
    enableRenderHealth();
    for (let i = 0; i < 100; i += 1) noteCommit("root", "update", 12);
    vi.advanceTimersByTime(1000);
    for (let i = 0; i < 100; i += 1) noteCommit("root", "update", 12);
    vi.advanceTimersByTime(1000);
    expect(warn).toHaveBeenCalledTimes(1);

    // A third hot window inside the cooldown stays silent.
    for (let i = 0; i < 100; i += 1) noteCommit("root", "update", 12);
    vi.advanceTimersByTime(1000);
    expect(warn).toHaveBeenCalledTimes(1);

    // Past the cooldown it reports again — and it takes two hot windows
    // again, exactly like the first time.
    vi.advanceTimersByTime(11000);
    for (let i = 0; i < 100; i += 1) noteCommit("root", "update", 12);
    vi.advanceTimersByTime(1000);
    for (let i = 0; i < 100; i += 1) noteCommit("root", "update", 12);
    vi.advanceTimersByTime(1000);
    expect(warn).toHaveBeenCalledTimes(2);
  });

  it("stops measuring once the monitor is turned off", async () => {
    const { enableRenderHealth, disableRenderHealth, noteCommit } =
      await freshProbe();
    enableRenderHealth();
    disableRenderHealth();
    for (let i = 0; i < 100; i += 1) noteCommit("root", "update", 12);
    vi.advanceTimersByTime(2000);
    expect(warn).not.toHaveBeenCalled();
  });
});
