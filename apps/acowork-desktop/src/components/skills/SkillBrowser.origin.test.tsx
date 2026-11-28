// @vitest-environment jsdom
/**
 * SkillBrowser — the row-level proof of ADR-124 §6 ("面板必须能看到装了什么").
 *
 * The store holds the backend response (`GET /agents/{id}/skills`) passed
 * through verbatim, so this test feeds the exact shape S2 returns — including
 * `origin` — and asserts what a reader actually sees in the list:
 *   1. a skill that came with the .bot is marked 包内;
 *   2. a skill the agent installed into its own layer is marked 自装;
 *   3. a Runtime that predates the field marks nothing (no guessed badge).
 *
 * Everything below the store is real: the badge, the row layout, the i18n key
 * resolution (mocked to key paths, so the words stay in the locale files).
 */
import { render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { SkillBrowser } from "./SkillBrowser";
import type { SkillListEntry } from "../../lib/types";

const skills: SkillListEntry[] = [
  {
    name: "pdf-tools",
    description: "Shipped with the package",
    version: "1.0.0",
    author: "acowork",
    triggers: [],
    tool_deps: [],
    origin: "package",
  },
  {
    name: "docling-helper",
    description: "Installed by the agent",
    version: null,
    author: "agent",
    triggers: ["docling"],
    tool_deps: [],
    origin: "instance",
  },
  {
    // An older Runtime: the two-layer merge predates this field.
    name: "legacy-skill",
    description: "No origin reported",
    version: null,
    author: null,
    triggers: [],
    tool_deps: [],
  },
];

vi.mock("../../stores/skillStore", () => ({
  useSkillStore: () => ({
    skills,
    total: skills.length,
    selectedSkillName: null,
    selectedSkillDetail: null,
    loading: false,
    error: null,
    fetchSkills: vi.fn(),
    selectSkill: vi.fn(),
    importSkill: vi.fn(),
    clearSkills: vi.fn(),
  }),
}));

vi.mock("../../stores/agentStore", () => ({
  useAgentStore: () => ({ selectedAgentId: "agent-uuid" }),
}));

vi.mock("../common/ToastProvider", () => ({
  useToast: () => ({ addToast: vi.fn() }),
}));

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

/** The row button of the skill named `name`. */
function row(name: string): HTMLElement {
  const cell = screen.getByText(name);
  const button = cell.closest("button");
  if (!button) throw new Error(`no row button for ${name}`);
  return button;
}

describe("SkillBrowser — skill origin marks", () => {
  it("marks a package skill as bundled", () => {
    render(<SkillBrowser />);
    expect(within(row("pdf-tools")).getByText("skillsPanel.originPackage")).toBeDefined();
  });

  it("marks an agent-installed skill as self-installed", () => {
    render(<SkillBrowser />);
    expect(within(row("docling-helper")).getByText("skillsPanel.originInstance")).toBeDefined();
  });

  it("leaves a skill without an origin unmarked", () => {
    render(<SkillBrowser />);
    expect(within(row("legacy-skill")).queryByText("skillsPanel.originPackage")).toBeNull();
    expect(within(row("legacy-skill")).queryByText("skillsPanel.originInstance")).toBeNull();
  });
});