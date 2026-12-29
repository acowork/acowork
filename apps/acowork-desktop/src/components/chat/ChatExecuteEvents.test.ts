import { describe, expect, it } from "vitest";
import {
  collectChatExecuteEvents,
  groupEventsByRow,
  receiptSummary,
  type HostRow,
} from "./ChatExecuteEvents";
import type { TranscriptItem } from "../../lib/chatTranscript";
import type { ChatMessageRow } from "../../stores/chatSessionStore";

/** A chat transcript row; `message_id` is what a host turn anchors on. */
function row(seq: number, messageId: string): TranscriptItem {
  const r: ChatMessageRow = {
    seq,
    ts: 1_700_000_000 + seq,
    from: "human",
    to: "bot",
    kind: "user_message",
    body: "fix it",
    meta: { message_id: messageId },
  };
  return { kind: "row", row: r };
}

/** One delegation as the host log spells it: inbound id → call → receipt. */
function delegation(
  rowId: string,
  callId: string,
  sessionId: string,
  receipt: Partial<HostRow> = {},
): HostRow[] {
  return [
    { id: rowId, type: "user", content: "fix it", timestamp: 1_700_000_100_000 },
    {
      type: "tool_call",
      toolName: "intent_send",
      toolCallId: callId,
      content: JSON.stringify({ target: "execute", action: "develop" }),
      timestamp: 1_700_000_105_000,
    },
    {
      type: "tool_result",
      toolCallId: callId,
      toolStatus: "success",
      content: JSON.stringify({
        delivery: "in-process/async",
        session_id: sessionId,
        round_id: `r:${callId}`,
      }),
      timestamp: 1_700_000_109_000,
      ...receipt,
    },
  ];
}

describe("collectChatExecuteEvents", () => {
  it("emits a dispatch and its receipt, both anchored on the turn's row", () => {
    const events = collectChatExecuteEvents("bot-1", delegation("m-1", "c1", "exec-1"));

    expect(events.map((e) => [e.kind, e.anchorRowId, e.atMs])).toEqual([
      ["dispatched", "m-1", 1_700_000_105_000],
      ["done", "m-1", 1_700_000_109_000],
    ]);
    expect(events[0]?.sessionId).toBe("exec-1");
    expect(events[0]?.callId).toBe("c1");
  });

  it("reports a failed delegation with the receipt's own words, never as done", () => {
    const events = collectChatExecuteEvents(
      "bot-1",
      delegation("m-1", "c1", "exec-1", {
        toolStatus: "error",
        content: "execute dispatch failed: **session unavailable**",
      }),
    );

    expect(events.map((e) => e.kind)).toEqual(["dispatched", "failed"]);
    expect(events[1]?.summary).toBe("execute dispatch failed: session unavailable");
    expect(events[1]?.sessionId).toBeUndefined();
  });

  it("skips specialist targets and calls with no receipt yet", () => {
    const specialist: HostRow[] = [
      { id: "m-1", type: "user", content: "go" },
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
        content: "done\n\n---\nSubagent 'researcher' (delivery: in-process, session_id: child-1).",
      },
    ];
    expect(collectChatExecuteEvents("bot-1", specialist)).toEqual([]);

    const pending: HostRow[] = [
      { id: "m-1", type: "user", content: "go" },
      {
        type: "tool_call",
        toolName: "intent_send",
        toolCallId: "c1",
        content: JSON.stringify({ action: "develop" }),
      },
    ];
    expect(collectChatExecuteEvents("bot-1", pending)).toEqual([]);
  });

  it("gives a repeat delegation to the same session its own call id", () => {
    const events = collectChatExecuteEvents("bot-1", [
      ...delegation("m-1", "c1", "same-session"),
      ...delegation("m-2", "c2", "same-session"),
    ]);

    expect(events.map((e) => `${e.callId}:${e.kind}`)).toEqual([
      "c1:dispatched",
      "c1:done",
      "c2:dispatched",
      "c2:done",
    ]);
  });
});

describe("groupEventsByRow", () => {
  it("hangs each delegation on the row that opened its turn, in order", () => {
    const first = row(1, "m-1");
    const second = row(2, "m-2");
    const events = collectChatExecuteEvents("bot-1", [
      ...delegation("m-1", "c1", "exec-1"),
      ...delegation("m-2", "c2", "exec-2"),
    ]);

    const placed = groupEventsByRow([first, second], events);

    expect(placed.get(first)?.map((g) => g.key)).toEqual(["bot-1:c1"]);
    expect(placed.get(second)?.map((g) => g.key)).toEqual(["bot-1:c2"]);
    expect(placed.get(first)?.[0]?.events.map((e) => e.kind)).toEqual([
      "dispatched",
      "done",
    ]);
  });

  it("keeps two delegations to one session as two groups", () => {
    const first = row(1, "m-1");
    const second = row(2, "m-2");
    const events = collectChatExecuteEvents("bot-1", [
      ...delegation("m-1", "c1", "same-session"),
      ...delegation("m-2", "c2", "same-session"),
    ]);

    const placed = groupEventsByRow([first, second], events);

    expect(placed.get(first)?.[0]?.key).toBe("bot-1:c1");
    expect(placed.get(second)?.[0]?.key).toBe("bot-1:c2");
  });

  it("draws nothing for a delegation whose row is not loaded", () => {
    const loaded = row(5, "m-5");
    const events = collectChatExecuteEvents(
      "bot-1",
      delegation("m-old", "c1", "exec-old"),
    );

    const placed = groupEventsByRow([loaded], events);

    // No anchor, no card — in particular nothing at the tail.
    expect(placed.size).toBe(0);
  });

  it("drops events of a session a run block already draws", () => {
    const human = row(1, "m-1");
    const run: TranscriptItem = {
      kind: "run",
      instanceId: "bot-1",
      execSessionId: "exec-1",
      rounds: [],
      anchorRow: {
        seq: 2,
        ts: 1_700_000_002,
        from: "bot-1",
        to: "",
        kind: "execution_round",
        body: "",
        meta: { message_id: "m-round" },
      },
    };
    const events = collectChatExecuteEvents("bot-1", delegation("m-1", "c1", "exec-1"));

    const placed = groupEventsByRow([human, run], events);

    expect(placed.size).toBe(0);
  });
});

describe("receiptSummary", () => {
  it("keeps the words, drops the markdown, and cuts a long receipt", () => {
    expect(
      receiptSummary("**done** — see [the diff](https://x.test/a) and `a.ts`"),
    ).toBe("done — see the diff and a.ts");

    const long = receiptSummary("已提交 90c20ddbc ".repeat(40));
    expect(long.length).toBeLessThanOrEqual(140);
    expect(long.endsWith("…")).toBe(true);

    expect(receiptSummary("```ts\nconst a = 1;\n```")).toBe("const a = 1;");
  });
});
