/**
 * The two surfaces that draw a shell icon share one decision (ADR-130 §7.2).
 *
 * What is pinned here is the *shape* of the answer, not the words: which
 * verdicts get an icon, which get an enabled one, and — the two that are easy
 * to get wrong — that "no verdict at all" is silence rather than a dead icon,
 * and that `denied` stays invisible instead of advertising a restriction the
 * caller may not be entitled to see.
 */
import { describe, expect, it } from "vitest";
import { shellAccessLabelKey, shellIconState } from "./shellAccess";
import type { ShellAccess } from "./types";

const ALL: ShellAccess[] = ["granted", "denied", "node_offline", "node_unsupported", "gateway_disabled"];

describe("shellIconState", () => {
  it("offers a working icon only for a granted verdict", () => {
    expect(shellIconState("granted")).toEqual({ visible: true, enabled: true });
  });

  it("shows the reachability verdicts disabled, so the tooltip can explain", () => {
    for (const access of ["node_offline", "node_unsupported", "gateway_disabled"] as ShellAccess[]) {
      expect(shellIconState(access)).toEqual({ visible: true, enabled: false });
    }
  });

  it("renders nothing for denied", () => {
    expect(shellIconState("denied")).toEqual({ visible: false, enabled: false });
  });

  it("renders nothing when the Gateway predates the feature", () => {
    // `undefined` means "no answer", never "denied" — a dead icon on every node
    // of an older Gateway would be a lie about the machine.
    expect(shellIconState(undefined)).toEqual({ visible: false, enabled: false });
  });

  it("never leaves a visible-but-enabled icon unexplained", () => {
    for (const access of ALL) {
      const state = shellIconState(access);
      if (state.visible && state.enabled) expect(access).toBe("granted");
    }
  });
});

describe("shellAccessLabelKey", () => {
  it("gives each state its own sentences — one generic word sends the user to the wrong fix", () => {
    const keys = ALL.map((access) => shellAccessLabelKey(access));
    expect(new Set(keys).size).toBe(ALL.length);
  });

  it("keeps a distinct word for a verdict it does not recognise", () => {
    expect(shellAccessLabelKey(undefined)).toBe("agentList.nodeShellUnavailable");
    expect(shellAccessLabelKey("something-new" as ShellAccess)).toBe("agentList.nodeShellUnavailable");
  });
});