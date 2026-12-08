// @vitest-environment jsdom
/**
 * `branchCards.ts` — the archive/job card data model (ADR-129 §7).
 *
 * Worth pinning: an archive card needs **no** timeline insertion logic and no
 * detail request, because an archive *is* a tool call — its row is its place in
 * time and its arguments already hold the contract's three fields. This test is
 * the check on that claim: if `archivedCardFromToolCall` ever starts returning a
 * card for a call that did not succeed (no `B-*` in the result), or stops
 * carrying the evidence, the card silently invents an archive that does not
 * exist, or opens empty and fires a request that was never needed.
 */
import { describe, expect, it } from "vitest";
import { archivedCardFromToolCall, splitBrief } from "./branchCards";

const ARCHIVE_ARGS = JSON.stringify({
  goal: "让归档与 subagent 共用一份结构化契约",
  conclusion: "两处都写 {goal,conclusion,evidence}，校验只查结构与定位符",
  evidence: [
    "core/acowork-runtime/src/branch/contract.rs:validate — 三字段非空",
    "core/acowork-runtime/src/agent/archive.rs:commit — 一次 append 提交",
  ],
});

/** What the tool returns on success — the id lives here, not in the arguments. */
const OK_RESULT = "[已归档 B-00007] 12 条消息 → 目录第 7 条\n目录行：B-00007 · …";

describe("archivedCardFromToolCall", () => {
  it("builds the card from the call's own arguments and the result's id", () => {
    const card = archivedCardFromToolCall("context_archive", ARCHIVE_ARGS, OK_RESULT);
    expect(card).not.toBeNull();
    expect(card!.id).toBe("B-00007");
    expect(card!.evidence).toHaveLength(2);
    // The folded line is the pair, composed the same way the server composes it.
    expect(splitBrief(card!.brief)).toEqual({
      goal: "让归档与 subagent 共用一份结构化契约",
      conclusion: "两处都写 {goal,conclusion,evidence}，校验只查结构与定位符",
    });
  });

  it("carries the contract's three fields and nothing scraped from prose", () => {
    // The result's wording ("12 条消息") is display text, not data: a reworded
    // result must not change what the card shows.
    const card = archivedCardFromToolCall("context_archive", ARCHIVE_ARGS, OK_RESULT);
    expect(card).not.toHaveProperty("messages");
    expect(card).not.toHaveProperty("tokens");
  });

  it("returns null when the call did not archive anything", () => {
    // A rejected archive: the tool answered with why, and there is no `B-*`.
    const refused = "归档失败：当前上下文没有完整的往返";
    expect(archivedCardFromToolCall("context_archive", ARCHIVE_ARGS, refused)).toBeNull();
    // A successful call of another tool never becomes a card.
    expect(archivedCardFromToolCall("file_read", ARCHIVE_ARGS, OK_RESULT)).toBeNull();
  });

  it("returns null rather than half a card when the arguments are not the contract", () => {
    const noConclusion = JSON.stringify({ goal: "只有目标", evidence: ["a.rs:1 — x"] });
    expect(archivedCardFromToolCall("context_archive", noConclusion, OK_RESULT)).toBeNull();
    expect(archivedCardFromToolCall("context_archive", "{not json", OK_RESULT)).toBeNull();
  });

  it("keeps unlocated evidence off the card instead of rendering blanks", () => {
    const card = archivedCardFromToolCall(
      "context_archive",
      JSON.stringify({ goal: "g", conclusion: "c", evidence: ["ok.rs:1 — x", "", 42] }),
      OK_RESULT,
    );
    expect(card!.evidence).toEqual(["ok.rs:1 — x"]);
  });
});