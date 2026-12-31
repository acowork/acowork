/**
 * ADR-135 §9.10 R2 #7: the second hop of the reference entry reads the bot's
 * OWN session (the execute side) — not a subagent one. The URL is the contract.
 * Chat surface: many execute sessions = many capsules; active toggles foreground.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { fetchAgentSessionMessages, useSubagentCapsuleStore } from "./subagentCapsuleStore";

describe("fetchAgentSessionMessages", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("reads the agent's own session, read-only", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue({ ok: true, json: async () => ({ messages: [{ seq: 1 }] }) });
    vi.stubGlobal("fetch", fetchMock);

    const page = await fetchAgentSessionMessages("a1", "s1");

    const url = String(fetchMock.mock.calls[0][0]);
    expect(url).toContain("/api/agents/a1/sessions/s1/messages");
    expect(url).not.toContain("/subagents/");
    expect(url).toContain("tail=true");
    expect(url).not.toContain("from_tail=");
    expect(page).toEqual({
      messages: [{ seq: 1 }],
      readonly: true,
      offset: 0,
      total: 1,
    });
  });

  it("pages older entries with an explicit offset", async () => {
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      json: async () => ({ messages: [{ seq: 0 }], offset: 0, total: 120 }),
    });
    vi.stubGlobal("fetch", fetchMock);

    await fetchAgentSessionMessages("a1", "s1", {
      offset: 0,
      limit: 20,
      fromTail: false,
    });

    const url = String(fetchMock.mock.calls[0][0]);
    expect(url).toContain("offset=0");
    expect(url).toContain("limit=20");
    expect(url).toContain("tail=false");
  });

  it("returns null when the read is refused", async () => {
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue({ ok: false }));
    expect(await fetchAgentSessionMessages("a1", "s1")).toBeNull();
  });
});

describe("openAgentSession capsules", () => {
  afterEach(() => {
    useSubagentCapsuleStore.setState({ agents: {} });
  });

  it("keeps one capsule per session and foregrounds the opened one", () => {
    const store = useSubagentCapsuleStore.getState();
    store.openAgentSession("a1", "exec-1", { label: "first" });
    store.openAgentSession("a1", "exec-2", { label: "second" });
    const agent = useSubagentCapsuleStore.getState().agents.a1!;
    expect(agent.agentSessions.map((c) => c.sessionId)).toEqual(["exec-1", "exec-2"]);
    expect(agent.activeAgentSessionId).toBe("exec-2");

    store.openAgentSession("a1", "exec-1");
    const again = useSubagentCapsuleStore.getState().agents.a1!;
    expect(again.agentSessions).toHaveLength(2);
    expect(again.activeAgentSessionId).toBe("exec-1");
    expect(again.agentSessions[0]?.label).toBe("first");
  });

  it("toggle-off returns to the chat list without dropping the capsule", () => {
    const store = useSubagentCapsuleStore.getState();
    store.openAgentSession("a1", "exec-1");
    store.setActiveAgentSession("a1", null);
    const agent = useSubagentCapsuleStore.getState().agents.a1!;
    expect(agent.activeAgentSessionId).toBeNull();
    expect(agent.agentSessions).toHaveLength(1);
  });

  it("X removes one capsule; clearing the active one returns to chat", () => {
    const store = useSubagentCapsuleStore.getState();
    store.openAgentSession("a1", "exec-1");
    store.openAgentSession("a1", "exec-2");
    store.closeAgentSession("a1", "exec-2");
    const agent = useSubagentCapsuleStore.getState().agents.a1!;
    expect(agent.agentSessions.map((c) => c.sessionId)).toEqual(["exec-1"]);
    expect(agent.activeAgentSessionId).toBeNull();
  });

  it("keeps one foreground across buckets — a group chat's members", () => {
    const store = useSubagentCapsuleStore.getState();
    store.openAgentSession("a1", "exec-1");
    store.openAgentSession("a2", "exec-2");
    expect(useSubagentCapsuleStore.getState().agents.a1?.activeAgentSessionId).toBeNull();
    expect(useSubagentCapsuleStore.getState().agents.a2?.activeAgentSessionId).toBe("exec-2");

    // Foregrounding a1's capsule steps a2's back; both capsules stay listed.
    store.setActiveAgentSession("a1", "exec-1");
    const agents = useSubagentCapsuleStore.getState().agents;
    expect(agents.a1?.activeAgentSessionId).toBe("exec-1");
    expect(agents.a2?.activeAgentSessionId).toBeNull();
    expect(agents.a2?.agentSessions).toHaveLength(1);

    // Back to chat clears only the bucket it was asked about.
    store.setActiveAgentSession("a1", null);
    expect(useSubagentCapsuleStore.getState().agents.a1?.activeAgentSessionId).toBeNull();
  });

  it("close without a session id clears the whole row", () => {
    const store = useSubagentCapsuleStore.getState();
    store.openAgentSession("a1", "exec-1");
    store.openAgentSession("a1", "exec-2");
    store.closeAgentSession("a1");
    const agent = useSubagentCapsuleStore.getState().agents.a1!;
    expect(agent.agentSessions).toEqual([]);
    expect(agent.activeAgentSessionId).toBeNull();
  });
});
