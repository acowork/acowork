import { describe, expect, it } from "vitest";
import {
  collectChatExecuteJobsFromMessages,
  groupJobsByAnchor,
  type ChatExecuteJob,
} from "./ChatExecuteJobCard";
import type { TranscriptItem } from "../../lib/chatTranscript";

describe("collectChatExecuteJobsFromMessages", () => {
  it("emits a job only after tool_result with session_id", () => {
    expect(
      collectChatExecuteJobsFromMessages([
        {
          type: "tool_call",
          toolName: "intent_send",
          toolCallId: "c1",
          content: JSON.stringify({ action: "develop", params: { brief: "x" } }),
        },
      ]),
    ).toEqual([]);

    expect(
      collectChatExecuteJobsFromMessages([
        {
          type: "tool_call",
          toolName: "intent_send",
          toolCallId: "c1",
          content: JSON.stringify({ action: "develop", params: { brief: "x" } }),
        },
        {
          type: "tool_result",
          toolCallId: "c1",
          toolStatus: "success",
          content: JSON.stringify({
            delivery: "in-process/async",
            session_id: "sess-exec-1",
            round_id: "r:m-1",
          }),
        },
      ]),
    ).toEqual([
      { sessionId: "sess-exec-1", roundId: "r:m-1", isError: false },
    ]);
  });

  it("skips specialist targets (execute→worker)", () => {
    expect(
      collectChatExecuteJobsFromMessages([
        {
          type: "tool_call",
          toolName: "intent_send",
          toolCallId: "c1",
          content: JSON.stringify({ target: "researcher", action: "go" }),
        },
        {
          type: "tool_result",
          toolCallId: "c1",
          toolStatus: "success",
          content:
            "done\n\n---\nSubagent 'researcher' (delivery: in-process, session_id: child-1).",
        },
      ]),
    ).toEqual([]);
  });

  it("dedupes by session_id across renewals", () => {
    const jobs = collectChatExecuteJobsFromMessages([
      {
        type: "tool_call",
        toolName: "intent_send",
        toolCallId: "c1",
        content: JSON.stringify({ target: "execute", action: "a" }),
      },
      {
        type: "tool_result",
        toolCallId: "c1",
        toolStatus: "success",
        content: JSON.stringify({
          delivery: "in-process/async",
          session_id: "same",
          round_id: "r:1",
        }),
      },
      {
        type: "tool_call",
        toolName: "intent_send",
        toolCallId: "c2",
        content: JSON.stringify({ action: "b" }),
      },
      {
        type: "tool_result",
        toolCallId: "c2",
        toolStatus: "success",
        content: JSON.stringify({
          delivery: "in-process/async",
          session_id: "same",
          round_id: "r:2",
        }),
      },
    ]);
    expect(jobs).toEqual([{ sessionId: "same", roundId: "r:1", isError: false }]);
  });

  it("marks tool_result errors", () => {
    expect(
      collectChatExecuteJobsFromMessages([
        {
          type: "tool_call",
          toolName: "intent_send",
          toolCallId: "c1",
          content: JSON.stringify({ action: "develop" }),
        },
        {
          type: "tool_result",
          toolCallId: "c1",
          toolStatus: "error",
          content: JSON.stringify({
            delivery: "in-process/async",
            session_id: "sess-bad",
          }),
        },
      ]),
    ).toEqual([{ sessionId: "sess-bad", roundId: undefined, isError: true }]);
  });

  it("carries the intent_send call's time as the job's anchor", () => {
    const jobs = collectChatExecuteJobsFromMessages([
      {
        type: "tool_call",
        toolName: "intent_send",
        toolCallId: "c1",
        timestamp: 1_700_000_000_000,
        content: JSON.stringify({ action: "develop" }),
      },
      {
        type: "tool_result",
        toolCallId: "c1",
        toolStatus: "success",
        timestamp: 1_700_000_900_000,
        content: JSON.stringify({
          delivery: "in-process/async",
          session_id: "sess-1",
        }),
      },
    ]);
    expect(jobs[0]?.anchorTs).toBe(1_700_000_000_000);
  });
});

// ── Placement (regression: a finished delegation followed every new message) ──

/** A Chat row: `ts` is Unix SECONDS (the user service's `SessionMessage.ts`). */
function row(seq: number, ts: number): TranscriptItem {
  return {
    kind: "row",
    row: { seq, ts, from: "u1", to: "", kind: "user_message", body: "" },
  };
}

/** A delegation's call time: epoch MILLISECONDS (a Runtime log row's `ts`). */
function ms(seconds: number): number {
  return seconds * 1000;
}

describe("groupJobsByAnchor", () => {
  it("keeps a finished delegation at its own turn when a new message lands", () => {
    const oldUser = row(1, 1_700_000_100);
    const chatAnswer = row(2, 1_700_000_900);
    const newUser = row(3, 1_700_009_000);
    const items = [oldUser, chatAnswer, newUser];
    // The host's intent_send call, seconds after the human's sentence.
    const jobs: ChatExecuteJob[] = [
      { sessionId: "exec-old", isError: false, anchorTs: ms(1_700_000_105) },
    ];

    const placed = groupJobsByAnchor(items, jobs);

    // Under the human row that opened its turn — not after the newest message.
    expect(placed.byItem.get(oldUser)).toEqual(jobs);
    expect(placed.byItem.get(newUser)).toBeUndefined();
    expect(placed.tail).toEqual([]);
  });

  it("anchors under an execution-round block when that is the turn's last item", () => {
    const user = row(1, 1_700_000_100);
    const run: TranscriptItem = {
      kind: "run",
      instanceId: "a1",
      execSessionId: "s1",
      rounds: [],
      anchorRow: {
        seq: 2,
        ts: 1_700_000_300,
        from: "a1",
        to: "",
        kind: "execution_round",
        body: "",
      },
    };
    const later = row(3, 1_700_009_000);
    const jobs: ChatExecuteJob[] = [
      { sessionId: "exec-1", isError: false, anchorTs: ms(1_700_000_400) },
    ];

    const placed = groupJobsByAnchor([user, run, later], jobs);

    expect(placed.byItem.get(run)).toEqual(jobs);
    expect(placed.tail).toEqual([]);
  });

  it("compares the call's milliseconds against the rows' seconds", () => {
    // Same instant, two clocks: the human's row is 1_700_000_100 *seconds* and
    // the call is 1_700_000_100_000 *milliseconds*. Comparing them raw made
    // every row look older than every call, so each delegation anchored on the
    // newest item — the card sank with the transcript.
    const oldUser = row(1, 1_700_000_100);
    const newest = row(2, 1_700_005_000);
    const jobs: ChatExecuteJob[] = [
      { sessionId: "exec-same-second", isError: false, anchorTs: ms(1_700_000_100) },
    ];

    const placed = groupJobsByAnchor([oldUser, newest], jobs);

    expect(placed.byItem.get(oldUser)).toEqual(jobs);
    expect(placed.byItem.get(newest)).toBeUndefined();
  });

  it("leaves at the tail only a delegation older than every loaded row", () => {
    const items = [row(1, 1_700_005_000), row(2, 1_700_009_000)];
    const jobs: ChatExecuteJob[] = [
      { sessionId: "exec-ancient", isError: false, anchorTs: ms(1_700_000_100) },
      { sessionId: "exec-undated", isError: false },
    ];

    const placed = groupJobsByAnchor(items, jobs);

    expect(placed.byItem.size).toBe(0);
    expect(placed.tail).toEqual(jobs);
  });
});
