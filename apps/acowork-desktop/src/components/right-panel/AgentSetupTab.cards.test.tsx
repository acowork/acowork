//! Setup-panel section composition (the Tools / Debug panel merge).
//!
//! The Setup panel absorbed three sections from the two panels that no longer
//! exist as rail entries:
//!
//!   - "Prompts & Skills" — was the top card of the Debug tab
//!   - "Builtin Tools" / "MCP Servers" — were the whole of the Tools tab
//!
//! Clean-style sections are flat SettingsSection headings (no ExpandableRow
//! collapse). This suite pins ORDER and that the migrated sections mount.

import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import i18n from "../../i18n";
import { useAgentStore, type AgentStorage } from "../../stores/agentStore";
import type { AgentInfo, McpRecommendationView } from "../../lib/types";
import { AgentSetupTab } from "./AgentSetupTab";
import { AGENT_SETUP_CARDS } from "./agentSetupCards";

const SECTION_COUNT = AGENT_SETUP_CARDS.length;

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => ({})) }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn(async () => null) }));
vi.mock("../../lib/gateway-api", () => ({ fetchProviders: vi.fn(async () => []) }));
vi.mock("../../lib/avatar", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../lib/avatar")>()),
  fetchAvatarAssets: vi.fn(async () => ({ assets: [] })),
  fetchAvatarConfig: vi.fn(async () => null),
  updateAvatarConfig: vi.fn(async () => ({})),
  deleteAvatarFile: vi.fn(async () => ({})),
}));

const AGENT = "agent-1";

let builtinToolNames: string[] = ["load_skill"];
let recommendedRows: McpRecommendationView[] = [];

function recommended(state: McpRecommendationView["state"]): McpRecommendationView {
  return {
    key: "brave-search",
    source: "preset",
    preset: "brave-search",
    tools: ["brave_web_search"],
    required_secrets: [],
    required: false,
    why: "web research",
    state,
  };
}

function meta(over: Partial<AgentInfo> = {}): AgentInfo {
  return {
    instance_id: "inst-1",
    agent_id: AGENT,
    name: "Tester",
    version: "1.0.0",
    alive: true,
    ...over,
  } as AgentInfo;
}

function seedAgent(profile: Record<string, unknown> = {}) {
  useAgentStore.setState({
    agents: {
      [AGENT]: { meta: meta(), profile, sessions: [] },
    } as unknown as Record<string, AgentStorage>,
    selectedAgentId: AGENT,
  });
}

function stubFetch() {
  vi.stubGlobal(
    "fetch",
    vi.fn((url: string) => {
      const json = (body: unknown) =>
        Promise.resolve({ ok: true, status: 200, json: () => Promise.resolve(body) });
      if (url.endsWith("/mcp-tools")) return json({ servers: {} });
      if (url.endsWith("/tools")) {
        return json({
          tools: builtinToolNames.map((name) => ({ name, enabled: true })),
          mcp_servers: [],
          mcp_servers_defs: [],
          recommended: recommendedRows,
        });
      }
      if (url.endsWith("/config")) return json({});
      return Promise.resolve({ ok: false, status: 404, json: () => Promise.resolve({}) });
    }),
  );
}

function recommendationHeader(): HTMLElement {
  return screen.getByRole("button", {
    name: i18n.t("agentSetup.mcpRecommended", { count: recommendedRows.length }),
  });
}

/** Level-1 SettingsSection titles, top to bottom. */
function sectionTitles(): string[] {
  return screen.getAllByRole("heading", { level: 3 }).map((el) => el.textContent ?? "");
}

/** Open a collapsed Setup section (the title row carries the chevron). */
function expandSection(title: string | RegExp) {
  const btn = screen.getByRole("button", { name: title });
  if (btn.getAttribute("aria-expanded") === "false") fireEvent.click(btn);
  return btn;
}

describe("AgentSetupTab card composition", () => {
  beforeEach(() => {
    builtinToolNames = ["load_skill"];
    recommendedRows = [];
    seedAgent();
    stubFetch();
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    vi.clearAllMocks();
  });

  it("renders every registered section in registry order, migrated ones last", async () => {
    render(<AgentSetupTab />);

    await waitFor(() => expect(sectionTitles().length).toBeGreaterThanOrEqual(SECTION_COUNT));

    expect(sectionTitles().slice(0, SECTION_COUNT)).toEqual([
      i18n.t("agentSetup.sectionAgentInfo"),
      i18n.t("agentSetup.sectionPermissions"),
      i18n.t("agentSetup.sectionSessionParams"),
      i18n.t("agentSetup.sectionModelParams"),
      i18n.t("agentSetup.sectionChatRouter"),
      i18n.t("debugFiles.title"),
      i18n.t("agentSetup.builtinTools", { count: 1 }),
      i18n.t("agentSetup.mcpServers", { count: 0 }),
    ]);
  });

  it("lists every builtin tool without an inner scroll cap", async () => {
    builtinToolNames = Array.from({ length: 12 }, (_, i) => `tool_${i + 1}`);
    render(<AgentSetupTab />);

    expandSection(/Builtin Tools/);
    await waitFor(() => expect(screen.getByLabelText("tool_12")).toBeTruthy());
    for (const name of builtinToolNames) expect(screen.getByLabelText(name)).toBeTruthy();

    const tool = screen.getByLabelText("tool_1");
    const panelViewport = tool.closest(".overlay-scrollbar-viewport");
    expect(panelViewport).toBeTruthy();
  });

  it("does not paint the recommendation card before its list has loaded", async () => {
    recommendedRows = [recommended("active")];
    render(<AgentSetupTab />);

    expandSection(i18n.t("agentSetup.mcpServers", { count: 0 }));
    expect(() => recommendationHeader()).toThrow();

    await waitFor(() => expect(recommendationHeader().getAttribute("aria-expanded")).toBe("false"));
  });

  it("keeps the recommendation card collapsed and dots the header when a suggestion is unhandled", async () => {
    recommendedRows = [recommended("installed_inactive")];
    render(<AgentSetupTab />);

    expandSection(i18n.t("agentSetup.mcpServers", { count: 0 }));
    await waitFor(() => expect(recommendationHeader().getAttribute("aria-expanded")).toBe("false"));
    expect(screen.queryByTestId("mcp-recommendation-dot")).not.toBeNull();
  });

  it("renders exactly one Prompts & Skills section", async () => {
    render(<AgentSetupTab />);
    await waitFor(() =>
      expect(
        screen.getAllByRole("heading", { level: 3, name: i18n.t("debugFiles.title") }),
      ).toHaveLength(1),
    );
  });
});

describe("AgentSetupTab default reasoning effort options", () => {
  const inheritLabel = () => i18n.t("agentSetup.defaultReasoningInherit");
  const autoLabel = () => i18n.t("chatPanel.reasoningAuto");

  function effortSelect(): HTMLSelectElement {
    const sel = Array.from(document.querySelectorAll<HTMLSelectElement>("select")).find(
      (s) => Array.from(s.options).some((o) => (o.textContent ?? "") === inheritLabel()),
    );
    if (!sel) throw new Error("default-reasoning select not found");
    return sel;
  }

  const optionLabels = (): string[] =>
    Array.from(effortSelect().options).map((o) => o.textContent ?? "");

  afterEach(() => {
    vi.unstubAllGlobals();
    vi.clearAllMocks();
  });

  it("offers no second 自动 next to 「自动（跟随模型默认）」", async () => {
    seedAgent();
    stubFetch();
    render(<AgentSetupTab />);
    expandSection(i18n.t("agentSetup.sectionModelParams"));
    await waitFor(() => expect(effortSelect()).toBeTruthy());

    expect(optionLabels()).not.toContain(autoLabel());
    expect(optionLabels()).toContain(inheritLabel());
  });

  it("still renders a legacy `auto` default, with a readable label", async () => {
    seedAgent({ defaultReasoningEffort: "auto" });
    stubFetch();
    render(<AgentSetupTab />);

    expandSection(i18n.t("agentSetup.sectionModelParams"));
    await waitFor(() => expect(effortSelect().value).toBe("auto"));
    expect(effortSelect().selectedOptions[0]?.textContent).toBe(autoLabel());
  });
});
