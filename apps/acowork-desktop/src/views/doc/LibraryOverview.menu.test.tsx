/**
 * 中间列表（库概览 / 目录内容）行菜单 —— 与左侧树**同一套**「复制路径 /
 * 复制到… / 移动到…」。
 *
 * 这里钉的是中间列表自己那份接线：条目的库内路径要按**正在浏览的目录**拼
 * （`viewPath`），不是库名也不是绝对路径；三个动作要落到同一套 store 动作上。
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";

const LIB = "dir-lib";
const NESTED = "dir-nested";
const DOC = "doc-1";

const mocks = vi.hoisted(() => ({
  state: {} as Record<string, unknown>,
  copyEntry: vi.fn(async () => true),
  moveEntry: vi.fn(async () => true),
  copyText: vi.fn(async () => true),
  importFiles: vi.fn(async () => []),
  download: vi.fn(async () => true),
}));

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

vi.mock("../../components/common/ToastProvider", () => ({
  showToast: vi.fn(),
  useToast: () => ({ addToast: vi.fn() }),
}));

vi.mock("../../lib/clipboard", () => ({ copyText: mocks.copyText }));

vi.mock("../../lib/docFileBlob", () => ({ downloadDocEntry: mocks.download }));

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

vi.mock("../../stores/authStore", () => ({
  useAuthStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({ account: { user_id: "u1", role: "admin" } }),
}));

vi.mock("../../stores/doc/healthStore", () => ({
  useDocHealthStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({ healthy: true }),
}));

vi.mock("../../stores/doc/editorStore", () => ({
  useDocEditorStore: Object.assign(
    (selector: (s: Record<string, unknown>) => unknown) => selector({ doc: null }),
    { getState: () => ({ requestOpen: vi.fn() }) },
  ),
}));

vi.mock("../../stores/doc/treeStore", () => ({
  useDocTreeStore: Object.assign(
    (selector: (s: Record<string, unknown>) => unknown) => selector(mocks.state),
    { getState: () => mocks.state },
  ),
}));

vi.mock("../pm/pmMembers", () => ({
  useResolvedMembers: () => new Map(),
}));

vi.mock("./docNav", () => ({
  dirBreadcrumbPath: () => [{ name: "市场调研", kind: "library", id: LIB }],
  enterFolder: vi.fn(),
  libraryIdOwningDir: () => LIB,
  rememberLibraryForDoc: vi.fn(),
}));

vi.mock("./DocBreadcrumb", () => ({ DocBreadcrumb: () => null }));
vi.mock("./ReviewQueue", () => ({ ReviewQueue: () => null }));

import { LibraryOverview } from "./LibraryOverview";

beforeEach(() => {
  cleanup();
  vi.clearAllMocks();
  mocks.state = {
    error: null,
    loadingDirs: {},
    focusedDirId: null,
    loadDir: vi.fn(async () => true),
    loadUserDocs: vi.fn(async () => {}),
    loadProjectDocs: vi.fn(async () => {}),
    loadWorkflowDocs: vi.fn(async () => {}),
    createDoc: vi.fn(async () => true),
    renameDir: vi.fn(async () => true),
    renameDoc: vi.fn(async () => true),
    deleteDir: vi.fn(async () => true),
    deleteDoc: vi.fn(async () => true),
    importFiles: mocks.importFiles,
    copyEntry: mocks.copyEntry,
    moveEntry: mocks.moveEntry,
    nodes: {
      root: {
        dirs: [{ dir_id: LIB, name: "市场调研", description: "" }],
        files: [],
        path: "",
      },
      [LIB]: {
        dirs: [{ dir_id: NESTED, name: "子目录" }],
        files: [{ doc_id: DOC, name: "纪要", version: 1, file_size_bytes: 1000 }],
        path: "市场调研",
      },
    },
  };
});

/** `0` = 目录行，`1` = 文档行（列表里目录排在前面）。 */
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

describe("LibraryOverview — 上传入口", () => {
  it("头部的「上传文件」把文件交给正在浏览的目录", async () => {
    render(<LibraryOverview libraryId={LIB} />);
    const input = screen.getByLabelText("doc.upload.label") as HTMLInputElement;
    const file = new File(["# hi"], "竞品.md", { type: "text/markdown" });
    await act(async () => {
      fireEvent.change(input, { target: { files: [file] } });
    });
    await vi.waitFor(
      // 第三个参数是每个文件的进度/取消钩子（上传进度 chip）。
      () =>
        expect(mocks.importFiles).toHaveBeenCalledWith(
          LIB,
          [file],
          expect.any(Function),
        ),
      { timeout: 3000 },
    );
  });
});

describe("LibraryOverview — 行菜单里的复制动作", () => {
  it("文档行的复制路径 = 库内路径 + 文件名（带扩展名）", async () => {
    render(<LibraryOverview libraryId={LIB} />);
    clickMenu(1, "doc.copyPath");
    await vi.waitFor(
      () => expect(mocks.copyText).toHaveBeenCalledWith("市场调研/纪要.md"),
      { timeout: 3000 },
    );
  });

  it("目录行的复制路径 = 它自己的库内路径", async () => {
    render(<LibraryOverview libraryId={LIB} />);
    clickMenu(0, "doc.copyPath");
    await vi.waitFor(
      () => expect(mocks.copyText).toHaveBeenCalledWith("市场调研/子目录"),
      { timeout: 3000 },
    );
  });

  it("移动到：交出去的是这一行的身份 + 所在目录 + 选中的目标", async () => {
    render(<LibraryOverview libraryId={LIB} />);
    clickMenu(1, "doc.moveTo");
    expect(await screen.findByRole("dialog", { name: "doc.moveTo" })).toBeTruthy();
    await act(async () => {
      await clickConfirmWhenReady();
    });
    await vi.waitFor(
      () => expect(mocks.moveEntry).toHaveBeenCalledWith("doc", DOC, LIB, LIB),
      { timeout: 3000 },
    );
  });

  it("下载：交出 docId + 服务端文件名，并在这一行里画进度条", async () => {
    let push: ((received: number) => void) | undefined;
    // 挂住不结束 —— 进度条只在传输中占位，结束后行里不该留东西。
    mocks.download.mockImplementationOnce(((_id, _name, onProgress) => {
      push = onProgress;
      return new Promise<boolean>(() => {});
    }) as never);
    render(<LibraryOverview libraryId={LIB} />);
    clickMenu(1, "doc.download");
    await vi.waitFor(
      () =>
        expect(mocks.download).toHaveBeenCalledWith(
          DOC,
          "纪要.md",
          expect.any(Function),
        ),
      { timeout: 3000 },
    );
    await act(async () => {
      push?.(500); // 总量 1000 → 50%
    });
    expect((await screen.findByRole("progressbar")).getAttribute("aria-valuenow")).toBe("50");
  });

  it("复制到：目录行同样走 copyEntry，后缀由界面给", async () => {
    render(<LibraryOverview libraryId={LIB} />);
    clickMenu(0, "doc.copyTo");
    await screen.findByRole("dialog");
    await act(async () => {
      await clickConfirmWhenReady();
    });
    await vi.waitFor(
      () => expect(mocks.copyEntry).toHaveBeenCalledWith("dir", NESTED, LIB, "doc.copySuffix"),
      { timeout: 3000 },
    );
  });
});