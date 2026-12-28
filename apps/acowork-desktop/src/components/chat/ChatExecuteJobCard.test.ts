import { describe, expect, it } from "vitest";
import { collectChatExecuteJobsFromMessages } from "./ChatExecuteJobCard";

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
});
