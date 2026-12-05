import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

vi.mock("../../stores/agentStore", () => ({
  useAgentStore: (sel: (s: { agents: Record<string, unknown> }) => unknown) =>
    sel({ agents: {} }),
}));
vi.mock("../../stores/projectGroupStore", () => ({
  useProjectGroupStore: (sel: (s: { groups: unknown[] }) => unknown) =>
    sel({ groups: [] }),
}));
vi.mock("../../stores/pm/projectStore", () => ({
  usePmProjectStore: (sel: (s: {
    projects: unknown[];
    selectProject: () => void;
    openCreate: () => void;
  }) => unknown) =>
    sel({
      projects: [],
      selectProject: vi.fn(),
      openCreate: vi.fn(),
    }),
}));
const openWorkflowCreate = vi.fn();
const setActivePane = vi.fn();
vi.mock("../../stores/pm/workflowStore", () => ({
  usePmWorkflowStore: (sel: (s: {
    setActivePane: () => void;
    openCreate: () => void;
  }) => unknown) =>
    sel({ setActivePane, openCreate: openWorkflowCreate }),
}));
vi.mock("../../lib/apps-api", () => ({
  readCachedInstalledApps: () => [],
}));
vi.mock("../../lib/ensureAppUi", () => ({
  openHostedAppGuarded: vi.fn(),
  resolveAppById: vi.fn(),
}));

import { UnifiedCommandPalette } from "./UnifiedCommandPalette";

describe("UnifiedCommandPalette", () => {
  it("lists full create actions with a finished sheet chrome", () => {
    const onCreateAgent = vi.fn();
    const onCreateGroup = vi.fn();
    const onInstallAgent = vi.fn();
    const onCreateLibrary = vi.fn();
    const onBrowseGallery = vi.fn();
    const onCreateLocalNode = vi.fn();
    const onEnrollRemoteNode = vi.fn();
    const onCreateAccount = vi.fn();
    const onNavigate = vi.fn();
    const onClose = vi.fn();

    render(
      <UnifiedCommandPalette
        open
        mode="create"
        onClose={onClose}
        onNavigate={onNavigate}
        onCreateAgent={onCreateAgent}
        onInstallAgent={onInstallAgent}
        onCreateGroup={onCreateGroup}
        onCreateLibrary={onCreateLibrary}
        onBrowseGallery={onBrowseGallery}
        onCreateLocalNode={onCreateLocalNode}
        onEnrollRemoteNode={onEnrollRemoteNode}
        onCreateAccount={onCreateAccount}
      />,
    );

    const sheet = screen.getByTestId("unified-command-palette");
    expect(sheet.getAttribute("data-mode")).toBe("create");
    expect(screen.getByPlaceholderText("workbench.paletteCreatePlaceholder")).toBeTruthy();
    expect(screen.getByText("agentList.createAgent")).toBeTruthy();
    expect(screen.getByText("agentList.installAgent")).toBeTruthy();
    expect(screen.getByText("agentList.newGroup")).toBeTruthy();
    expect(screen.getByText("pm.newProject")).toBeTruthy();
    expect(screen.getByText("pm.newWorkflow")).toBeTruthy();
    expect(screen.getByText("doc.library.newLibrary")).toBeTruthy();
    expect(screen.getByText("extensions.browseGallery")).toBeTruthy();
    expect(screen.getByText("agentList.createLocalNode")).toBeTruthy();
    expect(screen.getByText("agentList.enrollRemoteNode")).toBeTruthy();
    expect(screen.getByText("account.createAccount")).toBeTruthy();

    fireEvent.click(screen.getByText("agentList.createAgent"));
    expect(onCreateAgent).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalled();

    onClose.mockClear();
    fireEvent.click(screen.getByText("extensions.browseGallery"));
    expect(onBrowseGallery).toHaveBeenCalledTimes(1);
    expect(onNavigate).not.toHaveBeenCalledWith("extensions");
    expect(onClose).toHaveBeenCalled();

    onClose.mockClear();
    fireEvent.click(screen.getByText("agentList.createLocalNode"));
    expect(onCreateLocalNode).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalled();
  });

  it("new project lands on projects so ProjectsView can host the create dialog", () => {
    const onNavigate = vi.fn();
    const onClose = vi.fn();
    render(
      <UnifiedCommandPalette
        open
        mode="create"
        onClose={onClose}
        onNavigate={onNavigate}
        onBrowseGallery={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByText("pm.newProject"));
    expect(setActivePane).toHaveBeenCalledWith("projects");
    expect(onNavigate).toHaveBeenCalledWith("projects");
    expect(onClose).toHaveBeenCalled();
  });

  it("new workflow lands on projects so ProjectsView can host the create dialog", () => {
    openWorkflowCreate.mockClear();
    setActivePane.mockClear();
    const onNavigate = vi.fn();
    const onClose = vi.fn();
    render(
      <UnifiedCommandPalette
        open
        mode="create"
        onClose={onClose}
        onNavigate={onNavigate}
        onBrowseGallery={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByText("pm.newWorkflow"));
    expect(setActivePane).toHaveBeenCalledWith("workflows");
    expect(openWorkflowCreate).toHaveBeenCalledTimes(1);
    expect(onNavigate).toHaveBeenCalledWith("projects");
    expect(onClose).toHaveBeenCalled();
  });

  it("search mode shows section jumps under Actions", () => {
    render(
      <UnifiedCommandPalette
        open
        mode="search"
        onClose={vi.fn()}
        onNavigate={vi.fn()}
      />,
    );
    expect(screen.getByText("workbench.paletteActions")).toBeTruthy();
    expect(screen.getByText("navBar.chat")).toBeTruthy();
    expect(screen.queryByText("agentList.createAgent")).toBeNull();
  });
});
