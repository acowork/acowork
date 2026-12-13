/**
 * DocInfoCard — 三种节点（文档库 / 目录 / 文件）在右侧信息卡片上的样子。
 *
 * 钉住的事：库有图标位 + 描述、目录显示路径与条目数、文件显示大小与类型；
 * 不是创建者时没有铅笔（只读说明出现）；改名走的是 store 里那条既有的
 * 重命名动作，参数是（id, parentId, 新名字）。
 */

import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";

const mocks = vi.hoisted(() => ({
  state: {
    selectedNode: null as null | { kind: "dir" | "doc"; id: string; name: string },
    nodes: {} as Record<string, unknown>,
    loadDir: vi.fn(async () => true),
    loadUserDocs: vi.fn(async () => {}),
    loadProjectDocs: vi.fn(async () => {}),
    loadWorkflowDocs: vi.fn(async () => {}),
    renameDir: vi.fn(async () => true),
    updateLibrary: vi.fn(async () => true),
    renameDoc: vi.fn(async () => true),
    error: null as string | null,
  },
  account: { user_id: "u-me", role: "user" as string },
}));

vi.mock("../../stores/doc/treeStore", () => {
  const store = (selector: (s: unknown) => unknown) => selector(mocks.state);
  store.getState = () => mocks.state;
  return { useDocTreeStore: store };
});
vi.mock("../../stores/authStore", () => ({
  useAuthStore: (selector: (s: unknown) => unknown) => selector({ account: mocks.account }),
}));
vi.mock("../pm/pmMembers", () => ({
  useResolvedMembers: () => [{ instance_id: "u-me", displayName: "尼古拉斯" }],
}));
vi.mock("./LibraryIconPicker", () => ({
  LibraryIconPicker: ({ value, disabled }: { value: string | null; disabled?: boolean }) => (
    <div data-testid="icon-picker" data-value={value ?? ""} data-disabled={String(!!disabled)} />
  ),
}));
vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({
    t: (key: string, vars?: Record<string, unknown>) =>
      vars ? `${key}(${Object.values(vars).join(",")})` : key,
  }),
}));

import { DocInfoCard } from "./DocInfoCard";

const library = {
  dir_id: "dir-lib",
  name: "研发",
  updated_at: "2026-03-04T10:00:00Z",
  deleted: false,
  creator: "u-me",
  icon: "icon-03",
  description: "工程文档",
};

const folder = {
  dir_id: "dir-sub",
  name: "设计",
  updated_at: "2026-03-05T10:00:00Z",
  deleted: false,
  creator: "u-me",
};

const file = {
  doc_id: "doc-1",
  name: "设计纪要",
  version: 3,
  created_at: "2026-03-01T10:00:00Z",
  updated_at: "2026-03-06T10:00:00Z",
  deleted: false,
  creator: "u-me",
  ext: null as string | null,
  file_size_bytes: 1536,
};

function arrange(overrides: Partial<typeof mocks.state>) {
  mocks.state.selectedNode = null;
  mocks.state.nodes = {
    root: { dir_id: "root", name: "root", path: "", files: [], dirs: [library] },
    "dir-lib": {
      dir_id: "dir-lib",
      name: "研发",
      path: "研发",
      files: [file],
      dirs: [folder],
    },
    // 子目录自己的列表：信息卡片的「条目数」只统计已加载的直接子项。
    "dir-sub": {
      dir_id: "dir-sub",
      name: "设计",
      path: "研发/设计",
      files: [file],
      dirs: [{ ...folder, dir_id: "dir-leaf", name: "草稿" }],
    },
  };
  mocks.state.error = null;
  mocks.state.loadDir = vi.fn(async () => true);
  mocks.state.renameDir = vi.fn(async () => true);
  mocks.state.updateLibrary = vi.fn(async () => true);
  mocks.state.renameDoc = vi.fn(async () => true);
  Object.assign(mocks.state, overrides);
}

describe("DocInfoCard", () => {
  it("没有选中项时给出提示，而不是空白卡片", () => {
    arrange({});
    render(<DocInfoCard />);
    expect(screen.getByText("doc.info.pickHint")).toBeTruthy();
  });

  it("文档库：图标位 + 名称 + 描述 + 所有者，且可编辑", () => {
    arrange({ selectedNode: { kind: "dir", id: "dir-lib", name: "研发" } });
    render(<DocInfoCard />);

    const picker = screen.getByTestId("icon-picker");
    expect(picker.getAttribute("data-value")).toBe("icon-03");
    expect(picker.getAttribute("data-disabled")).toBe("false");
    expect(screen.getByText("研发")).toBeTruthy();
    expect(screen.getByText("工程文档")).toBeTruthy();
    expect(screen.getByText("尼古拉斯")).toBeTruthy();
    // 名称与描述各有一个铅笔。
    expect(screen.getByLabelText("doc.info.editName")).toBeTruthy();
    expect(screen.getByLabelText("doc.info.editDescription")).toBeTruthy();
    expect(screen.queryByText("doc.info.readOnly")).toBeNull();
  });

  it("不是创建者时只读：没有铅笔，有说明，也不是 admin 就打不开图标位", () => {
    arrange({
      selectedNode: { kind: "dir", id: "dir-lib", name: "研发" },
      nodes: {
        root: {
          dir_id: "root",
          name: "root",
          path: "",
          files: [],
          dirs: [{ ...library, creator: "u-someone-else" }],
        },
      },
    });
    render(<DocInfoCard />);

    expect(screen.queryByLabelText("doc.info.editName")).toBeNull();
    expect(screen.queryByLabelText("doc.info.editDescription")).toBeNull();
    expect(screen.getByText("doc.info.readOnly")).toBeTruthy();
    expect(screen.getByTestId("icon-picker").getAttribute("data-disabled")).toBe("true");
  });

  it("目录：路径与条目数走已加载的树，改名调 renameDir(id, parentId, 新名)", async () => {
    arrange({ selectedNode: { kind: "dir", id: "dir-sub", name: "设计" } });
    render(<DocInfoCard />);

    expect(screen.getByText("研发/设计")).toBeTruthy();
    expect(screen.getByText("doc.info.contentsValue(1,1)")).toBeTruthy();

    fireEvent.click(screen.getByLabelText("doc.info.editName"));
    const input = screen.getByLabelText("doc.info.editName") as HTMLInputElement;
    fireEvent.change(input, { target: { value: "架构设计" } });
    fireEvent.keyDown(input, { key: "Enter" });

    expect(mocks.state.renameDir).toHaveBeenCalledWith("dir-sub", "dir-lib", "架构设计");
  });

  it("文件：大小 / 类型 / 版本都来自节点元数据", () => {
    arrange({ selectedNode: { kind: "doc", id: "doc-1", name: "设计纪要" } });
    render(<DocInfoCard />);

    expect(screen.getByText("1.5 KB")).toBeTruthy();
    expect(screen.getByText("doc.info.markdown")).toBeTruthy();
    expect(screen.getByText("v3")).toBeTruthy();
  });

  it("改名失败时错误显示在卡片里，而不是只留在侧栏 toast", async () => {
    arrange({
      selectedNode: { kind: "dir", id: "dir-sub", name: "设计" },
      renameDir: vi.fn(async () => {
        mocks.state.error = "forbidden";
        return false;
      }),
    });
    render(<DocInfoCard />);

    fireEvent.click(screen.getByLabelText("doc.info.editName"));
    const input = screen.getByLabelText("doc.info.editName") as HTMLInputElement;
    fireEvent.change(input, { target: { value: "新名字" } });
    fireEvent.keyDown(input, { key: "Enter" });

    expect(await screen.findByRole("alert")).toBeTruthy();
    expect(screen.getByRole("alert").textContent).toBe("forbidden");
  });
});
