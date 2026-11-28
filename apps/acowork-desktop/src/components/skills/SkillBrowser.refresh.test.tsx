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
 * The three assertions below are the contract:
 *   1. a change for THIS agent re-reads the list;
 *   2. a change for another agent does not (one agent's install must not
 *      re-read another's panel);
 *   3. a skill that disappears while its detail page is open falls back to the
 *      list instead of showing a page for something that no longer exists.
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
const deselectSkill = vi.fn();

/** The component reads the store once per render, so the mock has to be able
 *  to return a different state for the uninstall case. */
let storeState: Record<string, unknown>;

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
    deselectSkill,
    ...storeState,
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
  storeState = {};
  fetchSkills.mockClear();
  deselectSkill.mockClear();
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

  it("leaves the detail page when the skill it showed is gone", () => {
    // An `uninstall_skill` landed while the reader had the page open: the
    // refreshed list no longer carries the name. Dropping back to the list is
    // the only honest answer — the page would describe a deleted skill.
    storeState = {
      selectedSkillName: "deleted-skill",
      selectedSkillDetail: {
        name: "deleted-skill",
        description: "Removed by the agent",
        version: null,
        author: "agent",
        triggers: [],
        tool_deps: [],
        instructions: "gone",
        origin: "instance",
      },
    };
    render(<SkillBrowser />);
    expect(deselectSkill).toHaveBeenCalled();
  });
});