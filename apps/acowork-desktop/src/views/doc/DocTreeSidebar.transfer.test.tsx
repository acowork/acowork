/**
 * 「复制到… / 移动到…」—— 行菜单 → 目标选择器 → store 的三个环节。
 *
 * 这套 UI 里最容易坏的地方不是 API，而是接线：菜单项拿到的是**这一行**的
 * 身份（kind / id / 父目录），选择器拿到的是**目标**目录，两者必须各自正确，
 * 否则文档会移动到错误的地方或者干脆不动（静默失败）。这里就把这条线钉住。
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";

const LIB = "dir-lib";
const ROOT = "root";
const NESTED = "dir-nested";
const DOC = "doc-1";

const mocks = vi.hoisted(() => ({
  state: {} as Record<string, unknown>,
  copyEntry: vi.fn(async () => true),
  moveEntry: vi.fn(async () => true),
  copyText: vi.fn(async () => true),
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
  getProjectDocs: () => Promise.resolve({ library: null, projects: [] }),
  getWorkflowDocs: () => Promise.resolve({ library: null, workflows: [] }),
  // 选择器把「我的文档」并进根列表（普通用户在根层看不到容器）。这几条用例
  // 关心的是复制/移动的接线，所以给一个没有 home 的账号视图。
  getUserDocs: async () => ({ library: null, home: null, home_path: null }),
  DOC_IMPORT_ACCEPT: ".md",
  listLibraries: async () => [{ dir_id: LIB, name: "市场调研" }],
  getTree: async () => ({ dirs: [], files: [], path: "市场调研" }),
}));

vi.mock("../../lib/clipboard", () => ({ copyText: mocks.copyText }));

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
    createDoc: vi.fn(async () => true),
    createDir: vi.fn(async () => true),
    renameDir: vi.fn(async () => true),
    renameDoc: vi.fn(async () => true),
    deleteDoc: vi.fn(async () => true),
    deleteDir: vi.fn(async () => true),
    copyEntry: mocks.copyEntry,
    moveEntry: mocks.moveEntry,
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
        files: [{ doc_id: DOC, name: "纪要", version: 1 }],
        path: "市场调研",
      },
      [NESTED]: { dirs: [], files: [], path: "市场调研/子目录" },
    },
  };
});

describe("DocTreeSidebar — 复制路径", () => {
  // 拷出去的必须是 agent 真能寻址的那一串：库内路径 + 文件名（带扩展名）。
  // 磁盘绝对路径在这里是错的 —— agent 读不到宿主文件系统。
  it("文档行给的是 库/文件名.md", async () => {
    render(<DocTreeSidebar />);
    clickMenu(2, "doc.copyPath");
    await vi.waitFor(
      () => expect(mocks.copyText).toHaveBeenCalledWith("市场调研/纪要.md"),
      { timeout: 3000 },
    );
  });

  it("目录行给的是它自己的库内路径", async () => {
    render(<DocTreeSidebar />);
    clickMenu(1, "doc.copyPath");
    await vi.waitFor(
      () => expect(mocks.copyText).toHaveBeenCalledWith("市场调研/子目录"),
      { timeout: 3000 },
    );
  });

  it("库行给的就是库名（库恒在根层）", async () => {
    render(<DocTreeSidebar />);
    clickMenu(0, "doc.copyPath");
    await vi.waitFor(() => expect(mocks.copyText).toHaveBeenCalledWith("市场调研"));
  });
});

/** `0` = 库行，`1` = 库内的子目录行，`2` = 库内的文档行（DOM 顺序）。 */
const clickMenu = (rowIndex: number, label: string) => {
  fireEvent.click(screen.getAllByRole("button", { name: "doc.rowActions" })[rowIndex]);
  fireEvent.click(screen.getByRole("menuitem", { name: label }));
};

/**
 * 选择器先拉列表、再落默认目标：目标还没落下来时确认按钮是 disabled，
 * 盲点一下会被 react 直接吞掉（没有重试）。所以先等它可用。
 */
const clickConfirmWhenReady = async () => {
  const confirm = await screen.findByText("doc.importTarget.confirm");
  const button = confirm.closest("button") as HTMLButtonElement;
  await vi.waitFor(() => expect(button.disabled).toBe(false), { timeout: 3000 });
  fireEvent.click(confirm);
};

describe("DocTreeSidebar — 复制到 / 移动到", () => {
  it("文档行菜单给出两项，点了打开目标选择器", async () => {
    render(<DocTreeSidebar />);
    clickMenu(2, "doc.moveTo");
    expect(await screen.findByRole("dialog", { name: "doc.moveTo" })).toBeTruthy();
  });

  it("移动到：把这一行的身份和目标库一起交给 store", async () => {
    render(<DocTreeSidebar />);
    clickMenu(2, "doc.moveTo");
    await screen.findByRole("dialog");
    await act(async () => {
      await clickConfirmWhenReady();
    });
    await vi.waitFor(
      () => expect(mocks.moveEntry).toHaveBeenCalledWith("doc", DOC, LIB, LIB),
      { timeout: 3000 },
    );
  });

  it("复制到：后缀由界面给（服务端不知道用户的语言）", async () => {
    render(<DocTreeSidebar />);
    clickMenu(2, "doc.copyTo");
    await screen.findByRole("dialog");
    await act(async () => {
      await clickConfirmWhenReady();
    });
    await vi.waitFor(
      () => expect(mocks.copyEntry).toHaveBeenCalledWith("doc", DOC, LIB, "doc.copySuffix"),
      { timeout: 3000 },
    );
  });

  it("目录行同样有两项，且传的是目录自己的 id", async () => {
    render(<DocTreeSidebar />);
    clickMenu(1, "doc.moveTo");
    await screen.findByRole("dialog");
    await act(async () => {
      await clickConfirmWhenReady();
    });
    await vi.waitFor(
      () => expect(mocks.moveEntry).toHaveBeenCalledWith("dir", NESTED, LIB, LIB),
      { timeout: 3000 },
    );
  });
});