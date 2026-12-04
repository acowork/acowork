// The send gate both composers share: one spill at a time, and the confirmation
// the human sees. The rule and the write are covered by their own suites
// (`composerTextSpill.test.ts`, `composerSpillSend.test.ts`); this one pins the
// hook's own contribution — the gate and the notify.
import { describe, expect, it, vi, beforeEach } from "vitest";
import { renderHook } from "@testing-library/react";
import type { ComposerSpillOutcome } from "../../lib/composerSpillSend";
import type { AddToChatTarget } from "../../lib/addToChat";

const spillComposerTextIfOversize = vi.fn();
const composerSpillWorkspaceId = vi.fn();

vi.mock("../../lib/composerSpillSend", () => ({
  spillComposerTextIfOversize: (...a: unknown[]) => spillComposerTextIfOversize(...a),
  composerSpillWorkspaceId: (...a: unknown[]) => composerSpillWorkspaceId(...a),
}));

import { useComposerSpill } from "./useComposerSpill";

const CHAT_TARGET: AddToChatTarget = { surface: "chat", chatSessionId: "chat-1" };

function outcome(over: Partial<ComposerSpillOutcome> = {}): ComposerSpillOutcome {
  return { text: "pointer", relPath: ".tmp/a.md", bytes: 2048, toast: "saved", ...over };
}

beforeEach(() => {
  spillComposerTextIfOversize.mockReset();
  composerSpillWorkspaceId.mockReset();
  composerSpillWorkspaceId.mockReturnValue("ws-1");
});

describe("useComposerSpill", () => {
  it("spills through the middleware with this agent, workspace and target", async () => {
    spillComposerTextIfOversize.mockResolvedValue(outcome());
    const notify = vi.fn();
    const { result } = renderHook(() => useComposerSpill("agent-1", notify));

    const got = await result.current("words", CHAT_TARGET, "ws-draft");

    expect(composerSpillWorkspaceId).toHaveBeenCalledWith("agent-1", "ws-draft");
    expect(spillComposerTextIfOversize).toHaveBeenCalledWith({
      agentId: "agent-1",
      workspaceId: "ws-1",
      target: CHAT_TARGET,
      text: "words",
    });
    expect(got).toEqual(outcome());
    // The surface is told once, with the middleware's own wording.
    expect(notify).toHaveBeenCalledTimes(1);
    expect(notify).toHaveBeenCalledWith("saved");
  });

  it("passes no draft workspace when the caller has none — the execution surface", async () => {
    spillComposerTextIfOversize.mockResolvedValue(outcome({ relPath: null, toast: null }));
    const { result } = renderHook(() => useComposerSpill("agent-1", vi.fn()));

    await result.current("words", null);

    expect(composerSpillWorkspaceId).toHaveBeenCalledWith("agent-1", null);
  });

  it("says nothing when nothing was spilled", async () => {
    spillComposerTextIfOversize.mockResolvedValue(
      outcome({ text: "words", relPath: null, bytes: 0, toast: null }),
    );
    const notify = vi.fn();
    const { result } = renderHook(() => useComposerSpill("agent-1", notify));

    const got = await result.current("words", CHAT_TARGET);

    expect(got?.text).toBe("words");
    expect(notify).not.toHaveBeenCalled();
  });

  it("answers null to a second send while the first spill is still writing", async () => {
    // The window the gate exists for: the first Enter's write has not landed,
    // the composer is already empty, and the second Enter would otherwise send
    // the same turn again.
    let land: (o: ComposerSpillOutcome) => void = () => {};
    spillComposerTextIfOversize.mockReturnValue(
      new Promise<ComposerSpillOutcome>((res) => {
        land = res;
      }),
    );
    const { result } = renderHook(() => useComposerSpill("agent-1", vi.fn()));

    const first = result.current("words", CHAT_TARGET);
    const second = await result.current("words", CHAT_TARGET);

    expect(second).toBeNull();
    expect(spillComposerTextIfOversize).toHaveBeenCalledTimes(1);
    land(outcome());
    await expect(first).resolves.toEqual(outcome());
  });

  it("opens the gate again once the spill has settled", async () => {
    spillComposerTextIfOversize.mockResolvedValue(outcome());
    const notify = vi.fn();
    const { result } = renderHook(() => useComposerSpill("agent-1", notify));

    await result.current("first", CHAT_TARGET);
    const second = await result.current("second", CHAT_TARGET);

    expect(second).toEqual(outcome());
    expect(spillComposerTextIfOversize).toHaveBeenCalledTimes(2);
    expect(notify).toHaveBeenCalledTimes(2);
  });
});