/**
 * 平台文档区的显示策略 —— 纯函数，一处实现（`我的文档` / 项目目录）。
 *
 * 服务端给出的事实是三个可能为空的节点（`GET /api/doc/user-docs`）：容器
 * 库、个人目录、个人目录的真实路径。**怎么在根目录显示**是前端策略，而策略
 * 只能有一份，否则 sidebar / 面包屑 / 目标选择器会各自漂移：
 *
 * | 身份 | 根目录看到 | 说明 |
 * |------|-----------|------|
 * | admin | `用户文档库`（真实库） | 容器可见，逐账号目录在库内 |
 * | user  | `我的文档`（个人目录） | 容器对普通用户不可见 |
 * | 无账号 | 无用户文档区 | 本地单用户模式，维持旧形态 |
 *
 * 关键约定：`我的文档` 是**渲染层别名**——它的 `dir_id` 就是个人目录的真实
 * id，「复制路径」/绑定文件用的是 `home_path`（`用户文档库/u-alice`），不是
 * UI 文案。所以这里只改显示，不改身份。
 *
 * 项目文档库（`GET /api/doc/project-docs`）用的是同一套规则，同一份策略：
 *
 * | 身份 | 根目录看到 | 说明 |
 * |------|-----------|------|
 * | admin | `项目管理`（真实库） | 容器可见，`<project_id>` 目录在库内 |
 * | user  | 自己的项目（显示项目名） | 容器 admin-only，项目目录摆到根上 |
 *
 * 项目目录的 `path` 恒为真实路径 `项目管理/<project_id>`（目录名就是 id，
 * 重命名项目不会打破已落地的 `doc_refs`），只有**显示名**换成了项目名。
 */
import type { DirMeta, DocTreeNode, ProjectDocsView, UserDocsView } from "./doc-types";

/** 个人目录在根目录的显示名。UI 文案的唯一来源。 */
export const MY_DOCS_LABEL = "我的文档";

/**
 * 把个人目录包成一条「库级」根条目（显示名为 `我的文档`）。
 *
 * 复制而不是改写原对象：同一个 `dir_id` 在树里可能同时以「容器子项」的
 * 身份存在（admin 视图里它就在 `用户文档库` 下），两份渲染各自持有自己的
 * 名字，互不污染。
 */
export function myDocsRootEntry(
    view: UserDocsView | null | undefined,
    label: string = MY_DOCS_LABEL,
): DirMeta | null {
    const home = view?.home;
    if (!home) return null;
    return { ...home, name: label, kind: "user_home" };
}

/**
 * 项目目录在根层的合成条目。
 *
 * 只有**看不到** `项目管理` 容器的调用者（非 admin）才需要合成：容器的 ACL
 * 是 admin-only，普通成员的根层里本没有这一层，于是把他有权访问的项目目录
 * 直接摆到根上（显示名 = 项目名，`path` = 真实路径 `项目管理/<pid>`），与
 * `我的文档` 顶替个人目录是同一个套路。
 *
 * admin 返回空数组：他能看到容器本体，项目目录老老实实待在库里。
 *
 * 显示名取服务端给的 `display_name`（PM 推标题时写的），没有就退回目录名
 * （即 `project_id`）—— 宁可显示 id，也不显示一个猜出来的名字。
 */
export function dirLabel(dir: Pick<DirMeta, "name" | "display_name">): string {
    return dir.display_name ?? dir.name;
}

export function projectRootEntries(
    view: ProjectDocsView | null | undefined,
): DirMeta[] {
    if (!view || view.library) return [];
    return view.projects.map(({ dir, path }) => ({
        ...dir,
        name: dirLabel(dir),
        path,
    }));
}

/**
 * 根目录的最终条目 = 服务端返回的可见文档库 + 置顶的个人目录 + 项目目录。
 *
 * 服务端已经给出的条目（admin 的 `用户文档库` / `项目管理`）一个都不能重复：
 * 合成只补「服务端因为 ACL 没给、但用户有权进」的那几条。
 */
export function composeRootDirs(
    serverDirs: readonly DirMeta[],
    view: UserDocsView | null | undefined,
    projectDirs: readonly DirMeta[] = [],
    label: string = MY_DOCS_LABEL,
): DirMeta[] {
    const extra = [myDocsRootEntry(view, label), ...projectDirs].filter(
        (d): d is DirMeta => !!d && !serverDirs.some((s) => s.dir_id === d.dir_id),
    );
    return extra.length ? [...extra, ...serverDirs] : [...serverDirs];
}

/**
 * 把一个**已加载的**根节点替换成合成后的形态；非根目录原样返回。
 *
 * 这是树缓存唯一的注入点：sidebar / 面包屑 / 概览 / 目标选择器都读
 * `nodes[root]`，所以只在这里补一次，任何组件都不需要知道「我的文档」。
 */
export function mergeUserDocsIntoRoot(
    node: DocTreeNode,
    view: UserDocsView | null | undefined,
    rootDirId: string,
    projectDirs: readonly DirMeta[] = [],
    label: string = MY_DOCS_LABEL,
): DocTreeNode {
    if (node.dir_id !== rootDirId) return node;
    const dirs = composeRootDirs(node.dirs, view, projectDirs, label);
    if (dirs.length === node.dirs.length && dirs.every((d, i) => d === node.dirs[i])) {
        // 身份不变 → 不产生新对象：树节点被 memo 消费，无关的 identity
        // 变化会让整棵根列表重渲染（ADR: identity-preserving store updates）。
        return node;
    }
    return { ...node, dirs };
}

/**
 * 复制路径 / 绑定文件用的真实路径。个人目录的真实路径来自服务端
 * （`home_path`），其余节点由树的 `path` 字段给出。
 */
export function realPathOf(
    entry: { dir_id: string; path?: string | null },
    view: UserDocsView | null | undefined,
): string | null {
    if (view?.home && view.home.dir_id === entry.dir_id && view.home_path) {
        return view.home_path;
    }
    // 根层的普通库没有 `path`（服务端不为根子项给路径），调用方回退到库名。
    return entry.path ?? null;
}

/**
 * 平台节点（用户文档库容器 / 某人的个人目录）不允许用户做结构操作：改名、
 * 移动、复制、删除都会破坏「一个账号一个目录」的不变量与已绑定的路径，服务端
 * 一律 403。前端据此隐藏入口，而不是让用户点了再看错误。
 */
export function isPlatformNode(meta: Pick<DirMeta, "kind"> | null | undefined): boolean {
    const kind = meta?.kind ?? "standard";
    return (
        kind === "user_docs" ||
        kind === "user_home" ||
        kind === "project_docs" ||
        kind === "project_dir"
    );
}