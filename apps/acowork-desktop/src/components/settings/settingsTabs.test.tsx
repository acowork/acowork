/**
 * Settings owns eight sections, and the last four are the ones the retired
 * Harness page used to list.
 *
 * Why this file exists: the merge is an ORDER contract, not a feature. Anyone
 * re-sorting the four absorbed tabs up next to the settings' own ones, or
 * dropping one while tidying, breaks the thing the merge was asked for and
 * nothing else notices — every tab body still renders either way.
 *
 * The four heavy tab bodies are stubbed: what is under test is the left list
 * (order + which body a click reveals), not provider/MCP/LSP behaviour, which
 * their own test files already cover.
 */
import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, within } from "@testing-library/react";
import i18n from "../../i18n";
import { useAuthStore } from "../../stores/authStore";
import { SettingsPage } from "./SettingsPage";

vi.mock("../harness/HarnessTabs", () => ({
  ProvidersTab: () => <div>providers-body</div>,
  McpTab: () => <div>mcp-body</div>,
}));
vi.mock("../harness/EmbeddingModelTab", () => ({
  EmbeddingModelTab: () => <div>embedding-body</div>,
}));
vi.mock("../harness/LspTab", () => ({ LspTab: () => <div>lsp-body</div> }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => null) }));
// The four heavy bodies are stubbed above, but the Gateway tab is one of
// Settings' own four and stays real — and its cache card reports to the
// Gateway on mount. Left un-stubbed, that request resolves after jsdom is
// torn down, the `finally` setState throws `window is not defined`, and vitest
// fails the run as an unhandled rejection while every assertion passed.
vi.mock("../../lib/cacheApi", () => ({
  fetchCacheReport: vi.fn(async () => ({
    disk: { total_bytes: 0, available_bytes: 0, used_percent: 0, threshold_percent: 0, alarm: false },
    services: [],
  })),
  cleanupCache: vi.fn(async () => ({ freed_bytes: 0 })),
}));

function sectionLabels(): string[] {
  const list = screen.getByRole("complementary", { name: i18n.t("navBar.settings") });
  return within(list)
    .getAllByRole("button")
    .map((b) => b.textContent ?? "");
}

describe("SettingsPage sections", () => {
  it("lists its own four first, then the four absorbed from harness", () => {
    render(<SettingsPage />);
    expect(sectionLabels()).toEqual([
      i18n.t("settings.tabProfile"),
      i18n.t("settings.tabGeneral"),
      i18n.t("settings.tabAppearance"),
      i18n.t("settings.tabGateway"),
      i18n.t("harness.tabProviders"),
      i18n.t("harness.tabMcp"),
      i18n.t("harness.tabEmbedding"),
      i18n.t("harnessLsp.tabLsp"),
    ]);
  });

  it("reveals an absorbed tab on selection", () => {
    render(<SettingsPage />);
    // Every body stays mounted (CSS visibility preserves their state), so the
    // assertion is on which one is visible rather than which one exists.
    const slot = () => screen.getByText("mcp-body").parentElement!;
    expect(slot().style.display).toBe("none");
    fireEvent.click(screen.getByRole("button", { name: i18n.t("harness.tabMcp") }));
    expect(slot().style.display).toBe("block");
  });

  it("shows the global tabs read-only to a non-administrator", () => {
    useAuthStore.setState({ account: { user_id: "u-2", role: "user" } as never });
    render(<SettingsPage />);
    const slot = screen.getByText("mcp-body").parentElement as HTMLFieldSetElement;
    expect(slot.tagName).toBe("FIELDSET");
    expect(slot.hasAttribute("disabled")).toBe(true);
  });

  it("leaves the global tabs editable for an administrator", () => {
    useAuthStore.setState({ account: { user_id: "u-1", role: "admin" } as never });
    render(<SettingsPage />);
    const slot = screen.getByText("mcp-body").parentElement as HTMLFieldSetElement;
    expect(slot.hasAttribute("disabled")).toBe(false);
  });
});