/**
 * The right pane's capsule tab strip (the `CapsuleSegmented` migration).
 *
 * The panel bodies reach for the Gateway, the Runtime and Tauri, so the point
 * here is NOT the bodies — it is the strip itself: which pills the track
 * offers (a tab with nothing to show must not appear), which one reads as
 * current, and that a click reports the tab the host asked for.
 */
import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
// Panel bodies are irrelevant to the strip and would each pull their own
// Gateway/Tauri dependency graph at render time.
vi.mock("../memory/MemoryPanel", () => ({ MemoryPanel: () => null }));
vi.mock("../workspace/WorkspaceExplorer", () => ({ WorkspaceExplorer: () => null }));

import { RightPanel } from "./RightPanel";

const tabs = () =>
  Array.from(screen.getByRole("tablist").querySelectorAll<HTMLButtonElement>("button"));

describe("RightPanel tab strip", () => {
  it("offers only the tabs the host allows, and marks the current one", () => {
    render(
      <RightPanel width={320} activeTab="status" onTabChange={() => {}} tabs={["setup", "status", "memory"]} />,
    );
    expect(tabs().map((b) => b.getAttribute("aria-selected"))).toEqual(["false", "true", "false"]);
    // `tasks` / `workspace` are not in `tabs` here, so the track never grows them.
    expect(tabs().map((b) => b.textContent)).toEqual([
      "rightPanel.setup",
      "rightPanel.status",
      "rightPanel.memory",
    ]);
  });

  it("drops the workspace pill when no agent is alive to browse", () => {
    render(
      <RightPanel width={320} activeTab="workspace" onTabChange={() => {}} tabs={["workspace", "status"]} />,
    );
    // No live agent in the store → only `status` survives; the remembered
    // `workspace` tab falls back to the first pill that exists.
    expect(tabs().map((b) => b.textContent)).toEqual(["rightPanel.status"]);
  });

  it("reports the clicked pill", () => {
    const onTabChange = vi.fn();
    render(
      <RightPanel width={320} activeTab="setup" onTabChange={onTabChange} tabs={["setup", "status"]} />,
    );
    fireEvent.click(screen.getByRole("tab", { name: "rightPanel.status" }));
    expect(onTabChange).toHaveBeenCalledWith("status");
  });

  it("status always carries the chat / session / agent three statuses", () => {
    // No chat session in the store at all: the chat-usage card is a fact
    // about the bot, not about which surface is in the foreground, so the
    // three statuses are unconditional.
    const { container } = render(
      <RightPanel width={320} activeTab="status" onTabChange={() => {}} tabs={["status"]} />,
    );
    for (const key of [
      "chatUsage.titleAgent",
      "rightPanel.sessionStatus",
      "rightPanel.agentStatus",
    ]) {
      expect(container.textContent).toContain(key);
    }
  });
});
