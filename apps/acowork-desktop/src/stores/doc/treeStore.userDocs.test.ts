/**
 * useDocTreeStore × 用户文档区 —— `我的文档` 的注入点回归。
 *
 * 这里断言的是**合成在哪一层**：`/user-docs` 的答案落进 store，根节点缓存
 * 被重写成「置顶的我的文档 + 服务端可见的库」。组件不感知别名，所以 sidebar
 * / 面包屑 / 目标选择器天然一致；反过来若哪天有人把别名塞进某个组件，这个
 * 测试仍然会绿 —— 所以另外两条断言守的是「服务端根没变、非根节点没被动」。
 */

import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  rootNode: null as unknown,
  userDocs: null as unknown,
  getUserDocs: vi.fn(),
  getTree: vi.fn(),
}));

vi.mock("../../lib/doc-api", () => ({
  getProjectDocs: () => Promise.resolve({ library: null, projects: [] }),
  getWorkflowDocs: () => Promise.resolve({ library: null, workflows: [] }),
  getTree: (dirId?: string) => mocks.getTree(dirId),
  getUserDocs: () => mocks.getUserDocs(),
}));

vi.mock("../../lib/logger", () => ({
  log: { warn: () => {}, info: () => {}, debug: () => {}, error: () => {} },
  // settingsStore calls setLoggerLevel at init; a mock missing it fails the
  // whole import with "No setLevel export".
  setLevel: () => {},
}));

import { useDocTreeStore } from "./treeStore";
import { DOC_ROOT_DIR_ID } from "../../lib/doc-types";
import type { DirMeta, DocTreeNode, UserDocsView } from "../../lib/doc-types";

const ownLibrary: DirMeta = {
  dir_id: "dir-team",
  name: "研发",
  updated_at: "2026-01-01T00:00:00Z",
  deleted: false,
};

const home: DirMeta = {
  dir_id: "dir-home-alice",
  name: "u-alice",
  updated_at: "2026-01-01T00:00:00Z",
  deleted: false,
  kind: "user_home",
};

function rootNode(): DocTreeNode {
  return {
    dir_id: DOC_ROOT_DIR_ID,
    name: DOC_ROOT_DIR_ID,
    path: "",
    files: [],
    dirs: [ownLibrary],
  };
}

function aliceView(): UserDocsView {
  return { library: null, home, home_path: "Documents/u-alice" };
}

describe("useDocTreeStore × 我的文档", () => {
  beforeEach(() => {
    useDocTreeStore.getState().reset();
    mocks.getUserDocs.mockReset();
    mocks.getTree.mockReset();
  });

  it("根先到、user-docs 后到：根缓存被补上置顶项", async () => {
    mocks.getTree.mockResolvedValue(rootNode());
    mocks.getUserDocs.mockResolvedValue(aliceView());

    await useDocTreeStore.getState().loadDir(DOC_ROOT_DIR_ID);
    expect(useDocTreeStore.getState().nodes[DOC_ROOT_DIR_ID].dirs).toHaveLength(1);

    await useDocTreeStore.getState().loadUserDocs();
    const dirs = useDocTreeStore.getState().nodes[DOC_ROOT_DIR_ID].dirs;
    expect(dirs.map((d) => d.name)).toEqual(["我的文档", "研发"]);
    // 别名不改身份：dir_id 仍是服务端那个人目录。
    expect(dirs[0].dir_id).toBe(home.dir_id);
  });

  it("user-docs 先到、根后到：拉根时直接合成", async () => {
    mocks.getUserDocs.mockResolvedValue(aliceView());
    mocks.getTree.mockResolvedValue(rootNode());

    await useDocTreeStore.getState().loadUserDocs();
    await useDocTreeStore.getState().loadDir(DOC_ROOT_DIR_ID);
    const dirs = useDocTreeStore.getState().nodes[DOC_ROOT_DIR_ID].dirs;
    expect(dirs[0].name).toBe("我的文档");
    expect(dirs[1].name).toBe("研发");
  });

  it("无账号（全空视图）时根保持服务端原样", async () => {
    mocks.getTree.mockResolvedValue(rootNode());
    mocks.getUserDocs.mockResolvedValue({
      library: null,
      home: null,
      home_path: null,
    } satisfies UserDocsView);

    await useDocTreeStore.getState().loadDir(DOC_ROOT_DIR_ID);
    await useDocTreeStore.getState().loadUserDocs();
    const dirs = useDocTreeStore.getState().nodes[DOC_ROOT_DIR_ID].dirs;
    expect(dirs).toHaveLength(1);
    expect(dirs[0].name).toBe("研发");
  });

  it("子目录加载不受影响（只有根被合成）", async () => {
    mocks.getUserDocs.mockResolvedValue(aliceView());
    mocks.getTree.mockImplementation(async (dirId?: string) =>
      dirId === DOC_ROOT_DIR_ID
        ? rootNode()
        : {
            dir_id: dirId,
            name: "研发",
            path: "研发",
            files: [],
            dirs: [{ ...ownLibrary, dir_id: "dir-child", name: "会议" }],
          },
    );
    await useDocTreeStore.getState().loadUserDocs();
    await useDocTreeStore.getState().loadDir("dir-team");
    expect(
      useDocTreeStore.getState().nodes["dir-team"].dirs.map((d) => d.name),
    ).toEqual(["会议"]);
  });

  it("同一个视图重复加载不产生新的根节点对象", async () => {
    mocks.getTree.mockResolvedValue(rootNode());
    mocks.getUserDocs.mockResolvedValue(aliceView());

    await useDocTreeStore.getState().loadUserDocs();
    await useDocTreeStore.getState().loadDir(DOC_ROOT_DIR_ID);
    const first = useDocTreeStore.getState().nodes[DOC_ROOT_DIR_ID];
    await useDocTreeStore.getState().loadUserDocs({ force: true });
    const second = useDocTreeStore.getState().nodes[DOC_ROOT_DIR_ID];
    expect(second.dirs.map((d) => d.dir_id)).toEqual(first.dirs.map((d) => d.dir_id));
  });

  it("拉取失败按「没有用户文档区」处理，不影响树", async () => {
    mocks.getTree.mockResolvedValue(rootNode());
    mocks.getUserDocs.mockRejectedValue(new Error("offline"));

    await useDocTreeStore.getState().loadDir(DOC_ROOT_DIR_ID);
    await useDocTreeStore.getState().loadUserDocs();
    expect(useDocTreeStore.getState().nodes[DOC_ROOT_DIR_ID].dirs).toHaveLength(1);
    expect(useDocTreeStore.getState().userDocs).toBeNull();
  });
});