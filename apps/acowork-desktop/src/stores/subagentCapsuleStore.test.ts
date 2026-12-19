import { describe, expect, it } from "vitest";
import {
  parseInProcessSubagentResult,
  parseSubagentTargetFromCall,
  subagentStatusLabel,
} from "./subagentCapsuleStore";

describe("parseSubagentTargetFromCall", () => {
  it("extracts name from subagent: target", () => {
    expect(
      parseSubagentTargetFromCall(JSON.stringify({ target: "subagent:researcher", action: "go" })),
    ).toBe("researcher");
  });

  it("returns null for gateway instance targets", () => {
    expect(
      parseSubagentTargetFromCall(
        JSON.stringify({ target: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d" }),
      ),
    ).toBeNull();
  });
});

describe("parseInProcessSubagentResult", () => {
  it("parses reply-first footer format (Done channel)", () => {
    const raw =
      'Theme verified on desktop.\n\n---\nSubagent \'researcher\' (delivery: in-process, session_id: abc-123, conversation_id: conv-1). For a follow-up in the same conversation pass conversation_id: "conv-1".';
    expect(parseInProcessSubagentResult(raw)).toEqual({
      name: "researcher",
      sessionId: "abc-123",
      conversationId: "conv-1",
      reply: "Theme verified on desktop.",
    });
  });

  it("parses legacy delivery line", () => {
    const raw =
      "Subagent 'researcher' replied (delivery: in-process, session_id: abc-123):\nhello";
    expect(parseInProcessSubagentResult(raw)).toEqual({
      name: "researcher",
      sessionId: "abc-123",
      conversationId: undefined,
      reply: "hello",
    });
  });

  it("parses legacy conversation_id follow-up line", () => {
    const raw =
      'Subagent \'researcher\' replied (delivery: in-process, session_id: abc-123, conversation_id: conv-1). For a follow-up in the same conversation pass conversation_id: "conv-1".\nhello';
    expect(parseInProcessSubagentResult(raw)).toEqual({
      name: "researcher",
      sessionId: "abc-123",
      conversationId: "conv-1",
      reply: "hello",
    });
  });
});

describe("subagentStatusLabel", () => {
  it("labels waiting_approval for U8", () => {
    expect(subagentStatusLabel("waiting_approval")).toBe("waiting approval");
  });
});
