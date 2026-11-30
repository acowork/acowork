//! Unit tests for the selection/list reconcile in `skillStore.fetchSkills`.
//!
//! Why here and not in `SkillBrowser`: "the open detail page must not outlive
//! its row" is a statement about store state, not about rendering. It used to
//! be enforced by a `useEffect` in the component that fired one render after
//! the list landed — a window in which the selection named a skill the list no
//! longer had, and a second source of truth for what a selection is. The
//! landing write owns it now, so the test drives `fetchSkills` and reads state.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { useSkillStore } from "./skillStore";
import type { SkillListEntry } from "../lib/types";

const AGENT = "agent-uuid";

function skill(name: string, origin: "package" | "instance"): SkillListEntry {
  return {
    name,
    description: `${name} description`,
    version: "1.0.0",
    author: "acowork",
    triggers: [],
    tool_deps: [],
    origin,
  };
}

/** The list the next `fetchSkills` will observe. */
let served: SkillListEntry[] = [];

function stubListResponse() {
  vi.stubGlobal(
    "fetch",
    vi.fn(() =>
      Promise.resolve({
        ok: true,
        status: 200,
        json: () => Promise.resolve({ skills: served, total: served.length }),
      }),
    ),
  );
}

beforeEach(() => {
  served = [];
  vi.restoreAllMocks();
  useSkillStore.setState({
    skills: [],
    total: 0,
    selectedSkillName: null,
    selectedSkillDetail: null,
    executionHistory: null,
    activeSkill: null,
    loading: false,
    error: null,
  });
});

describe("skillStore.fetchSkills — selection reconcile", () => {
  it("closes the detail page when the open skill is gone from the list", async () => {
    // Reader had `pdf-tools` open; `self_evolve uninstall_skill` landed inside
    // the Runtime and the next read no longer carries it.
    useSkillStore.setState({
      selectedSkillName: "pdf-tools",
      selectedSkillDetail: { name: "pdf-tools" } as never,
      executionHistory: { executions: [] } as never,
    });
    served = [skill("web-search", "package")];
    stubListResponse();

    await useSkillStore.getState().fetchSkills(AGENT);

    const state = useSkillStore.getState();
    expect(state.selectedSkillName).toBeNull();
    expect(state.selectedSkillDetail).toBeNull();
    expect(state.executionHistory).toBeNull();
    expect(state.skills.map((s) => s.name)).toEqual(["web-search"]);
  });

  it("keeps the open skill when the refreshed list still has it", async () => {
    const detail = { name: "pdf-tools", instructions: "…" };
    useSkillStore.setState({
      selectedSkillName: "pdf-tools",
      selectedSkillDetail: detail as never,
    });
    served = [skill("pdf-tools", "package"), skill("web-search", "instance")];
    stubListResponse();

    await useSkillStore.getState().fetchSkills(AGENT);

    const state = useSkillStore.getState();
    expect(state.selectedSkillName).toBe("pdf-tools");
    expect(state.selectedSkillDetail).toBe(detail);
    expect(state.skills).toHaveLength(2);
  });

  it("keeps the origin the backend reported, without inferring one", async () => {
    served = [skill("pdf-tools", "package"), skill("mine", "instance")];
    stubListResponse();

    await useSkillStore.getState().fetchSkills(AGENT);

    expect(useSkillStore.getState().skills.map((s) => s.origin)).toEqual([
      "package",
      "instance",
    ]);
  });

  it("a failed read leaves the current selection alone", async () => {
    // The list is unknown after an error, so "the skill is gone" cannot be
    // concluded — closing the page would be a guess.
    useSkillStore.setState({ selectedSkillName: "pdf-tools" });
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.resolve({ ok: false, status: 500, json: () => Promise.resolve({}) })),
    );

    await useSkillStore.getState().fetchSkills(AGENT);

    expect(useSkillStore.getState().selectedSkillName).toBe("pdf-tools");
    expect(useSkillStore.getState().error).toContain("500");
  });
});