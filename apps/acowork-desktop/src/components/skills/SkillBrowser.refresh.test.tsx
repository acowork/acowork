// @vitest-environment jsdom
/**
 * SkillBrowser — the live-refresh half of ADR-124 §6.
 *
 * Why this file exists: a skill installed by `self_evolve` is written by the
 * agent, inside the Runtime process. The panel has no way to notice it on its
 * own, and "reopen the panel" is not an answer for a tool whose entire point is
 * taking effect immediately. The Runtime therefore re-publishes its retained
 * config snapshot, chatStore turns that into `acowork:refresh-agent-config`,
 * and this component re-reads `/skills` — the same route ToolsCards and
 * AgentSetupTab already take.
 *
 * The contract here is the routing of the announcement:
 *   1. a change for THIS agent re-reads the list;
 *   2. a change for another agent does not (one agent's install must not
 *      re-read another's panel).
 *
 * The third case — a skill that disappears while its detail page is open —
 * belongs to `fetchSkills`, which lands the list and the selection in one
 * write; see `stores/skillStore.test.ts`. Asserting it here would re-test the
 * store through a DOM and keep the component looking like a second owner.
 */
import { act, render } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { SkillBrowser } from "./SkillBrowser";
import type { SkillListEntry } from "../../lib/types";

const AGENT = "agent-uuid";

const packageSkill: SkillListEntry = {
  name: "pdf-tools",
  description: "Shipped with the package",
  version: "1.0.0",
  author: "acowork",
  triggers: [],
  tool_deps: [],
  origin: "package",
};

const fetchSkills = vi.fn();

function store() {
  return {
    skills: [packageSkill],
    total: 1,
    selectedSkillName: null as string | null,
    selectedSkillDetail: null,
    loading: false,
    error: null,
    fetchSkills,
    selectSkill: vi.fn(),
    importSkill: vi.fn(),
    clearSkills: vi.fn(),
  };
}

vi.mock("../../stores/skillStore", () => ({
  useSkillStore: Object.assign(() => store(), { getState: () => store() }),
}));

vi.mock("../../stores/agentStore", () => ({
  useAgentStore: () => ({ selectedAgentId: AGENT }),
}));

vi.mock("../common/ToastProvider", () => ({
  useToast: () => ({ addToast: vi.fn() }),
}));

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

function announceChange(agentId: string) {
  act(() => {
    window.dispatchEvent(new CustomEvent("acowork:refresh-agent-config", { detail: { agentId } }));
  });
}

beforeEach(() => {
  fetchSkills.mockClear();
});

describe("SkillBrowser — live refresh after a self_evolve write", () => {
  it("re-reads the skill list when this agent's config changed", () => {
    render(<SkillBrowser />);
    expect(fetchSkills).toHaveBeenCalledTimes(1); // the mount read

    announceChange(AGENT);
    expect(fetchSkills).toHaveBeenCalledTimes(2);
    expect(fetchSkills).toHaveBeenLastCalledWith(AGENT);
  });

  it("ignores a change announced for a different agent", () => {
    render(<SkillBrowser />);
    expect(fetchSkills).toHaveBeenCalledTimes(1);

    announceChange("some-other-agent");
    expect(fetchSkills).toHaveBeenCalledTimes(1);
  });
});