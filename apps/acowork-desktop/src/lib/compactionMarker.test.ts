import { describe, expect, it } from "vitest";
import { compactionSummaryText, parseCompactionMarker } from "./compactionMarker";

/**
 * Regression: the compaction card rendered `</summary> <user_intent>…` verbatim.
 * The old strip used a whole-string anchor (`/^<summary>…<\/summary>$/`), which
 * cannot match a marker that also carries a `<user_intent>` block, so nothing
 * was stripped and the model-facing intent list leaked into the transcript.
 */
describe("parseCompactionMarker", () => {
  it("splits the two blocks of a real marker", () => {
    const marker =
      "<summary>用户要求把 my todo 做成三卡片 dashboard。\n下一步见评估。</summary>\n" +
      "<user_intent>左侧栏我的待办要做个dashboard\n把 workflow 和 projects 收进一个 dashboard</user_intent>";

    const parsed = parseCompactionMarker(marker);

    expect(parsed.hasSummaryBlock).toBe(true);
    expect(parsed.summary).toBe(
      "用户要求把 my todo 做成三卡片 dashboard。\n下一步见评估。",
    );
    expect(parsed.userIntent).toBe(
      "左侧栏我的待办要做个dashboard\n把 workflow 和 projects 收进一个 dashboard",
    );
  });

  it("leaves no block tags in the card body", () => {
    const body = compactionSummaryText(
      "<summary>prose</summary>\n<user_intent>intents</user_intent>",
    );

    expect(body).toBe("prose");
    expect(body).not.toContain("<summary>");
    expect(body).not.toContain("</summary>");
    expect(body).not.toContain("user_intent");
    expect(body).not.toContain("intents");
  });

  it("ignores the intent block when the summary block is missing", () => {
    const parsed = parseCompactionMarker(
      "legacy prose only\n<user_intent>do not show me</user_intent>",
    );

    expect(parsed.hasSummaryBlock).toBe(false);
    expect(parsed.summary).toBe("legacy prose only");
    expect(parsed.userIntent).toBe("do not show me");
  });

  it("keeps prose that carries no tags at all", () => {
    expect(compactionSummaryText("  plain legacy summary  ")).toBe(
      "plain legacy summary",
    );
  });

  it("keeps a summary block that arrived without an intent block", () => {
    const parsed = parseCompactionMarker("<summary>only prose</summary>");

    expect(parsed.summary).toBe("only prose");
    expect(parsed.userIntent).toBe("");
  });

  it("survives an empty string", () => {
    expect(parseCompactionMarker("")).toEqual({
      summary: "",
      userIntent: "",
      hasSummaryBlock: false,
    });
  });
});