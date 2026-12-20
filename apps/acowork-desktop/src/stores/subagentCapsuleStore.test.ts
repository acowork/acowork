import { describe, expect, it, vi } from "vitest";
import {
  discoverCapsulesFromMessages,
  isCapsuleDismissed,
  parseCapsuleKey,
  parseInProcessSubagentResult,
  parseSubagentTargetFromCall,
  resolveInProcessSubagentRef,
  selectActiveCapsule,
  selectCapsulesForParent,
  shouldStopInFlightPoll,
  subagentDisplayLabel,
  subagentStatusLabel,
  useSubagentCapsuleStore,
  IN_FLIGHT_POLL_MAX_ATTEMPTS,
} from "./subagentCapsuleStore";

describe("parseSubagentTargetFromCall", () => {
  it("extracts name from legacy subagent: target", () => {
    expect(
      parseSubagentTargetFromCall(JSON.stringify({ target: "subagent:researcher", action: "go" })),
    ).toBe("researcher");
  });

  it("extracts bare name from subagent_send", () => {
    expect(
      parseSubagentTargetFromCall(
        JSON.stringify({ target: "reviewer", action: "review" }),
        "subagent_send",
      ),
    ).toBe("reviewer");
  });

  it("returns null for gateway instance targets on intent_send", () => {
    expect(
      parseSubagentTargetFromCall(
        JSON.stringify({ target: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d" }),
        "intent_send",
      ),
    ).toBeNull();
  });
});

describe("parseInProcessSubagentResult", () => {
  it("parses line-1 envelope that survives ADR-035 5-line truncation", () => {
    const raw =
      "Subagent 'reviewer' (delivery: in-process, session_id: sid-9, conversation_id: c-9)\n\n" +
      "line2\nline3\nline4\nline5";
    expect(parseInProcessSubagentResult(raw)).toEqual({
      name: "reviewer",
      sessionId: "sid-9",
      conversationId: "c-9",
      reply: "line2\nline3\nline4\nline5",
    });
  });

  it("parses reply-first footer format (Done channel)", () => {
    const raw =
      "Theme verified on desktop.\n\n---\nSubagent 'researcher' (delivery: in-process, session_id: abc-123, conversation_id: conv-1).";
    expect(parseInProcessSubagentResult(raw)).toEqual({
      name: "researcher",
      sessionId: "abc-123",
      conversationId: "conv-1",
      reply: "Theme verified on desktop.",
    });
  });

  it("still parses legacy footers that urged conversation_id reuse", () => {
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

  it("parses failed envelope with session_id", () => {
    const raw =
      "subagent 'explorer' failed (session_id: s1, conversation_id: c1): 403 No API-key";
    expect(parseInProcessSubagentResult(raw)).toEqual({
      name: "explorer",
      sessionId: "s1",
      conversationId: "c1",
      reply: "403 No API-key",
      failed: true,
    });
  });
});

describe("resolveInProcessSubagentRef", () => {
  it("falls back to tool_result metadata when truncated body lost the footer", () => {
    const truncated =
      "Theme verified on desktop.\nline2\nline3\nline4\nline5";
    expect(parseInProcessSubagentResult(truncated)).toBeNull();
    expect(
      resolveInProcessSubagentRef(truncated, {
        subagent_name: "reviewer",
        subagent_session_id: "sid-meta",
        subagent_conversation_id: "cid-meta",
        delivery: "in-process",
      }),
    ).toEqual({
      name: "reviewer",
      sessionId: "sid-meta",
      conversationId: "cid-meta",
      reply: "",
      failed: false,
    });
  });

  it("prefers content parse over metadata", () => {
    const raw =
      "Subagent 'reviewer' (delivery: in-process, session_id: from-content, conversation_id: c1)\n\nok";
    expect(
      resolveInProcessSubagentRef(raw, {
        subagent_name: "other",
        subagent_session_id: "from-meta",
      }),
    ).toMatchObject({
      name: "reviewer",
      sessionId: "from-content",
      reply: "ok",
    });
  });
});

describe("subagentStatusLabel", () => {
  it("labels waiting_approval for U8", () => {
    expect(subagentStatusLabel("waiting_approval")).toBe("waiting approval");
  });
});

describe("selectActiveCapsule", () => {
  it("resolves the active capsule for Status panel binding", () => {
    useSubagentCapsuleStore.setState({ agents: {} });
    useSubagentCapsuleStore.getState().openCapsule(
      "agent-1",
      {
        name: "reviewer",
        childSessionId: "child-sid",
        summary: "ok",
        parentSessionId: "parent-sid",
        liveStatus: "idle",
      },
      { notify: false },
    );
    expect(selectActiveCapsule("agent-1")).toMatchObject({
      name: "reviewer",
      childSessionId: "child-sid",
      parentSessionId: "parent-sid",
    });
    useSubagentCapsuleStore.getState().setActive("agent-1", null);
    expect(selectActiveCapsule("agent-1")).toBeNull();
  });
});

describe("openCapsule activate option", () => {
  it("pins without switching the active view when activate is false", () => {
    useSubagentCapsuleStore.setState({ agents: {} });
    useSubagentCapsuleStore.getState().openCapsule(
      "agent-1",
      {
        name: "reviewer",
        childSessionId: "child-sid",
        summary: "ok",
        parentSessionId: "parent-sid",
        liveStatus: "idle",
      },
      { activate: false, notify: false },
    );
    expect(selectCapsulesForParent("agent-1", "parent-sid")).toHaveLength(1);
    expect(selectActiveCapsule("agent-1")).toBeNull();
  });

  it("remembers dismissals so hydration can skip re-pin", () => {
    useSubagentCapsuleStore.setState({ agents: {} });
    const store = useSubagentCapsuleStore.getState();
    store.openCapsule(
      "agent-1",
      {
        name: "reviewer",
        childSessionId: "child-sid",
        summary: "ok",
        parentSessionId: "parent-sid",
      },
      { notify: false },
    );
    store.closeCapsule("agent-1", "parent-sid", "reviewer", "child-sid");
    expect(selectCapsulesForParent("agent-1", "parent-sid")).toHaveLength(0);
    expect(
      isCapsuleDismissed("agent-1", "parent-sid", "reviewer", "child-sid"),
    ).toBe(true);
    // Re-open clears dismissal.
    store.openCapsule(
      "agent-1",
      {
        name: "reviewer",
        childSessionId: "child-sid",
        summary: "ok",
        parentSessionId: "parent-sid",
      },
      { activate: false, notify: false },
    );
    expect(
      isCapsuleDismissed("agent-1", "parent-sid", "reviewer", "child-sid"),
    ).toBe(false);
    expect(selectCapsulesForParent("agent-1", "parent-sid")).toHaveLength(1);
  });

  it("does not hide a NEW child that reuses a dismissed specialist name", () => {
    // Specialist names repeat inside one parent session: closing
    // explorer@child-1 must not suppress explorer@child-2, which is a
    // genuinely new child and must re-pin (and raise its own attention).
    useSubagentCapsuleStore.setState({ agents: {} });
    const store = useSubagentCapsuleStore.getState();
    store.openCapsule(
      "agent-1",
      {
        name: "explorer",
        childSessionId: "child-1",
        summary: "",
        parentSessionId: "parent-1",
        liveStatus: "idle",
      },
      { activate: false, notify: false },
    );
    store.closeCapsule("agent-1", "parent-1", "explorer", "child-1");

    // Hydration of the later child: the exact-dismissed child stays hidden,
    // the new one is not dismissed and pins again.
    expect(isCapsuleDismissed("agent-1", "parent-1", "explorer", "child-1")).toBe(
      true,
    );
    expect(isCapsuleDismissed("agent-1", "parent-1", "explorer", "child-2")).toBe(
      false,
    );
    store.openCapsule(
      "agent-1",
      {
        name: "explorer",
        childSessionId: "child-2",
        summary: "",
        parentSessionId: "parent-1",
        liveStatus: "waiting_approval",
      },
      { activate: false, notify: false },
    );
    const capsules = selectCapsulesForParent("agent-1", "parent-1");
    expect(capsules).toHaveLength(1);
    expect(capsules[0]).toMatchObject({
      name: "explorer",
      childSessionId: "child-2",
      liveStatus: "waiting_approval",
    });
    // Opening a different child must NOT clear the dismissal of child-1.
    expect(isCapsuleDismissed("agent-1", "parent-1", "explorer", "child-1")).toBe(
      true,
    );
  });

  it("keeps two same-name capsules as distinct instances", () => {
    useSubagentCapsuleStore.setState({ agents: {} });
    const store = useSubagentCapsuleStore.getState();
    store.openCapsule(
      "agent-1",
      {
        name: "reviewer",
        childSessionId: "sid-a",
        summary: "first",
        parentSessionId: "parent-1",
        liveStatus: "idle",
      },
      { activate: false, notify: false },
    );
    store.openCapsule(
      "agent-1",
      {
        name: "reviewer",
        childSessionId: "sid-b",
        summary: "second",
        parentSessionId: "parent-1",
        liveStatus: "idle",
      },
      { activate: false, notify: false },
    );
    const capsules = selectCapsulesForParent("agent-1", "parent-1");
    expect(capsules).toHaveLength(2);
    expect(capsules.map((c) => c.childSessionId).sort()).toEqual([
      "sid-a",
      "sid-b",
    ]);
    expect(subagentDisplayLabel("reviewer", "sid-a", capsules)).toBe(
      "reviewer-01",
    );
    expect(subagentDisplayLabel("reviewer", "sid-b", capsules)).toBe(
      "reviewer-02",
    );
  });

  it("cannot attribute a dismissal when the child id is unknown", () => {
    useSubagentCapsuleStore.setState({ agents: {} });
    const store = useSubagentCapsuleStore.getState();
    store.openCapsule(
      "agent-1",
      {
        name: "explorer",
        childSessionId: "child-1",
        summary: "",
        parentSessionId: "parent-1",
      },
      { activate: false, notify: false },
    );
    store.closeCapsule("agent-1", "parent-1", "explorer", "child-1");
    // An in-flight poll that has only a name so far must still run.
    expect(isCapsuleDismissed("agent-1", "parent-1", "explorer")).toBe(false);
  });

  it("posts ONE capsule/open for repeated identical opens", async () => {
    useSubagentCapsuleStore.setState({ agents: {} });
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValue({ ok: true } as unknown as Response);
    try {
      const store = useSubagentCapsuleStore.getState();
      const capsule = {
        name: "reviewer",
        childSessionId: "child-sid",
        summary: "ok",
        parentSessionId: "parent-sid",
      };
      store.openCapsule("agent-1", capsule, { activate: false });
      store.openCapsule("agent-1", capsule, { activate: false });
      const opens = fetchSpy.mock.calls.filter((c) =>
        String(c[0]).includes("/capsule/open"),
      );
      expect(opens).toHaveLength(1);
    } finally {
      fetchSpy.mockRestore();
    }
  });

  it("history hydration (notify: false) takes no Runtime pin", async () => {
    useSubagentCapsuleStore.setState({ agents: {} });
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValue({ ok: true } as unknown as Response);
    try {
      const store = useSubagentCapsuleStore.getState();
      store.openCapsule(
        "agent-1",
        {
          name: "explorer",
          childSessionId: "child-hist",
          summary: "",
          parentSessionId: "parent-sid",
        },
        { activate: false, notify: false },
      );
      expect(
        fetchSpy.mock.calls.filter((c) => String(c[0]).includes("/capsule/open")),
      ).toHaveLength(0);
      // The live path arriving later on the same capsule still pins once.
      store.openCapsule(
        "agent-1",
        {
          name: "explorer",
          childSessionId: "child-hist",
          summary: "",
          parentSessionId: "parent-sid",
          liveStatus: "running",
        },
        { activate: false },
      );
      expect(
        fetchSpy.mock.calls.filter((c) => String(c[0]).includes("/capsule/open")),
      ).toHaveLength(1);
      // Still `running`, so clearParent must NOT release the pin (D13: a view
      // action may not zero capsule_refs for an executing child).
      store.clearParent("agent-1", "parent-sid");
      expect(
        fetchSpy.mock.calls.filter((c) => String(c[0]).includes("/capsule/close")),
      ).toHaveLength(0);
      expect(selectCapsulesForParent("agent-1", "parent-sid")).toHaveLength(1);
      // Once the child settles, clearParent releases the pin it holds.
      store.patchCapsule("agent-1", "parent-sid", "explorer", "child-hist", {
        liveStatus: "idle",
      });
      store.clearParent("agent-1", "parent-sid");
      expect(
        fetchSpy.mock.calls.filter((c) => String(c[0]).includes("/capsule/close")),
      ).toHaveLength(1);
      expect(selectCapsulesForParent("agent-1", "parent-sid")).toHaveLength(0);
    } finally {
      fetchSpy.mockRestore();
    }
  });
});

describe("clearParent", () => {
  it("keeps a running capsule's pin and closes only the idle one", async () => {
    useSubagentCapsuleStore.setState({ agents: {} });
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValue({ ok: true } as unknown as Response);
    try {
      const store = useSubagentCapsuleStore.getState();
      store.openCapsule(
        "agent-1",
        {
          name: "explorer",
          childSessionId: "child-running",
          summary: "",
          parentSessionId: "parent-1",
          liveStatus: "running",
        },
        { activate: false },
      );
      store.openCapsule(
        "agent-1",
        {
          name: "reviewer",
          childSessionId: "child-idle",
          summary: "done",
          parentSessionId: "parent-1",
          liveStatus: "idle",
        },
        { activate: false },
      );
      expect(
        fetchSpy.mock.calls.filter((c) => String(c[0]).includes("/capsule/open")),
      ).toHaveLength(2);

      // Switching away from the parent session must not reap the specialist
      // that is still executing.
      store.clearParent("agent-1", "parent-1");
      const closes = fetchSpy.mock.calls.filter((c) =>
        String(c[0]).includes("/capsule/close"),
      );
      expect(closes).toHaveLength(1);
      expect(String(closes[0][0])).toContain("/subagents/reviewer/capsule/close");

      const kept = selectCapsulesForParent("agent-1", "parent-1");
      expect(kept.map((c) => c.name)).toEqual(["explorer"]);
      expect(kept[0].pinned).toBe(true);
      expect(kept[0].childSessionId).toBe("child-running");

      // Nothing left to release → the byParent identity is preserved.
      const before = useSubagentCapsuleStore.getState().agents["agent-1"].byParent;
      store.clearParent("agent-1", "parent-1");
      expect(useSubagentCapsuleStore.getState().agents["agent-1"].byParent).toBe(
        before,
      );
      expect(
        fetchSpy.mock.calls.filter((c) => String(c[0]).includes("/capsule/close")),
      ).toHaveLength(1);
    } finally {
      fetchSpy.mockRestore();
    }
  });

  it("treats waiting_approval as live", async () => {
    useSubagentCapsuleStore.setState({ agents: {} });
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValue({ ok: true } as unknown as Response);
    try {
      const store = useSubagentCapsuleStore.getState();
      store.openCapsule(
        "agent-1",
        {
          name: "explorer",
          childSessionId: "child-waiting",
          summary: "",
          parentSessionId: "parent-1",
          liveStatus: "waiting_approval",
        },
        { activate: false },
      );
      store.clearParent("agent-1", "parent-1");
      expect(
        fetchSpy.mock.calls.filter((c) => String(c[0]).includes("/capsule/close")),
      ).toHaveLength(0);
      expect(selectCapsulesForParent("agent-1", "parent-1")).toHaveLength(1);
    } finally {
      fetchSpy.mockRestore();
    }
  });
});

describe("parseCapsuleKey", () => {
  it("splits parent::name::childSessionId (parent may contain ::)", () => {
    expect(parseCapsuleKey("parent-1::explorer::sid-9")).toEqual({
      parentSessionId: "parent-1",
      name: "explorer",
      childSessionId: "sid-9",
    });
    expect(parseCapsuleKey("a::b::explorer::sid-9")).toEqual({
      parentSessionId: "a::b",
      name: "explorer",
      childSessionId: "sid-9",
    });
  });

  it("rejects malformed keys", () => {
    expect(parseCapsuleKey(null)).toBeNull();
    expect(parseCapsuleKey("")).toBeNull();
    expect(parseCapsuleKey("no-separator")).toBeNull();
    expect(parseCapsuleKey("parent-1::explorer")).toBeNull();
    expect(parseCapsuleKey("::explorer::sid")).toBeNull();
    expect(parseCapsuleKey("parent-1::")).toBeNull();
  });
});

describe("discoverCapsulesFromMessages multi-instance", () => {
  it("keeps every child session under the same specialist name", () => {
    const capsules = discoverCapsulesFromMessages("parent-1", [
      {
        type: "tool_call",
        toolName: "subagent_send",
        toolCallId: "c1",
        content: JSON.stringify({ target: "reviewer", action: "r1" }),
      },
      {
        type: "tool_result",
        toolCallId: "c1",
        toolStatus: "success",
        content:
          "Subagent 'reviewer' (delivery: in-process, session_id: sid-1)\n\none",
      },
      {
        type: "tool_call",
        toolName: "subagent_send",
        toolCallId: "c2",
        content: JSON.stringify({ target: "reviewer", action: "r2" }),
      },
      {
        type: "tool_result",
        toolCallId: "c2",
        toolStatus: "error",
        content:
          "subagent 'reviewer' failed (session_id: sid-2): timeout",
      },
    ]);
    expect(capsules).toHaveLength(2);
    expect(capsules.map((c) => c.childSessionId).sort()).toEqual([
      "sid-1",
      "sid-2",
    ]);
    expect(capsules.find((c) => c.childSessionId === "sid-2")?.liveStatus).toBe(
      "failed",
    );
  });
});

describe("shouldStopInFlightPoll", () => {
  it("stops on a failed request, a full answer or an empty answer with no running parent", () => {
    expect(
      shouldStopInFlightPoll({ attempts: 1, ok: false, rowCount: 0, phase: "idle" }),
    ).toBe(true);
    expect(
      shouldStopInFlightPoll({ attempts: 1, ok: true, rowCount: 0, phase: "idle" }),
    ).toBe(true);
    // Empty but the parent is still executing the tool — keep looking.
    expect(
      shouldStopInFlightPoll({
        attempts: 1,
        ok: true,
        rowCount: 0,
        phase: "tool_executing",
      }),
    ).toBe(false);
    expect(
      shouldStopInFlightPoll({ attempts: 1, ok: true, rowCount: 1, phase: "idle" }),
    ).toBe(false);
    // Backstop for a dangling intent_send tool_call.
    expect(
      shouldStopInFlightPoll({
        attempts: IN_FLIGHT_POLL_MAX_ATTEMPTS,
        ok: true,
        rowCount: 1,
        phase: "tool_executing",
      }),
    ).toBe(true);
  });
});

describe("discoverCapsulesFromMessages", () => {
  it("builds parent-scoped capsules from resolved subagent tool pairs", () => {
    const capsules = discoverCapsulesFromMessages("parent-1", [
      {
        type: "tool_call",
        toolName: "subagent_send",
        toolCallId: "c1",
        content: JSON.stringify({ target: "reviewer", action: "review" }),
      },
      {
        type: "tool_result",
        toolCallId: "c1",
        toolStatus: "success",
        content:
          "Subagent 'reviewer' (delivery: in-process, session_id: sid-9)\n\nlooks good",
      },
      {
        type: "tool_call",
        toolName: "intent_send",
        toolCallId: "c2",
        content: JSON.stringify({ target: "other-agent", action: "ping" }),
      },
    ]);
    expect(capsules).toEqual([
      {
        name: "reviewer",
        childSessionId: "sid-9",
        summary: "looks good",
        parentSessionId: "parent-1",
        liveStatus: "idle",
      },
    ]);
  });

  it("rebuilds capsules from history explore_stub facts", () => {
    const capsules = discoverCapsulesFromMessages("parent-1", [
      {
        id: "stub-1",
        type: "explore_stub",
        exploreStub: {
          start: 1,
          end: 10,
          tools: ["subagent_send", "file_read"],
          facts: [
            {
              subagent_name: "reviewer",
              subagent_session_id: "sid-hist",
              delivery: "in-process",
            },
          ],
        },
      },
    ]);
    expect(capsules).toEqual([
      {
        name: "reviewer",
        childSessionId: "sid-hist",
        summary: "",
        parentSessionId: "parent-1",
        liveStatus: "idle",
      },
    ]);
  });
});
