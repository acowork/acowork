import { describe, expect, it } from "vitest";
import { sumTokenStats } from "./tokens";
import { durationParts, isOnLocalDay, startOfLocalDay } from "./time";
import type { TokenStatsResponse } from "../types";

function stats(input: number, output: number): TokenStatsResponse {
  return {
    consistent: true,
    items: [
      {
        provider: "p",
        model: "m",
        total_input: input,
        total_output: output,
        total_cache_read: 999,
        total_cache_write: 111,
        total_cost: null,
      },
    ],
  };
}

describe("sumTokenStats", () => {
  it("counts input + output, the same metric the donut uses", () => {
    expect(sumTokenStats(stats(700, 300))).toEqual({ state: "ok", data: 1000 });
  });

  it("reports 'unavailable' rather than 0 when the statistics are missing", () => {
    const out = sumTokenStats(null);
    expect(out.state).toBe("unavailable");
    expect(out.data).toBeNull();
  });

  it("is 0 for a bot that genuinely has no usage yet", () => {
    expect(sumTokenStats({ consistent: true, items: [] })).toEqual({ state: "ok", data: 0 });
  });
});

describe("startOfLocalDay / isOnLocalDay", () => {
  const now = new Date(2026, 2, 5, 14, 30, 0).getTime();

  it("treats both ends of the local day as today", () => {
    expect(isOnLocalDay(new Date(2026, 2, 5, 0, 0, 1).toISOString(), now)).toBe(true);
    expect(isOnLocalDay(new Date(2026, 2, 5, 23, 59, 59).toISOString(), now)).toBe(true);
  });

  it("rejects yesterday and tomorrow", () => {
    expect(isOnLocalDay(new Date(2026, 2, 4, 23, 59, 59).toISOString(), now)).toBe(false);
    expect(isOnLocalDay(new Date(2026, 2, 6, 0, 0, 1).toISOString(), now)).toBe(false);
  });

  it("tolerates garbage timestamps", () => {
    expect(isOnLocalDay("not-a-date", now)).toBe(false);
    expect(isOnLocalDay(null, now)).toBe(false);
  });

  it("returns the local midnight, not a UTC one", () => {
    const midnight = new Date(startOfLocalDay(now));
    expect(midnight.getHours()).toBe(0);
    expect(midnight.getDate()).toBe(5);
  });
});

describe("durationParts", () => {
  it("splits hours and minutes", () => {
    expect(durationParts(0)).toEqual({ hours: 0, minutes: 0 });
    expect(durationParts(59_000)).toEqual({ hours: 0, minutes: 0 });
    expect(durationParts(61 * 60_000)).toEqual({ hours: 1, minutes: 1 });
  });

  it("never reports a negative duration when the clock goes backwards", () => {
    expect(durationParts(-5000)).toEqual({ hours: 0, minutes: 0 });
    expect(durationParts(Number.NaN)).toEqual({ hours: 0, minutes: 0 });
  });
});