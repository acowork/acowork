import { describe, expect, it } from "vitest";
import { collectSubagentJobsFromExploreItems } from "./SubagentJobCard";

describe("collectSubagentJobsFromExploreItems", () => {
  it("pairs subagent intent_send calls with results and skips gateway targets", () => {
    const jobs = collectSubagentJobsFromExploreItems([
      {
        type: "tool_call",
        toolName: "intent_send",
        toolCallId: "c1",
        content: JSON.stringify({ target: "subagent:explorer", action: "design_research" }),
      },
      {
        type: "tool_result",
        toolCallId: "c1",
        toolStatus: "error",
        content: "subagent 'explorer' failed (session_id: s1, conversation_id: c1): 403",
      },
      {
        type: "tool_call",
        toolName: "intent_send",
        toolCallId: "c2",
        content: JSON.stringify({
          target: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d",
          action: "ping",
        }),
      },
      {
        type: "tool_call",
        toolName: "file_read",
        toolCallId: "c3",
        content: JSON.stringify({ path: "a.ts" }),
      },
      {
        type: "tool_call",
        toolName: "intent_send",
        toolCallId: "c4",
        content: JSON.stringify({ target: "subagent:reviewer", action: "review" }),
      },
    ]);

    expect(jobs).toHaveLength(2);
    expect(jobs[0]).toMatchObject({
      isPending: false,
      isError: true,
      isSuccess: false,
    });
    expect(jobs[1]).toMatchObject({
      isPending: true,
      isError: false,
      isSuccess: false,
    });
  });
});
