// @vitest-environment jsdom
/**
 * `branchCards.ts` — the one thing left that is pure client logic.
 *
 * An archive card no longer comes from a `context_archive` tool row: the
 * Runtime assembles the timeline (ADR-129 §十) and an archive arrives as a
 * `goal` user bubble plus a `conclusion` assistant bubble. What still needs
 * splitting on the client is the index's one-line `brief`, which the subagent
 * card and the folded branch pill both render.
 */
import { describe, expect, it } from "vitest";
import { splitBrief } from "./branchCards";

describe("splitBrief", () => {
  it("splits on the first separator only", () => {
    expect(splitBrief("让归档与 subagent 共用一份契约 → 两处都写三字段")).toEqual({
      goal: "让归档与 subagent 共用一份契约",
      conclusion: "两处都写三字段",
    });
    expect(splitBrief("g → c → 多余")).toEqual({ goal: "g", conclusion: "c → 多余" });
  });

  it("keeps a separator-less brief whole instead of inventing a conclusion", () => {
    expect(splitBrief("只有目标")).toEqual({ goal: "只有目标", conclusion: "" });
  });
});