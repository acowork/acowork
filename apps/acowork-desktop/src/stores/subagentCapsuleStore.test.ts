import { afterEach, describe, expect, it } from "vitest";
import {
  parseChatExecuteIntentResult,
  parseInProcessSubagentResult,
  parseSubagentTargetFromCall,
  subagentStatusLabel,
  useSubagentCapsuleStore,
} from "./subagentCapsuleStore";
import { useChatStore } from "./chatStore";

describe("parseChatExecuteIntentResult", () => {
  it("parses the async chat→execute receipt", () => {
    expect(
      parseChatExecuteIntentResult(
        JSON.stringify({
          delivery: "in-process/async",
          session_id: "20261228_202608_e896f1",
          round_id: "r:m-1",
        }),
      ),
    ).toEqual({
      sessionId: "20261228_202608_e896f1",
      roundId: "r:m-1",
      delivery: "in-process/async",
    });
  });

  it("rejects subagent footers and non-JSON", () => {
    expect(
      parseChatExecuteIntentResult(
        "Subagent 'x' replied (delivery: in-process, session_id: abc):\nok",
      ),
    ).toBeNull();
    expect(parseChatExecuteIntentResult("not json")).toBeNull();
  });

  it("rejects receipts without session_id", () => {
    expect(
      parseChatExecuteIntentResult(
        JSON.stringify({ delivery: "in-process/async", round_id: "r:1" }),
      ),
    ).toBeNull();
  });
});

describe("parseSubagentTargetFromCall", () => {
  it("extracts name from subagent: target", () => {
    expect(
      parseSubagentTargetFromCall(JSON.stringify({ target: "subagent:researcher", action: "go" })),
    ).toBe("researcher");
  });

  it("extracts bare specialist name", () => {
    expect(
      parseSubagentTargetFromCall(JSON.stringify({ target: "researcher", action: "go" })),
    ).toBe("researcher");
  });

  it("returns null for gateway instance targets", () => {
    expect(
      parseSubagentTargetFromCall(
        JSON.stringify({ target: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d" }),
      ),
    ).toBeNull();
  });

  it("returns null for chat-injected execute destination", () => {
    expect(parseSubagentTargetFromCall(JSON.stringify({ target: "execute", action: "go" }))).toBeNull();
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

describe("D12 U5: capsules never enter openSessionIds", () => {
  afterEach(() => {
    useSubagentCapsuleStore.setState({ agents: {} });
  });

  it("openCapsule does not push into agentStates.openSessionIds", () => {
    const before = useChatStore.getState().agentStates;
    useSubagentCapsuleStore.getState().openCapsule("agent-1", {
      name: "researcher",
      childSessionId: "child-sid",
      summary: "done",
      parentSessionId: "parent-sid",
    });
    expect(useSubagentCapsuleStore.getState().agents["agent-1"]?.byParent["parent-sid"]).toHaveLength(
      1,
    );
    // Capsule store is a separate map — chatStore openSessionIds must stay untouched.
    expect(useChatStore.getState().agentStates).toEqual(before);
    const openIds = useChatStore.getState().agentStates["agent-1"]?.openSessionIds;
    expect(openIds ?? []).not.toContain("child-sid");
  });
});
