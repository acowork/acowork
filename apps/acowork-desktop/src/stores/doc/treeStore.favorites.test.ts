/**
 * useDocTreeStore × 收藏夹 —— 分页窗口与红心翻转的回归。
 *
 * 收藏夹是虚拟目录：条目是服务端按索引解析出来的链接，且服务端分页。这里守
 * 两件事：`loadDir` 的窗口参数真的传到了 `/tree`（否则会退化成整层拉取），
 * 以及收藏/取消后缓存的收藏夹被丢掉（红心与列表不能各说各话）。
 */

import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  getTree: vi.fn(),
  setFavorite: vi.fn(),
}));

vi.mock("../../lib/doc-api", () => ({
  getProjectDocs: () => Promise.resolve({ library: null, projects: [] }),
  getWorkflowDocs: () => Promise.resolve({ library: null, workflows: [] }),
  getUserDocs: () => Promise.resolve({ library: null, home: null, home_path: null }),
  getTree: (dirId?: string, page?: unknown) => mocks.getTree(dirId, page),
  setFavorite: (docId: string, favorite: boolean) => mocks.setFavorite(docId, favorite),
}));

vi.mock("../../lib/logger", () => ({
  log: { warn: () => {}, info: () => {}, debug: () => {}, error: () => {} },
  setLevel: () => {},
}));

import { useDocTreeStore } from "./treeStore";
import { useDocEditorStore } from "./editorStore";
import { useFileEditorStore } from "../fileEditorStore";
import type { DocRead } from "../../lib/doc-types";

const FAV = "dir-fav-alice";

function page(total: number) {
  return {
    dir_id: FAV,
    name: "Favorites",
    path: "Documents/u-alice/Favorites",
    files: [
      {
        doc_id: "doc-1",
        name: "纪要",
        version: 1,
        created_at: "2026-01-01T00:00:00Z",
        updated_at: "2026-01-01T00:00:00Z",
        deleted: false,
        path: "Documents/u-alice/研发/纪要.md",
      },
    ],
    dirs: [],
    kind: "user_favorites",
    total,
  };
}

describe("useDocTreeStore × 收藏夹", () => {
  beforeEach(() => {
    useDocTreeStore.getState().reset();
    useDocEditorStore.setState({ doc: null });
    mocks.getTree.mockReset();
    mocks.setFavorite.mockReset();
  });

  it("分页窗口原样传给 /tree，并把 total 留在节点上", async () => {
    mocks.getTree.mockResolvedValue(page(57));

    await useDocTreeStore.getState().loadDir(FAV, { offset: 40, limit: 20 });

    expect(mocks.getTree).toHaveBeenCalledWith(FAV, { offset: 40, limit: 20 });
    const node = useDocTreeStore.getState().nodes[FAV];
    expect(node.total).toBe(57);
    expect(node.files[0].path).toBe("Documents/u-alice/研发/纪要.md");
  });

  it("翻页必须重拉（缓存只存当前窗口）", async () => {
    mocks.getTree.mockResolvedValue(page(57));
    await useDocTreeStore.getState().loadDir(FAV, { offset: 0, limit: 20 });
    await useDocTreeStore.getState().loadDir(FAV, { offset: 20, limit: 20 });

    expect(mocks.getTree).toHaveBeenCalledTimes(2);
  });

  it("收藏后：已缓存的列表行就地翻红心，不重拉整层", async () => {
    // 一个普通目录（`/tree` 的行带 per-caller `favorited`）。
    const dirId = "dir-team";
    mocks.getTree.mockResolvedValue({
      dir_id: dirId,
      name: "研发",
      path: "研发",
      files: [
        {
          doc_id: "doc-1",
          name: "纪要",
          version: 1,
          created_at: "2026-01-01T00:00:00Z",
          updated_at: "2026-01-01T00:00:00Z",
          deleted: false,
          favorited: false,
        },
      ],
      dirs: [],
    });
    await useDocTreeStore.getState().loadDir(dirId);
    const before = useDocTreeStore.getState().nodes[dirId].files[0];
    mocks.setFavorite.mockResolvedValue(undefined);

    await useDocTreeStore.getState().toggleFavorite("doc-1", true);

    const after = useDocTreeStore.getState().nodes[dirId].files[0];
    expect(after.favorited).toBe(true);
    expect(after).not.toBe(before);
    expect(mocks.getTree).toHaveBeenCalledTimes(1); // 只加载过一次，没有重拉
  });

  it("收藏后：右侧工作区文档 tab 的红心也翻（tab 有自己的副本）", async () => {
    mocks.setFavorite.mockResolvedValue(undefined);
    useFileEditorStore.setState({
      openFiles: [
        {
          id: "doc:doc-1",
          agentId: "",
          workspaceId: "",
          relPath: "doc:Documents/u-alice/研发/纪要.md",
          fileName: "纪要.md",
          content: "",
          originalContent: "",
          loading: false,
          saving: false,
          language: "markdown",
          dirty: false,
          mode: "edit",
          kind: "doc",
          docId: "doc-1",
          favorited: false,
        },
      ],
      activeFileId: "doc:doc-1",
    });

    await useDocTreeStore.getState().toggleFavorite("doc-1", true);

    const tab = useFileEditorStore.getState().openFiles[0];
    expect(tab.favorited).toBe(true);
  });

  it("收藏后：红心翻转，缓存的收藏夹被丢掉并折叠", async () => {
    mocks.getTree.mockResolvedValue(page(1));
    mocks.setFavorite.mockResolvedValue(undefined);
    await useDocTreeStore.getState().loadDir(FAV, { offset: 0, limit: 20 });
    expect(useDocTreeStore.getState().nodes[FAV]).toBeDefined();

    const doc: DocRead = {
      meta: {
        doc_id: "doc-1",
        name: "纪要",
        version: 1,
        created_at: "2026-01-01T00:00:00Z",
        updated_at: "2026-01-01T00:00:00Z",
        deleted: false,
      },
      content: "# x",
      path: "Documents/u-alice/研发/纪要.md",
      favorited: false,
    };
    useDocEditorStore.setState({ doc });

    const ok = await useDocTreeStore.getState().toggleFavorite("doc-1", true);

    expect(ok).toBe(true);
    expect(mocks.setFavorite).toHaveBeenCalledWith("doc-1", true);
    expect(useDocEditorStore.getState().doc?.favorited).toBe(true);
    expect(useDocTreeStore.getState().nodes[FAV]).toBeUndefined();
    expect(useDocTreeStore.getState().expanded[FAV]).toBe(false);
  });
});
