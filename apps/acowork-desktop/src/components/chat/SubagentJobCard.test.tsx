import { describe, expect, it } from "vitest";
import {
  collectSubagentJobsFromExploreItems,
  collectSubagentJobsFromStubFacts,
} from "./SubagentJobCard";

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
        toolData: {
          subagent_name: "explorer",
          subagent_session_id: "s1",
          failed: true,
        },
      },
      {
        type: "tool_call",
        toolName: "intent_send",
        toolCallId: "c2",
        content: JSON.stringify({ target: "other-agent", action: "ping" }),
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
      resultMeta: {
        subagent_name: "explorer",
        subagent_session_id: "s1",
        failed: true,
      },
    });
    expect(jobs[1]).toMatchObject({
      isPending: true,
      isError: false,
      isSuccess: false,
    });
  });

  it("forwards toolData so truncated live results still open via metadata", () => {
    const jobs = collectSubagentJobsFromExploreItems([
      {
        type: "tool_call",
        toolName: "intent_send",
        toolCallId: "c1",
        content: JSON.stringify({ target: "subagent:reviewer", action: "review" }),
      },
      {
        type: "tool_result",
        toolCallId: "c1",
        toolStatus: "success",
        content: "ok line1\nline2\nline3\nline4\nline5",
        toolData: {
          subagent_name: "reviewer",
          subagent_session_id: "child-sess",
          delivery: "in-process",
        },
      },
    ]);
    expect(jobs).toHaveLength(1);
    expect(jobs[0].resultMeta).toMatchObject({
      subagent_name: "reviewer",
      subagent_session_id: "child-sess",
    });
  });
});

describe("collectSubagentJobsFromStubFacts", () => {
  it("builds openable cards from explore_stub forwarded facts", () => {
    const jobs = collectSubagentJobsFromStubFacts([
      {
        subagent_name: "explorer",
        subagent_session_id: "sid-1",
        delivery: "in-process",
      },
      { produced: [{ rel_path: "a.md" }] },
    ]);
    expect(jobs).toHaveLength(1);
    expect(jobs[0]).toMatchObject({
      isPending: false,
      isSuccess: true,
      resultMeta: {
        subagent_name: "explorer",
        subagent_session_id: "sid-1",
      },
    });
  });
});
