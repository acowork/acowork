/**
 * retryUntil — the settle-loop behind flip-armed reads: zero requests when
 * the store already holds the answer, bounded retries when a read succeeds
 * with nothing useful, teardown when the arming deps change.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { retryUntil } from "./retryUntil";

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe("retryUntil", () => {
  it("does not attempt when already settled", async () => {
    const attempt = vi.fn();
    retryUntil({ isSettled: () => true, attempt });
    await vi.advanceTimersByTimeAsync(10_000);
    expect(attempt).not.toHaveBeenCalled();
  });

  it("retries until settled, then stops", async () => {
    let settled = false;
    const attempt = vi.fn(async () => {
      if (attempt.mock.calls.length >= 2) settled = true;
    });
    retryUntil({ isSettled: () => settled, attempt, delayMs: 100 });
    await vi.advanceTimersByTimeAsync(0);
    expect(attempt).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(100);
    expect(attempt).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(10_000);
    expect(attempt).toHaveBeenCalledTimes(2);
  });

  it("caps at `attempts` tries even when never settled", async () => {
    const attempt = vi.fn();
    retryUntil({ isSettled: () => false, attempt, attempts: 3, delayMs: 100 });
    await vi.advanceTimersByTimeAsync(100_000);
    expect(attempt).toHaveBeenCalledTimes(3);
  });

  it("swallows a rejecting attempt and keeps looping", async () => {
    let settled = false;
    const attempt = vi
      .fn()
      .mockRejectedValueOnce(new Error("HTTP 502"))
      .mockImplementationOnce(async () => {
        settled = true;
      });
    retryUntil({ isSettled: () => settled, attempt, delayMs: 100 });
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(100);
    expect(attempt).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(10_000);
    expect(attempt).toHaveBeenCalledTimes(2);
  });

  it("cancel stops the loop and clears the pending timer", async () => {
    const attempt = vi.fn();
    const cancel = retryUntil({
      isSettled: () => false,
      attempt,
      attempts: 5,
      delayMs: 100,
    });
    await vi.advanceTimersByTimeAsync(0);
    expect(attempt).toHaveBeenCalledTimes(1);
    cancel();
    await vi.advanceTimersByTimeAsync(100_000);
    expect(attempt).toHaveBeenCalledTimes(1);
  });
});
