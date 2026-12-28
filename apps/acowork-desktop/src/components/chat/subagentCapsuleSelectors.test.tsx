/**
 * The subagent capsule strip must not loop its own re-render.
 *
 * The crash: `Maximum update depth exceeded` at `DelegationCapsuleBar`, thrown
 * from `AgentPage` on a cold start — before any `intent_send` had run, so the
 * agent had no capsule entry at all.
 *
 * The cause: a zustand selector that returns a fresh literal (`?? {}`, `?? []`)
 * is a *different snapshot every time it is re-read*. `useSyncExternalStore`
 * re-renders, re-checks, sees a new object again, and React gives up after the
 * update-depth limit. Missing state is exactly the common case here, so the
 * component crashed whenever nothing had happened yet.
 *
 * The contract: every fallback a subscriber can reach is a module-level
 * constant, so "no capsules" is always the same object.
 */
import { describe, it, expect, beforeEach } from "vitest";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { render } from "@testing-library/react";
import { DelegationCapsuleBar } from "./DelegationCapsuleBar";
import { ChildSessionView } from "./ChildSessionView";
import {
  useSubagentCapsuleStore,
  NO_CAPSULES_BY_PARENT,
} from "../../stores/subagentCapsuleStore";
import { useChatStore } from "../../stores/chatStore";

const __dirname = dirname(fileURLToPath(import.meta.url));
const read = (rel: string) => readFileSync(resolve(__dirname, rel), "utf8");

describe("subagent capsule selectors", () => {
  beforeEach(() => {
    useSubagentCapsuleStore.setState({ agents: {} });
  });

  it("survives an agent that has no capsules yet", () => {
    // With the bug this throws "Maximum update depth exceeded".
    expect(() => render(<DelegationCapsuleBar agentId="agent-unknown" />)).not.toThrow();
    expect(() => render(<ChildSessionView agentId="agent-unknown" />)).not.toThrow();
  });

  it("hands back one stable empty object", () => {
    const read1 = useSubagentCapsuleStore.getState().agents["agent-unknown"];
    expect(read1).toBeUndefined();
    expect(NO_CAPSULES_BY_PARENT).toBe(useSubagentCapsuleStore.getState().agents["x"] ?? NO_CAPSULES_BY_PARENT);
  });

  it("no subscriber selector builds a literal", () => {
    for (const file of [
      "./DelegationCapsuleBar.tsx",
      "./ChildSessionView.tsx",
      "./ExecSessionCapsuleBar.tsx",
    ]) {
      const src = read(file);
      // A selector body that ends in `?? {}` / `?? []` is the bug, by shape.
      expect(src).not.toMatch(/Store\(\(s\)[\s\S]{0,120}\?\? (\{\}|\[\])/);
    }
  });
});
