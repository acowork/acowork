/**
 * The subagent completion notice → card facts.
 *
 * The row is written by the Runtime, so the parse must survive both writers:
 * current metadata (authoritative) and a notice whose metadata lost a field
 * (content markers). And the one fact the reader must never get wrong: a job
 * that stopped early must not read as a finished answer — the first release
 * showed the salvaged partial text inside a plain bubble with no such label.
 */
import { describe, expect, it } from "vitest";
import {
  SUBAGENT_COMPLETED_META_TYPE,
  subagentCompletedFromMeta,
} from "./subagentJobFacts";

const COMPLETED_NOTICE = [
  "[subagent finished] job_id=sa-3 state=completed turns=4 tokens=5120",
  "task: count the files in docs/",
  "model: gpt-x",
  "--- result ---",
  "There are 42 files.",
].join("\n");

describe("subagentCompletedFromMeta", () => {
  it("reads the metadata the Runtime writes", () => {
    const facts = subagentCompletedFromMeta(
      {
        type: SUBAGENT_COMPLETED_META_TYPE,
        job_id: "sa-3",
        state: "completed",
        turns: 4,
        spent_tokens: 5120,
        model: "gpt-x",
        task: "count the files in docs/",
      },
      COMPLETED_NOTICE,
    );
    expect(facts).toMatchObject({
      jobId: "sa-3",
      state: "completed",
      turns: 4,
      spentTokens: 5120,
      model: "gpt-x",
      task: "count the files in docs/",
      incomplete: false,
    });
    expect(facts.result).toBe("There are 42 files.");
  });

  it("falls back to the content markers when a field is missing", () => {
    const facts = subagentCompletedFromMeta({ job_id: "sa-3" }, COMPLETED_NOTICE);
    expect(facts.state).toBe("completed");
    expect(facts.turns).toBe(4);
    expect(facts.spentTokens).toBe(5120);
    expect(facts.model).toBe("gpt-x");
    expect(facts.result).toBe("There are 42 files.");
  });

  it("labels a job that stopped early as incomplete", () => {
    const facts = subagentCompletedFromMeta(
      { job_id: "sa-4", state: "hard_killed", turns: 500 },
      "[subagent stopped early] job_id=sa-4 state=hard_killed turns=500 tokens=9 guards=[x]\n--- result ---\n[incomplete] max_turns=500 exhausted",
    );
    expect(facts.state).toBe("hard_killed");
    expect(facts.incomplete).toBe(true);
    expect(facts.result).toContain("[incomplete]");
  });

  it("keeps the whole body when the notice carries no marker", () => {
    // A trimmed/legacy row: nothing may be silently dropped.
    const facts = subagentCompletedFromMeta({ job_id: "sa-5" }, "just the answer");
    expect(facts.result).toBe("just the answer");
    expect(facts.state).toBe("unknown");
    expect(facts.incomplete).toBe(true);
  });

  it("never throws on an empty row", () => {
    const facts = subagentCompletedFromMeta(undefined, "");
    expect(facts.jobId).toBe("unknown");
    expect(facts.result).toBe("");
    expect(facts.turns).toBeNull();
  });
});