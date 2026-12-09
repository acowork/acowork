/**
 * The card's fill rule (design §13 / acceptance A9, A11, A12).
 *
 * The point of these cases is the property that replaced the count-based rule:
 * how many messages a card shows is decided by the messages' own length against
 * the available height, so a card of short messages shows MORE than a card of
 * long ones at the same size.
 */
import { describe, expect, it } from "vitest";
import {
  MINI_FIT_HARD_CAP,
  fitMiniMessages,
  shrinkMiniFit,
  type MiniFitMessage,
  type MiniFitMetrics,
} from "./miniTranscriptFit";

/** A 320px-wide card: 11px text, ~17px lines, ~30 chars per line. */
const METRICS: MiniFitMetrics = {
  available: 200,
  lineHeight: 17,
  charsPerLine: 30,
  bubblePadding: 8,
  gap: 4,
};

const short = (n: number): MiniFitMessage[] =>
  Array.from({ length: n }, (_, i) => ({ text: `第 ${i} 条短消息` }));
const long = (n: number): MiniFitMessage[] =>
  Array.from({ length: n }, (_, i) => ({ text: "长".repeat(299) + i }));

describe("fitMiniMessages", () => {
  it("fills a card with more short messages than long ones (A12)", () => {
    const fewShort = fitMiniMessages(short(12), METRICS);
    const fewLong = fitMiniMessages(long(12), METRICS);
    expect(fewShort.length).toBeGreaterThan(fewLong.length);
    // Both are bounded by HEIGHT, not by a constant.
    expect(fewLong.length).toBeGreaterThan(0);
  });

  it("keeps the newest messages and drops the ones above (A9)", () => {
    const messages = short(12);
    const chosen = fitMiniMessages(messages, METRICS);
    const newest = chosen[chosen.length - 1];
    expect(newest.index).toBe(messages.length - 1);
    // Contiguous run ending at the newest message.
    expect(chosen.map((c) => c.index)).toEqual(
      chosen.map((_, i) => messages.length - chosen.length + i),
    );
  });

  it("clamps the oldest message that only half fits instead of dropping it", () => {
    // 300 chars / 30 per line = 10 lines = 178px: two fit, the third only
    // partially — it must appear cut, not vanish.
    const chosen = fitMiniMessages(long(3), { ...METRICS, available: 150 });
    expect(chosen).toHaveLength(1);
    expect(chosen[0].naturalLines).toBe(10);
    expect(chosen[0].lines).toBeLessThan(chosen[0].naturalLines);
    expect(chosen[0].lines).toBeGreaterThan(0);
  });

  it("renders nothing when the card has no room, and everything when it has plenty", () => {
    expect(fitMiniMessages(short(5), { ...METRICS, available: 0 })).toEqual([]);
    const roomy = fitMiniMessages(short(5), { ...METRICS, available: 2000 });
    expect(roomy).toHaveLength(5);
    expect(roomy.every((l) => l.lines === l.naturalLines)).toBe(true);
  });

  it("never puts more than the DOM ceiling in a card (A11)", () => {
    const chosen = fitMiniMessages(short(500), { ...METRICS, available: 100000 });
    expect(chosen).toHaveLength(MINI_FIT_HARD_CAP);
    // ...and it is the NEWEST 30 that survive.
    expect(chosen[chosen.length - 1].index).toBe(499);
    expect(chosen[0].index).toBe(500 - MINI_FIT_HARD_CAP);
  });
});

describe("shrinkMiniFit", () => {
  it("takes the measured overflow off the oldest message's lines first", () => {
    const chosen = fitMiniMessages(long(3), METRICS);
    expect(chosen).toHaveLength(1);
    const shrunk = shrinkMiniFit(chosen, 2 * METRICS.lineHeight, METRICS.lineHeight);
    expect(shrunk).toHaveLength(1);
    expect(shrunk[0].lines).toBe(chosen[0].lines - 2);
  });

  it("drops the oldest message once it is down to its last line", () => {
    const chosen = fitMiniMessages(long(3), METRICS);
    // More overflow than one clamped message can give back.
    const shrunk = shrinkMiniFit(chosen, 400, METRICS.lineHeight);
    expect(shrunk).toEqual([]);
  });

  it("keeps the tail intact when only the oldest has room to give", () => {
    const chosen = fitMiniMessages(short(6), { ...METRICS, available: 300 });
    const shrunk = shrinkMiniFit(chosen, 2 * METRICS.lineHeight, METRICS.lineHeight);
    // Every chosen message is a single line, so the overflow costs messages
    // from the top — never the newest one.
    expect(shrunk.length).toBe(chosen.length - 2);
    expect(shrunk[shrunk.length - 1].index).toBe(chosen[chosen.length - 1].index);
  });

  it("is a no-op without overflow (the common case)", () => {
    const chosen = fitMiniMessages(short(3), METRICS);
    expect(shrinkMiniFit(chosen, 0, METRICS.lineHeight)).toEqual(chosen);
  });
});
