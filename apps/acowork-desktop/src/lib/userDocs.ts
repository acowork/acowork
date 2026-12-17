/**
 * 平台文档区的显示策略 —— 纯函数，一处实现（`我的文档` / 项目 / 工作流目录）。
 *
 * 名字分三层：`kind` = 身份、路径段 = ASCII 常量（`Documents` / `Projects` /
 * `Workflows`）、显示标签 = 前端按 kind / 合成入口取 i18n。策略只能有一份，
 * 否则 sidebar / 面包屑 / 目标选择器会各自漂移：
 *
 * | 身份 | 根目录看到 | 说明 |
 * |------|-----------|------|
 * | admin | `Documents` / `Projects` / `Workflows` | 容器可见；显示标签走 i18n |
 * | user  | `我的文档` + `Projects` / `Workflows` | Documents 仍 admin-only；共享货架 View 开放 |
 * | 无账号 | 无用户文档区 | 本地单用户模式，维持旧形态 |
 *
 * 关键约定：`我的文档` 是**渲染层别名**——它的 `dir_id` 就是个人目录的真实
 * id，「复制路径」/绑定文件用的是 `home_path`（`Documents/u-alice`），不是
 * UI 文案。平台容器标签走 `LIBRARY_LABEL_KEYS`，**不要**写回 `display_name`。
 *
 * `Projects` / `Workflows` 对所有登录用户可见（服务端 View 旁路），子目录仍按
 * roster ACL 过滤；只有 `Documents` 继续对普通用户隐藏、改由「我的文档」合成。
 *
 * 子目录 `path` 恒为真实路径 `Projects/<project_id>` / `Workflows/<workflow_id>`
 * （目录名就是 id，重命名不会打破已落地的 `doc_refs`），只有**显示名**换成标题。
 */
import type {
    DirMeta,
    DocTreeNode,
    ProjectDocsView,
    UserDocsView,
    WorkflowDocsView,
} from "./doc-types";

/** 平台容器 kind → i18n key（显示标签，不写进路径 / display_name）。 */
export const LIBRARY_LABEL_KEYS = {
    user_favorites: "doc.library.favorites",
    user_docs: "doc.library.userDocs",
    project_docs: "doc.library.projects",
    workflow_docs: "doc.library.workflows",
} as const;

/** 个人根层合成入口的 i18n key（与 `user_docs` 容器 key 分开，见计划 D8）。 */
export const MINE_LABEL_KEY = "doc.library.mine";

export type PlatformLibraryKind = keyof typeof LIBRARY_LABEL_KEYS;

/** kind → 已翻译的显示标签；未传 / 缺项时 `dirLabel` 回退到 `display_name ?? name`。 */
export type LibraryLabelMap = Partial<Record<PlatformLibraryKind, string>>;

/** 用 `t()` 解出平台容器标签表（纯数据，可测）。 */
export function libraryLabelsFrom(t: (key: string) => string): Record<PlatformLibraryKind, string> {
    return {
        user_favorites: t(LIBRARY_LABEL_KEYS.user_favorites),
        user_docs: t(LIBRARY_LABEL_KEYS.user_docs),
        project_docs: t(LIBRARY_LABEL_KEYS.project_docs),
        workflow_docs: t(LIBRARY_LABEL_KEYS.workflow_docs),
    };
}

/**
 * 个人目录在根目录的显示名默认值 —— 仅测试 / 无 i18n 注入时的兜底。
 * UI 调用处应传 `t(MINE_LABEL_KEY)`。
 */
export const MY_DOCS_LABEL = "我的文档";

/**
 * 把个人目录包成一条「库级」根条目（显示名为 `我的文档`）。
 *
 * 复制而不是改写原对象：同一个 `dir_id` 在树里可能同时以「容器子项」的
 * 身份存在（admin 视图里它就在 `Documents` 下），两份渲染各自持有自己的
 * 名字，互不污染。
 */
export function myDocsRootEntry(
    view: UserDocsView | null | undefined,
    label: string = MY_DOCS_LABEL,
): DirMeta | null {
    const home = view?.home;
    if (!home) return null;
    return { ...home, name: label, kind: "user_home", mine: true };
}

/**
 * 目录显示标签。
 *
 * - 个人根层合成（`mine` 的 `user_home`）：`mineLabel`（`t(MINE_LABEL_KEY)`）——
 *   不要吃 store 里烤死的中文默认名，否则切英文仍显示「我的文档」。
 *   `Documents/u-alice` 也是 `user_home`，但那是**某个账号**的个人目录，
 *   不是「我的」：它的名字走 `display_name`（账号名，见
 *   {@link withUserHomeNames}），拿不到就退回账号 id —— 绝不能也显示成
 *   「我的文档」，那样容器里每一行都长一样。
 * - 平台容器（`user_docs` / `project_docs` / `workflow_docs`）：优先用
 *   `labels[kind]`（调用方用 `libraryLabelsFrom(t)` 注入）；
 * - 其余：`display_name ?? name`（项目/工作流标题，或普通库名）。
 *
 * 不把 i18n 写回 `display_name` —— 切语言要立刻生效，标签也不是数据。
 */
export function dirLabel(
    dir: Pick<DirMeta, "name" | "display_name" | "kind" | "mine">,
    labels?: LibraryLabelMap,
    mineLabel?: string,
): string {
    const kind = dir.kind;
    if (kind === "user_home" && dir.mine && mineLabel) return mineLabel;
    if (
        labels &&
        (kind === "user_docs" ||
            kind === "user_favorites" ||
            kind === "project_docs" ||
            kind === "workflow_docs")
    ) {
        const mapped = labels[kind];
        if (mapped) return mapped;
    }
    return dir.display_name ?? dir.name;
}

/**
 * 把平台个人目录（`Documents/<user_id>`）的显示名换成账号名字。
 *
 * 目录名恒为账号 id —— 路径要可推导，服务端也按 `kind + name` 认身份，所以
 * 只换 `display_name`（与项目/工作流目录同一条路子）。查不到名字（账号停用 /
 * 花名册还没到）就原样返回，渲染退回账号 id，而不是猜一个名字。
 *
 * 无变化时返回同一个对象：树节点被 memo 消费。
 */
export function withUserHomeNames(
    tree: DocTreeNode,
    names: Readonly<Record<string, string>>,
): DocTreeNode {
    if (!hasUserHomeDirs(tree)) return tree;
    let changed = false;
    const dirs = tree.dirs.map((d) => {
        if (d.kind !== "user_home" || d.mine) return d;
        const name = names[d.name];
        if (!name || d.display_name === name) return d;
        changed = true;
        return { ...d, display_name: name };
    });
    return changed ? { ...tree, dirs } : tree;
}

/** 这一层里有没有**别人的**个人目录（`mine` 的根层别名不算）。 */
export function hasUserHomeDirs(tree: DocTreeNode): boolean {
    return tree.dirs.some((d) => d.kind === "user_home" && !d.mine);
}

/**
 * 项目目录在根层的合成条目（兜底）。
 *
 * 正常路径下服务端对 `Projects` 开放 View，`view.library` 有值 → 返回空，
 * 项目目录待在货架里。只有拿不到容器（旧服务 / 异常 ACL）时才把有权访问的
 * 项目目录摆到根上，避免整片空白。
 *
 * 显示名取服务端给的 `display_name`（PM 推标题时写的），没有就退回目录名
 * （即 `project_id`）—— 宁可显示 id，也不显示一个猜出来的名字。
 */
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
 * 工作流目录在根层的合成条目（兜底）—— 与 {@link projectRootEntries} 同形。
 */
export function workflowRootEntries(
    view: WorkflowDocsView | null | undefined,
): DirMeta[] {
    if (!view || view.library) return [];
    return view.workflows.map(({ dir, path }) => ({
        ...dir,
        name: dirLabel(dir),
        path,
    }));
}

/**
 * 根目录置顶顺序：我的文档 → 用户文档 → 项目管理 → 工作流，其余保持服务端顺序。
 *
 * `user_home` / `user_docs` 通常不会同时出现在成员视图；admin 可能两者都有
 * （容器 + 合成的个人入口），仍按这个固定序排。
 */
function rootPinRank(kind: DirMeta["kind"]): number | null {
    switch (kind) {
        case "user_home":
            return 0;
        case "user_docs":
            return 1;
        case "project_docs":
            return 2;
        case "workflow_docs":
            return 3;
        default:
            return null;
    }
}

/**
 * 根目录的最终条目 = 置顶平台区 + 其余可见文档库。
 *
 * 服务端已经给出的条目（`Documents` / `Projects` / `Workflows`）一个都不能重复：
 * 合成只补「服务端因为 ACL 没给、但用户有权进」的那几条；再按
 * {@link rootPinRank} 把平台货架钉在前几位。
 */
export function composeRootDirs(
    serverDirs: readonly DirMeta[],
    view: UserDocsView | null | undefined,
    projectDirs: readonly DirMeta[] = [],
    workflowDirs: readonly DirMeta[] = [],
    label: string = MY_DOCS_LABEL,
): DirMeta[] {
    const extra = [myDocsRootEntry(view, label), ...projectDirs, ...workflowDirs].filter(
        (d): d is DirMeta => !!d && !serverDirs.some((s) => s.dir_id === d.dir_id),
    );
    const combined = extra.length ? [...extra, ...serverDirs] : [...serverDirs];
    const pins: (DirMeta | undefined)[] = [];
    const rest: DirMeta[] = [];
    for (const d of combined) {
        const rank = rootPinRank(d.kind);
        if (rank === null) {
            rest.push(d);
            continue;
        }
        if (pins[rank]) {
            // Same kind twice should not happen; keep the first, park the rest.
            rest.push(d);
            continue;
        }
        pins[rank] = d;
    }
    return [...pins.filter((d): d is DirMeta => !!d), ...rest];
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
    workflowDirs: readonly DirMeta[] = [],
    label: string = MY_DOCS_LABEL,
): DocTreeNode {
    if (node.dir_id !== rootDirId) return node;
    const dirs = composeRootDirs(node.dirs, view, projectDirs, workflowDirs, label);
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
 * 平台节点（Documents / Projects / Workflows 容器及其子目录）不允许用户做
 * 结构操作：改名、移动、复制、删除都会破坏不变量与已绑定的路径，服务端一律
 * 403。前端据此隐藏入口，而不是让用户点了再看错误。
 */
export function isPlatformNode(meta: Pick<DirMeta, "kind"> | null | undefined): boolean {
    const kind = meta?.kind ?? "standard";
    return (
        kind === "user_docs" ||
        kind === "user_home" ||
        kind === "user_favorites" ||
        kind === "project_docs" ||
        kind === "project_dir" ||
        kind === "workflow_docs" ||
        kind === "workflow_dir"
    );
}
