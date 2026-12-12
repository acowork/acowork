/**
 * Regression: the row `⋯` menu's「新建文档」/「新建目录」must open the inline
 * input. A user reported both items doing nothing on the doc tree's library
 * rows, so this test pins the whole chain — menu item → `onCreate` →
 * `setEditing` → `CreateRow` mounted under the row it belongs to.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";

const LIB = "dir-lib";
const ROOT = "root";
const NESTED = "dir-nested";

const mocks = vi.hoisted(() => ({
  state: {} as Record<string, unknown>,
  createDoc: vi.fn(async () => true),
  createDir: vi.fn(async () => true),
}));

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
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
  // 选择器把「我的文档」并进根列表（普通用户在根层看不到容器）。这几条用例
  // 关心的是复制/移动的接线，所以给一个没有 home 的账号视图。
  getUserDocs: async () => ({ library: null, home: null, home_path: null }),
}));

vi.mock("./docNav", () => ({
  enterFolder: vi.fn(),
  enterLibrary: vi.fn(),
  goDocHome: vi.fn(),
  rememberLibraryForDoc: vi.fn(),
}));

import { DocTreeSidebar } from "./DocTreeSidebar";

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
    createDoc: mocks.createDoc,
    createDir: mocks.createDir,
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
      [ROOT]: {
        dirs: [{ dir_id: LIB, name: "市场调研" }],
        files: [],
        path: "",
      },
      [LIB]: {
        dirs: [{ dir_id: NESTED, name: "子目录" }],
        files: [],
        path: "市场调研",
      },
      [NESTED]: { dirs: [], files: [], path: "市场调研/子目录" },
    },
  };
});

/** `0` = the library row, `1` = the nested folder row inside it (DOM order). */
const openMenu = (rowIndex: number, rowLabel: string) => {
  fireEvent.click(screen.getAllByRole("button", { name: "doc.rowActions" })[rowIndex]);
  fireEvent.click(screen.getByRole("menuitem", { name: rowLabel }));
};

describe("DocTreeSidebar — row menu create actions", () => {
  it("opens the inline document input from a library row's menu", () => {
    render(<DocTreeSidebar />);
    openMenu(0, "doc.newDoc");
    expect(screen.getByPlaceholderText("doc.docNamePlaceholder")).toBeTruthy();
  });

  it("opens the inline folder input from a nested folder row's menu", () => {
    render(<DocTreeSidebar />);
    openMenu(1, "doc.newDir");
    expect(screen.getByPlaceholderText("doc.dirNamePlaceholder")).toBeTruthy();
  });

  it("keeps the input mounted under an EXPANDED container (one input, not two)", () => {
    // 展开态是原报障现场：容器自己渲染了一份创建行、它的行又渲染了一份，
    // 两份同时挂载 → 后挂的抢焦点 → 先挂的 blur 用空名字提交 → 立刻消失。
    (mocks.state.expanded as Record<string, boolean>)[NESTED] = true;
    render(<DocTreeSidebar />);
    openMenu(1, "doc.newDir");
    expect(screen.getAllByPlaceholderText("doc.dirNamePlaceholder")).toHaveLength(1);
  });

  it("commits the name on Enter", async () => {
    render(<DocTreeSidebar />);
    openMenu(0, "doc.newDoc");
    const input = screen.getByPlaceholderText("doc.docNamePlaceholder");
    fireEvent.change(input, { target: { value: "竞品分析" } });
    await act(async () => {
      fireEvent.keyDown(input, { key: "Enter" });
    });
    await vi.waitFor(() => expect(mocks.createDoc).toHaveBeenCalledWith(LIB, "竞品分析"));
  });
});