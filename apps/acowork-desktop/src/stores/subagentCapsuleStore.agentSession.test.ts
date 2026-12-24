/**
 * ADR-135 §9.10 R2 #7: the second hop of the reference entry reads the bot's
 * OWN session (the execute side) — not a subagent one. The URL is the contract.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { fetchAgentSessionMessages } from "./subagentCapsuleStore";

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
    expect(page).toEqual({ messages: [{ seq: 1 }], readonly: true });
  });

  it("returns null when the read is refused", async () => {
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue({ ok: false }));
    expect(await fetchAgentSessionMessages("a1", "s1")).toBeNull();
  });
});
