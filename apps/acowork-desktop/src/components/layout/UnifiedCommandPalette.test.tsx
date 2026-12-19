import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

// Mutable fixtures: the `chat`-mode test below is the one that needs rows
// (bots / groups / people), the others render empty lists.
const fx = vi.hoisted(() => ({
  agents: {} as Record<string, unknown>,
  groups: [] as unknown[],
  users: [] as unknown[],
  selfId: undefined as string | undefined,
  selectAgent: undefined as unknown,
}));

vi.mock("../../stores/agentStore", () => {
  const useAgentStore = (sel: (s: { agents: Record<string, unknown> }) => unknown) =>
    sel({ agents: fx.agents });
  useAgentStore.getState = () => ({ selectAgent: fx.selectAgent ?? vi.fn() });
  return { useAgentStore };
});
vi.mock("../../stores/projectGroupStore", () => {
  const useProjectGroupStore = (sel: (s: { groups: unknown[] }) => unknown) =>
    sel({ groups: fx.groups });
  useProjectGroupStore.getState = () => ({ openDm: vi.fn() });
  return { useProjectGroupStore };
});
vi.mock("../../stores/authStore", () => {
  const useAuthStore = (sel: (s: { account?: { user_id: string }; accessToken?: string }) => unknown) =>
    sel({ account: fx.selfId ? { user_id: fx.selfId } : undefined, accessToken: undefined });
  // A token is what gates the directory fetch; `fetchDirectory` is mocked
  // above, so this only decides whether the people list is asked for at all.
  useAuthStore.getState = () => ({ accessToken: "test-token" });
  return { useAuthStore };
});
vi.mock("../../lib/auth-api", () => ({
  fetchDirectory: vi.fn(async () => fx.users),
}));
vi.mock("../../lib/config", () => ({ getGatewayUrl: () => "http://127.0.0.1:1" }));
const fxProjects = vi.hoisted(() => ({
  list: [] as Array<{ id: string; title: string }>,
  selectProject: vi.fn(),
  loadProjects: vi.fn(async () => {}),
}));
vi.mock("../../stores/pm/projectStore", () => ({
  usePmProjectStore: Object.assign(
    (sel: (s: {
      projects: unknown[];
      selectProject: () => void;
      openCreate: () => void;
    }) => unknown) =>
      sel({
        projects: fxProjects.list,
        selectProject: fxProjects.selectProject,
        openCreate: vi.fn(),
      }),
    {
      getState: () => ({
        projects: fxProjects.list,
        loadProjects: fxProjects.loadProjects,
      }),
    },
  ),
}));
// The "New task" step opens the task dialog through the detail store; only
// `openCreate` is reachable from the palette.
const openTaskCreate = vi.fn();
vi.mock("../../stores/pm/taskDetailStore", () => ({
  usePmTaskDetailStore: Object.assign(() => ({}), {
    getState: () => ({ openCreate: openTaskCreate }),
  }),
}));
const openWorkflowCreate = vi.fn();
const setActivePane = vi.fn();
// Search mode lists workflows (each with its own icon), so the store has to
// answer with a list + the selection the row's `run` performs.
const fxWorkflows = vi.hoisted(() => ({
  list: [] as Array<{ id: string; title: string }>,
  selectWorkflow: vi.fn(),
}));
vi.mock("../../stores/pm/workflowStore", () => ({
  usePmWorkflowStore: Object.assign(
    (sel: (s: {
      workflows: unknown[];
      setActivePane: () => void;
      openCreate: () => void;
    }) => unknown) =>
      sel({ workflows: fxWorkflows.list, setActivePane, openCreate: openWorkflowCreate }),
    { getState: () => ({ selectWorkflow: fxWorkflows.selectWorkflow }) },
  ),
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
    expect(screen.getByText("pm.newTask")).toBeTruthy();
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

  it("new task asks which project first, then opens the task dialog there", () => {
    fxProjects.list = [{ id: "p1", title: "Alpha" }];
    fxProjects.loadProjects.mockClear();
    openTaskCreate.mockClear();
    setActivePane.mockClear();
    const onNavigate = vi.fn();
    const onClose = vi.fn();
    try {
      render(
        <UnifiedCommandPalette
          open
          mode="create"
          onClose={onClose}
          onNavigate={onNavigate}
          onBrowseGallery={vi.fn()}
        />,
      );

      fireEvent.click(screen.getByText("pm.newTask"));
      // Step 2: the list is the project picker, the palette is still open.
      expect(screen.getByPlaceholderText("workbench.palettePickProject")).toBeTruthy();
      expect(screen.queryByText("pm.newProject")).toBeNull();
      expect(onClose).not.toHaveBeenCalled();

      fireEvent.click(screen.getByText("Alpha"));
      expect(openTaskCreate).toHaveBeenCalledWith({ projectId: "p1" });
      expect(setActivePane).toHaveBeenCalledWith("projects");
      expect(onNavigate).toHaveBeenCalledWith("projects");
      expect(onClose).toHaveBeenCalled();
    } finally {
      fxProjects.list = [];
    }
  });

  // The Tasks panel's `+` already knows it is "new task" — only the project is
  // open. It opens straight at the picker and stays on the caller's view: that
  // panel hosts the task dialog itself.
  it("startPickingProject opens the picker directly and stays put", () => {
    fxProjects.list = [{ id: "p1", title: "Alpha" }];
    openTaskCreate.mockClear();
    setActivePane.mockClear();
    const onNavigate = vi.fn();
    const onClose = vi.fn();
    try {
      render(
        <UnifiedCommandPalette
          open
          mode="create"
          startPickingProject
          onClose={onClose}
          onNavigate={onNavigate}
          onBrowseGallery={vi.fn()}
        />,
      );

      expect(screen.getByPlaceholderText("workbench.palettePickProject")).toBeTruthy();
      expect(screen.queryByText("pm.newProject")).toBeNull();

      fireEvent.click(screen.getByText("Alpha"));
      expect(openTaskCreate).toHaveBeenCalledWith({ projectId: "p1" });
      expect(onClose).toHaveBeenCalled();
      expect(onNavigate).not.toHaveBeenCalled();
      expect(setActivePane).not.toHaveBeenCalled();
    } finally {
      fxProjects.list = [];
    }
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

  it("chat mode lists bots, groups and people — and nothing else", async () => {
    fx.agents = { a1: { meta: { name: "Alice" } } };
    fx.groups = [{ session_id: "g1", title: "Team" }];
    fx.users = [{ user_id: "u1", username: "bob", display_name: "Bob" }];
    fx.selfId = "me";
    try {
      render(
        <UnifiedCommandPalette open mode="chat" onClose={vi.fn()} onNavigate={vi.fn()} />,
      );
      expect(screen.getByPlaceholderText("workbench.paletteChatPlaceholder")).toBeTruthy();
      expect(screen.getByText("Alice")).toBeTruthy();
      expect(screen.getByText("Team")).toBeTruthy();
      // People come from `/api/users/directory`, so they land a tick later.
      expect(await screen.findByText("Bob")).toBeTruthy();
      // The picker is results-only: no create actions ("+" menu) and no
      // section jumps, which is what makes it a conversation picker.
      expect(screen.queryByText("agentList.createAgent")).toBeNull();
      expect(screen.queryByText("workbench.paletteActions")).toBeNull();
      expect(screen.queryByText("navBar.projects")).toBeNull();
    } finally {
      fx.agents = {};
      fx.groups = [];
      fx.users = [];
      fx.selfId = undefined;
    }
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

  it("search mode lists a workflow and opens it where the canvas lives", () => {
    fxWorkflows.list = [{ id: "w1", title: "Nightly" }];
    try {
      render(
        <UnifiedCommandPalette open mode="search" onClose={vi.fn()} onNavigate={vi.fn()} />,
      );
      expect(screen.getByText("Nightly")).toBeTruthy();
      expect(screen.getByText("workbench.paletteKindWorkflow")).toBeTruthy();
      fireEvent.click(screen.getByText("Nightly"));
      expect(fxWorkflows.selectWorkflow).toHaveBeenCalledWith("w1");
      expect(setActivePane).toHaveBeenCalledWith("workflows");
    } finally {
      fxWorkflows.list = [];
      fxWorkflows.selectWorkflow.mockClear();
      setActivePane.mockClear();
    }
  });
});
