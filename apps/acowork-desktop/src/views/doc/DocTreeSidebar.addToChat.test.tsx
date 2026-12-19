/**
 * 「Add to Chat」在右侧面板的文档树上：`⋯` 菜单里有一项，右键这一行弹的是
 * 同一个菜单，点了以后落进对话的待发引用是「库内路径 + 文档名」那一条。
 *
 * 三条一起钉，是因为它们各自都能悄悄坏掉：少一项 → 入口没了；右键另起一套 →
 * 两处动作表分叉；absPath 传成 doc_id → 胶囊点开找不到文档。
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";

const LIB = "dir-lib";
const ROOT = "root";

const mocks = vi.hoisted(() => ({
  state: {} as Record<string, unknown>,
  attach: vi.fn(),
  target: { surface: "chat", chatSessionId: "chat-1" } as unknown,
}));

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

vi.mock("../../lib/addToChat", () => ({
  useAddToChatTarget: () => mocks.target,
  attachWorkspaceRef: mocks.attach,
}));

vi.mock("../../stores/agentStore", () => ({
  useAgentStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({ selectedAgentId: "agent-1" }),
}));

vi.mock("../../stores/doc/healthStore", () => ({
  useDocHealthStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({ healthy: true }),
}));

vi.mock("../../stores/doc/editorStore", () => ({
  useDocEditorStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({ doc: null }),
}));

vi.mock("../../stores/doc/treeStore", () => ({
  useDocTreeStore: Object.assign(
    (selector: (s: Record<string, unknown>) => unknown) => selector(mocks.state),
    { getState: () => mocks.state },
  ),
}));

vi.mock("../../components/common/ToastProvider", () => ({
  useToast: () => ({ addToast: vi.fn() }),
}));

vi.mock("../../lib/doc-api", () => ({
  DOC_IMPORT_ACCEPT: ".md",
  getProjectDocs: () => Promise.resolve({ library: null, projects: [] }),
  getWorkflowDocs: () => Promise.resolve({ library: null, workflows: [] }),
  getUserDocs: async () => ({ library: null, home: null, home_path: null }),
}));

vi.mock("./docNav", () => ({
  enterFolder: vi.fn(),
  enterLibrary: vi.fn(),
  goDocHome: vi.fn(),
  rememberLibraryForDoc: vi.fn(),
}));

import { DocTreeSidebar } from "./DocTreeSidebar";

const FILE = {
  doc_id: "doc-1",
  name: "设计纪要",
  version: 1,
  created_at: "2026-03-01T10:00:00Z",
  updated_at: "2026-03-06T10:00:00Z",
  deleted: false,
  ext: null as string | null,
};

beforeEach(() => {
  cleanup();
  vi.clearAllMocks();
  mocks.state = {
    rootReady: true,
    error: null,
    clearError: vi.fn(),
    refreshingVisible: false,
    refreshVisible: vi.fn(async () => {}),
    loadDir: vi.fn(async () => true),
    loadUserDocs: vi.fn(async () => {}),
    loadProjectDocs: vi.fn(async () => {}),
    loadWorkflowDocs: vi.fn(async () => {}),
    importFiles: vi.fn(async () => []),
    createDoc: vi.fn(async () => true),
    createDir: vi.fn(async () => true),
    renameDir: vi.fn(async () => true),
    renameDoc: vi.fn(async () => true),
    deleteDoc: vi.fn(async () => true),
    deleteDir: vi.fn(async () => true),
    selectNode: vi.fn(),
    collapseDir: vi.fn(),
    expandDir: vi.fn(async () => true),
    focusedLibraryId: null,
    selectedNode: null,
    expanded: { [LIB]: true },
    loadingDirs: {},
    nodes: {
      [ROOT]: { dirs: [{ dir_id: LIB, name: "研发" }], files: [], path: "" },
      [LIB]: { dirs: [], files: [FILE], path: "研发" },
    },
  };
});

/** 右侧面板里的那一份（`openInEditorPanel` → `editor-panel` 模式）。 */
const renderTree = () =>
  render(<DocTreeSidebar openInEditorPanel fillHeight />);

/** 文档行本身（库行也是 `doc.rowActions`，所以要限定在这一行里点）。 */
const docRow = () => screen.getByText("设计纪要").closest("div")!;

describe("DocTreeSidebar — Add to Chat", () => {
  it("offers the action in the row menu and attaches the library path", () => {
    renderTree();
    fireEvent.click(within(docRow()).getByRole("button", { name: "doc.rowActions" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "workspace.contextMenu.addToChat" }));
    expect(mocks.attach).toHaveBeenCalledWith(mocks.target, {
      id: "doc:doc-1",
      type: "file",
      name: "设计纪要",
      absPath: "研发/设计纪要.md",
    });
  });

  it("right-clicking the row opens the same menu", () => {
    renderTree();
    fireEvent.contextMenu(docRow());
    expect(
      screen.getByRole("menuitem", { name: "workspace.contextMenu.addToChat" }),
    ).toBeTruthy();
  });

  it("stays out of the doc-library view, where there is no chat beside it", () => {
    render(<DocTreeSidebar />);
    fireEvent.click(within(docRow()).getByRole("button", { name: "doc.rowActions" }));
    expect(
      screen.queryByRole("menuitem", { name: "workspace.contextMenu.addToChat" }),
    ).toBeNull();
  });
});
