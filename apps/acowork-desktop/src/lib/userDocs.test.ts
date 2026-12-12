/**
 * 用户文档区显示策略的四条不变量。
 *
 * 这些断言保护的不是「有没有渲染」，而是三处容易漂移的语义：`我的文档` 是
 * 别名不是新节点（dir_id 必须是真实的）、复制路径必须给真实路径、平台节点
 * 不允许结构操作、以及合成不改变无关节点的对象身份（树被 memo 消费）。
 */

import { describe, expect, it } from "vitest";
import type {
    DirMeta,
    DocTreeNode,
    ProjectDocsView,
    UserDocsView,
    WorkflowDocsView,
} from "./doc-types";
import {
    LIBRARY_LABEL_KEYS,
    MY_DOCS_LABEL,
    composeRootDirs,
    isPlatformNode,
    libraryLabelsFrom,
    mergeUserDocsIntoRoot,
    myDocsRootEntry,
    dirLabel,
    projectRootEntries,
    workflowRootEntries,
    realPathOf,
} from "./userDocs";

const home: DirMeta = {
    dir_id: "dir-home-alice",
    name: "u-alice",
    updated_at: "2026-01-01T00:00:00Z",
    deleted: false,
    kind: "user_home",
};

const container: DirMeta = {
    dir_id: "dir-user-docs",
    name: "Documents",
    updated_at: "2026-01-01T00:00:00Z",
    deleted: false,
    kind: "user_docs",
};

const ownLibrary: DirMeta = {
    dir_id: "dir-team",
    name: "研发",
    updated_at: "2026-01-01T00:00:00Z",
    deleted: false,
};

function view(overrides: Partial<UserDocsView> = {}): UserDocsView {
    return { library: null, home, home_path: "Documents/u-alice", ...overrides };
}

const projectContainer: DirMeta = {
    dir_id: "dir-project-docs",
    name: "Projects",
    updated_at: "2026-01-01T00:00:00Z",
    deleted: false,
    kind: "project_docs",
};

const projectDir: DirMeta = {
    dir_id: "dir-p-1a2b3c",
    name: "p-1a2b3c",
    updated_at: "2026-01-01T00:00:00Z",
    deleted: false,
    kind: "project_dir",
};

function projectView(overrides: Partial<ProjectDocsView> = {}): ProjectDocsView {
    return {
        library: null,
        projects: [
            {
                project_id: "p-1a2b3c",
                // 服务端把 PM 推来的标题存在 `display_name` 上，目录名仍是 id。
                dir: { ...projectDir, display_name: "ACowork" },
                path: "Projects/p-1a2b3c",
            },
        ],
        ...overrides,
    };
}

const workflowContainer: DirMeta = {
    dir_id: "dir-workflow-docs",
    name: "Workflows",
    updated_at: "2026-01-01T00:00:00Z",
    deleted: false,
    kind: "workflow_docs",
};

const workflowDir: DirMeta = {
    dir_id: "dir-w-d3e1a502",
    name: "w-d3e1a502",
    updated_at: "2026-01-01T00:00:00Z",
    deleted: false,
    kind: "workflow_dir",
};

function workflowView(overrides: Partial<WorkflowDocsView> = {}): WorkflowDocsView {
    return {
        library: null,
        workflows: [
            {
                workflow_id: "w-d3e1a502",
                dir: { ...workflowDir, display_name: "Weekly Sync" },
                path: "Workflows/w-d3e1a502",
            },
        ],
        ...overrides,
    };
}

function rootNode(dirs: DirMeta[]): DocTreeNode {
    return { dir_id: "root", name: "root", path: "", files: [], dirs };
}

const LABELS = libraryLabelsFrom((key) => key);

describe("myDocsRootEntry", () => {
    it("keeps the real dir_id and only renames the display label", () => {
        const entry = myDocsRootEntry(view());
        expect(entry?.dir_id).toBe(home.dir_id);
        expect(entry?.name).toBe(MY_DOCS_LABEL);
        // 真实节点不被改写：容器内那份仍然叫 u-alice。
        expect(home.name).toBe("u-alice");
    });

    it("is absent when the caller has no account", () => {
        expect(myDocsRootEntry({ library: null, home: null, home_path: null })).toBeNull();
        expect(myDocsRootEntry(null)).toBeNull();
    });
});

describe("composeRootDirs", () => {
    it("pins 我的文档 above the user's own libraries", () => {
        const dirs = composeRootDirs([ownLibrary], view());
        expect(dirs.map((d) => d.name)).toEqual([MY_DOCS_LABEL, "研发"]);
    });

    it("keeps the container for an admin, with 我的文档 still pinned first", () => {
        // 管理员也是用户：容器作为服务端返回的库留在列表里，位置在置顶项之后。
        const admin = composeRootDirs([container], view({ library: container }));
        expect(admin.map((d) => d.name)).toEqual([MY_DOCS_LABEL, "Documents"]);
    });

    it("never duplicates a personal directory already present at root", () => {
        const dirs = composeRootDirs([home, ownLibrary], view());
        expect(dirs.filter((d) => d.dir_id === home.dir_id)).toHaveLength(1);
    });
});

describe("mergeUserDocsIntoRoot", () => {
    it("returns the same object when nothing changes (identity-preserving)", () => {
        const node = rootNode([ownLibrary]);
        const merged = mergeUserDocsIntoRoot(
            node,
            { library: null, home: null, home_path: null },
            "root",
        );
        expect(merged).toBe(node);
    });

    it("leaves non-root nodes untouched", () => {
        const inner: DocTreeNode = {
            dir_id: "dir-team",
            name: "研发",
            path: "研发",
            files: [],
            dirs: [],
        };
        expect(mergeUserDocsIntoRoot(inner, view(), "root")).toBe(inner);
    });

    it("injects the pinned entry into the root node", () => {
        const merged = mergeUserDocsIntoRoot(rootNode([ownLibrary]), view(), "root");
        expect(merged.dirs[0].name).toBe(MY_DOCS_LABEL);
        expect(merged.dirs[0].dir_id).toBe(home.dir_id);
        expect(merged.dirs).toHaveLength(2);
    });
});

describe("realPathOf", () => {
    it("answers the真实 path for 我的文档, the tree path for everything else", () => {
        expect(realPathOf({ dir_id: home.dir_id }, view())).toBe("Documents/u-alice");
        expect(realPathOf({ dir_id: ownLibrary.dir_id, path: "研发" }, view())).toBe("研发");
    });

    it("is null when the node has no path at all", () => {
        expect(realPathOf({ dir_id: "dir-x" }, view())).toBeNull();
    });
});

describe("projectRootEntries", () => {
    it("renames the directory to the project title but keeps the real path", () => {
        const [entry] = projectRootEntries(projectView());
        expect(entry.name).toBe("ACowork");
        // 身份与路径都不动：目录名必须还是 project_id，否则已落地的
        // doc_refs（`Projects/<id>/...`）全部失效。
        expect(entry.dir_id).toBe(projectDir.dir_id);
        expect(realPathOf(entry, view())).toBe("Projects/p-1a2b3c");
    });

    it("falls back to the project id when the title is unknown", () => {
        const [entry] = projectRootEntries(
            projectView({
                projects: [{ project_id: "p-1a2b3c", dir: projectDir, path: "Projects/p-1a2b3c" }],
            }),
        );
        expect(entry.name).toBe("p-1a2b3c");
    });

    // admin 看到的是服务端给的子目录，`name` 仍是 project_id —— 行 / 面包屑
    // 的显示标签统一走 dirLabel，合成路径与树内路径不会出现两种口径。
    it("dirLabel prefers the title and never the id", () => {
        expect(dirLabel({ name: "p-1a2b3c", display_name: "ACowork" })).toBe("ACowork");
        expect(dirLabel({ name: "p-1a2b3c", display_name: null })).toBe("p-1a2b3c");
        expect(dirLabel({ name: "研发" })).toBe("研发");
    });

    it("dirLabel prefers platform i18n labels by kind when provided", () => {
        expect(dirLabel(container, LABELS)).toBe(LIBRARY_LABEL_KEYS.user_docs);
        expect(dirLabel(projectContainer, LABELS)).toBe(LIBRARY_LABEL_KEYS.project_docs);
        expect(dirLabel(workflowContainer, LABELS)).toBe(LIBRARY_LABEL_KEYS.workflow_docs);
        // 没有 labels 时退回路径段名（ASCII 常量）。
        expect(dirLabel(container)).toBe("Documents");
        // 个人根层必须跟注入的 mineLabel，不能吃烤死的中文名。
        expect(dirLabel(home, LABELS, "My Documents")).toBe("My Documents");
        expect(dirLabel(home, LABELS)).toBe(home.name);
    });

    it("composes nothing for an admin (the container is already at root)", () => {
        expect(projectRootEntries(projectView({ library: projectContainer }))).toEqual([]);
        expect(projectRootEntries(null)).toEqual([]);
    });

    it("lands in the root list ahead of the user's own libraries", () => {
        const dirs = composeRootDirs(
            [ownLibrary],
            view(),
            projectRootEntries(projectView()),
        );
        expect(dirs.map((d) => d.name)).toEqual([MY_DOCS_LABEL, "ACowork", "研发"]);
    });
});

describe("workflowRootEntries", () => {
    it("renames the directory to the workflow title but keeps the real path", () => {
        const [entry] = workflowRootEntries(workflowView());
        expect(entry.name).toBe("Weekly Sync");
        expect(entry.dir_id).toBe(workflowDir.dir_id);
        expect(realPathOf(entry, view())).toBe("Workflows/w-d3e1a502");
    });

    it("composes nothing for an admin (the container is already at root)", () => {
        expect(workflowRootEntries(workflowView({ library: workflowContainer }))).toEqual([]);
        expect(workflowRootEntries(null)).toEqual([]);
    });

    it("lands in the root list with project dirs ahead of own libraries", () => {
        const dirs = composeRootDirs(
            [ownLibrary],
            view(),
            projectRootEntries(projectView()),
            workflowRootEntries(workflowView()),
        );
        expect(dirs.map((d) => d.name)).toEqual([
            MY_DOCS_LABEL,
            "ACowork",
            "Weekly Sync",
            "研发",
        ]);
    });

    it("pins shared shelves ahead of user libraries even when the server lists them later", () => {
        const dirs = composeRootDirs(
            [ownLibrary, workflowContainer, projectContainer],
            view(),
            [],
            [],
        );
        expect(dirs.map((d) => d.kind ?? d.name)).toEqual([
            "user_home",
            "project_docs",
            "workflow_docs",
            "研发",
        ]);
    });
});

describe("isPlatformNode", () => {
    it("flags the container and a personal home, nothing else", () => {
        expect(isPlatformNode(container)).toBe(true);
        expect(isPlatformNode(home)).toBe(true);
        expect(isPlatformNode(ownLibrary)).toBe(false);
        expect(isPlatformNode({ kind: null })).toBe(false);
        expect(isPlatformNode(null)).toBe(false);
    });

    it("flags the project container and a project directory", () => {
        expect(isPlatformNode(projectContainer)).toBe(true);
        expect(isPlatformNode(projectDir)).toBe(true);
    });

    it("flags the workflow container and a workflow directory", () => {
        expect(isPlatformNode(workflowContainer)).toBe(true);
        expect(isPlatformNode(workflowDir)).toBe(true);
    });
});
