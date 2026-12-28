import { describe, expect, it } from "vitest";
import { latestAnswer, runState } from "./ChatRunBubble";
import type { ChatBlockEntry } from "../../lib/chatBlocks";
import type { RoundItem, RunBlock } from "../../lib/chatTranscript";

const round = (ref: string): RoundItem =>
  ({ ref, roundRow: { seq: 1 } }) as RoundItem;

const block: RunBlock = {
  kind: "run",
  instanceId: "bot-1",
  execSessionId: "sess-1",
  rounds: [round("bot-1|sess-1|r:1")],
  anchorRow: { seq: 1 } as RunBlock["anchorRow"],
};

function entry(
  status: ChatBlockEntry["status"],
  projectionStatus?: string,
  answer?: string,
): ChatBlockEntry {
  return {
    ref: "bot-1|sess-1|r:1",
    agent_instance_id: "bot-1",
    agent_session_id: "sess-1",
    round_id: "r:1",
    status,
    projection: projectionStatus
      ? {
          round_id: "r:1",
          terminal: true,
          status: projectionStatus,
          answer: answer ? { body: answer, ts: "t" } : null,
        }
      : undefined,
  };
}

describe("runState (ADR-135 human stop)", () => {
  it("maps aborted and interrupted to interrupted, not failed", () => {
    expect(runState(block, { "bot-1|sess-1|r:1": entry("ok", "aborted") })).toBe(
      "interrupted",
    );
    expect(
      runState(block, { "bot-1|sess-1|r:1": entry("ok", "interrupted") }),
    ).toBe("interrupted");
  });

  it("keeps a real fault as failed", () => {
    expect(runState(block, { "bot-1|sess-1|r:1": entry("ok", "failed") })).toBe(
      "failed",
    );
  });

  it("reads the newest round that actually answered", () => {
    const multi: RunBlock = {
      ...block,
      rounds: [round("bot-1|sess-1|r:1"), round("bot-1|sess-1|r:2")],
    };
    const entries = {
      "bot-1|sess-1|r:1": entry("ok", "completed", "first"),
      "bot-1|sess-1|r:2": {
        ...entry("ok", "aborted"),
        ref: "bot-1|sess-1|r:2",
        round_id: "r:2",
      },
    };
    expect(latestAnswer(multi, entries)).toBe("first");
    expect(runState(multi, entries)).toBe("interrupted");
  });
});
