/**
 * useDocTreeStore — doc 目录树状态 + 文档/目录 CRUD 协调。
 *
 * 目录树 = 按需加载：`nodes[dirId]` 缓存每目录的直接子项
 * （`GET /api/tree?dir_id=`，服务端 TreeNode 非递归）。展开未加载目录时
 * 拉取该层；结构变更（新建/改名/删除）成功后统一 `refreshDir` 重拉父层，
 * 保证与服务端一致（doc 树以文件系统为真相，不做本地乐观 patch）。
 *
 * 选中态：`openDocId` 驱动右侧编辑器；删除当前打开文档时自动清空。
 * `selectedNode` 记录树中最后被点击的节点（目录或文档），驱动右侧
 * 设置面板的权限卡片（设计 §9）。
 */

import { create } from "zustand";
import * as docApi from "../../lib/doc-api";
import { log } from "../../lib/logger";
import i18n from "../../i18n";
import { mergeIfChanged } from "../../lib/identityPatch";
import { DOC_ROOT_DIR_ID } from "../../lib/doc-types";
import type {
  CreateLibraryInput,
  DirMeta,
  DocMeta,
  DocTreeNode,
  UpdateLibraryInput,
  UserDocsView,
} from "../../lib/doc-types";
import {
  hasUserHomeDirs,
  mergeUserDocsIntoRoot,
  projectRootEntries,
  withUserHomeNames,
  workflowRootEntries,
} from "../../lib/userDocs";
import { loadDirectory } from "../../lib/sessionInitiator";
import { useAuthStore } from "../authStore";
import { useDocEditorStore } from "./editorStore";
import { useFileEditorStore } from "../fileEditorStore";

/** 树中选中的节点（权限卡片的作用对象，设计 §9） */
export interface DocSelectedNode {
  kind: PermissionKindLike;
  id: string;
  name: string;
}

type PermissionKindLike = "doc" | "dir";

/** 一个上传文件的进度 / 取消 / 收尾钩子（界面用来挂进度 chip） */
export interface ImportFileHooks {
  /** 已上传的字节数（XHR upload.onprogress 的 loaded） */
  onProgress?: (sent: number) => void;
  /** 取消这次上传 */
  signal?: AbortSignal;
  /** 这个文件处理完了（成功、失败或重名跳过都调一次） */
  done?: () => void;
}

/** 与服务端 `parse_import_file_name` 同规则：basename 去掉最后一个扩展名。 */
function fileStem(fileName: string): string {
  const base = fileName.split(/[/\\]/).pop() ?? fileName;
  const dot = base.lastIndexOf(".");
  return dot > 0 ? base.slice(0, dot) : base;
}

/**
 * 目录里已经有同名条目了吗？镜像服务端唯一性规则：非 deleted 且 stem 相等
 * （`document_impl.rs` 的 `create` / `create_file`）。
 * `node` 未加载（undefined）时无从判断 → false，交给服务端兜底。
 */
export function isNameTaken(node: DocTreeNode | undefined, fileName: string): boolean {
  const stem = fileStem(fileName);
  return !!node?.files.some((f) => !f.deleted && f.name === stem);
}

interface DocTreeState {
  /** dir_id → 已加载直接子项 */
  nodes: Record<string, DocTreeNode>;
  /** dir_id → 展开 */
  expanded: Record<string, boolean>;
  /** dir_id → 首次/强制加载中 */
  loadingDirs: Record<string, boolean>;
  /** 最近一次结构操作错误（sidebar toast） */
  error: string | null;
  /** 根是否加载过 */
  rootReady: boolean;
  /**
   * 当前调用者的用户文档区（`GET /user-docs`）。`null` = 尚无账号身份
   * （本地单用户模式）或还没拉过 —— 两种都不显示 `我的文档`。
   */
  userDocs: UserDocsView | null;
  /** user-docs 拉取进行中/已完成标记，防重复请求 */
  userDocsLoaded: boolean;
  /**
   * 根层合成的项目目录（非 admin 才有）：显示名 = 项目名，`path` = 真实
   * 路径 `Projects/<project_id>`。空数组 = 无需合成（admin 看容器本体，或
   * 该调用者没有任何项目）。
   */
  projectRootDirs: DirMeta[];
  /** project-docs 拉取标记，防重复请求 */
  projectDocsLoaded: boolean;
  /**
   * 根层合成的工作流目录（非 admin 才有）：显示名 = 工作流标题，`path` =
   * 真实路径 `Workflows/<workflow_id>`。与 `projectRootDirs` 同构。
   */
  workflowRootDirs: DirMeta[];
  /** workflow-docs 拉取标记，防重复请求 */
  workflowDocsLoaded: boolean;
  /** `refreshVisible` 进行中（防 30s 轮询与手动点击打架） */
  refreshingVisible: boolean;
  /** 树中最后点击的节点（目录或文档）；权限卡片作用对象 */
  selectedNode: DocSelectedNode | null;
  /**
   * Center pane focus when no document is open:
   * `null` = All-libraries home; otherwise the library overview for that id.
   * Opening a document keeps the owning library here so breadcrumb "up"
   * returns to the overview instead of a blank home.
   */
  focusedLibraryId: string | null;
  /**
   * Optional folder inside `focusedLibraryId` shown as the center overview.
   * `null` = library root overview; set when the user opens a folder from
   * the overview or the tree (without opening a document).
   */
  focusedDirId: string | null;

  selectNode: (node: DocSelectedNode | null) => void;
  setFocusedLibrary: (libraryId: string | null) => void;
  setFocusedDir: (dirId: string | null) => void;

  loadDir: (dirId: string, opts?: { force?: boolean; offset?: number; limit?: number }) => Promise<boolean>;
  /**
   * 拉取 `/user-docs` 并把 `我的文档` 合成进根节点。
   *
   * 单独一个动作而不是塞进 `loadDir`：它回答的是「谁在看」，与「根里有什么」
   * 是两件事；身份变了（登录/退出）只要重跑这一个动作，树不需要整棵重建。
   */
  loadUserDocs: (opts?: { force?: boolean }) => Promise<void>;
  /**
   * 拉取 `/project-docs` 并把项目目录合成进根节点（与 `loadUserDocs` 同构，
   * 同一注入点）。
   *
   * 显示名来自服务端的 `display_name`（PM 在项目创建 / 重命名时推送的标题），
   * 一次请求就够 —— doc 视图不依赖 PM 服务的可用性。
   */
  loadProjectDocs: (opts?: { force?: boolean }) => Promise<void>;
  /**
   * 拉取 `/workflow-docs` 并把工作流目录合成进根节点（与 `loadProjectDocs`
   * 同构，同一注入点）。
   */
  loadWorkflowDocs: (opts?: { force?: boolean }) => Promise<void>;
  toggleDir: (dirId: string) => Promise<void>;
  expandDir: (dirId: string) => Promise<void>;
  collapseDir: (dirId: string) => void;
  refreshDir: (dirId: string) => Promise<boolean>;
  /**
   * 强制重拉所有已展开目录的子项 — 专给 30s 轮询和手动刷新按钮用。
   *
   * 为何不用 `refreshDir(root)`：TreeNode 是非递归的，mcp 工具如果往已
   * 展开的子目录（"研发"之类）加文件，刷根目录只更新根的 dirs/files 列表，
   * 子目录内部 cache 仍是旧的，用户在树里看到的还是旧内容。
   *
   * 折叠目录不刷：折叠的目录用户看不见内容，刷它浪费请求；用户展开时
   * `toggleDir` 仍按需拉取（cache 命中直接复用，符合既有约定）。
   */
  refreshVisible: () => Promise<void>;

  createDir: (parentDirId: string, name: string) => Promise<DirMeta | null>;

  /**
   * 新建文档库 = 在 root 下建一个带库元数据的节点。成功后刷新根层，让
   * 侧栏/库列表立刻出现新库；失败只记 error，不建半成品状态。
   */
  createLibrary: (input: CreateLibraryInput) => Promise<DirMeta | null>;
  /** 改文档库元数据（名称 / 图标 / 描述 / 群主）。成功后刷新根层。 */
  updateLibrary: (dirId: string, input: UpdateLibraryInput) => Promise<boolean>;
  renameDir: (dirId: string, parentDirId: string, newName: string) => Promise<boolean>;
  deleteDir: (dirId: string, parentDirId: string) => Promise<boolean>;

  createDoc: (parentDirId: string, title: string) => Promise<DocMeta | null>;
  /**
   * 上传文件到 `dirId`（本机选择 / 工作区导入共用）。
   *
   * 逐个提交，单个失败不影响其余（`error` 记第一条失败原因 → sidebar toast）
   * —— 用户一次选 5 个文件时，不该有 4 个成功却因为 1 个重名整批回滚。
   * `files` 已是 `File`/`Blob`（工作区来源由调用方先取字节再包成 File）。
   *
   * 同名先在这里判掉（`nodes[dirId]` 就是那份索引的镜像），不然一个同名的大
   * 文件要整包传完才被服务端拒（服务端 `import_doc` 先 `bytes()` 再查重）。
   *
   * `track` 每个文件调一次，拿进度回调 / 取消信号 / 收尾钩子 —— 界面用它挂
   * 「文件名 + 已传字节」的 chip（见 `components/common/uploadProgress`）。
   */
  importFiles: (
    dirId: string,
    files: File[],
    track?: (file: File) => ImportFileHooks,
  ) => Promise<DocMeta[]>;
  renameDoc: (docId: string, parentDirId: string, baseVersion: number, newTitle: string) => Promise<boolean>;
  deleteDoc: (docId: string, parentDirId: string) => Promise<boolean>;
  /**
   * 收藏 / 取消收藏（两向幂等）。成功后：编辑器里的红心状态跟着翻，并把已
   * 缓存的收藏夹节点丢掉 —— 下次进收藏夹重新分页拉取，计数与列表都是服务端
   * 的真相（收藏是链接，本地没有可乐观 patch 的副本）。
   */
  toggleFavorite: (docId: string, favorite: boolean) => Promise<boolean>;
  /**
   * 复制一个条目（文档 / 文件 / 目录连子树）到 `targetDirId`，`suffix` 是撞名时
   * 追加的词（由界面给，见 `doc-api.copyDoc`）。
   *
   * 源不需要刷新：复制不删东西。目标要展开 + 重拉，否则用户看不到刚复制出来的
   * 那一行（同 `importFiles`）。
   */
  copyEntry: (
    kind: PermissionKindLike,
    id: string,
    targetDirId: string,
    suffix: string,
  ) => Promise<boolean>;
  /** 移动一个条目到 `targetDirId`。源与目标都要重拉（一边少一行、一边多一行）。 */
  moveEntry: (
    kind: PermissionKindLike,
    id: string,
    sourceParentDirId: string,
    targetDirId: string,
  ) => Promise<boolean>;
  /** 展开目标目录并重拉它的子项（新建 / 复制 / 移动后的统一收尾）。 */
  revealCreated: (dirId: string) => Promise<void>;

  clearError: () => void;
  reset: () => void;
}

/**
 * `user_id → 账号名字` 表（账号目录 + 自己）。
 *
 * 账号目录 `GET /api/users/directory` 不含调用者自己，自己的名字取登录账号。
 * 走 `loadDirectory()` 的进程级缓存（chat 侧同一份），所以展开一次
 * `Documents` 只付一次网络；没有平台个人目录的层根本不会走到这里。
 *
 * ponytail: 名字随 directory 缓存活到本次进程结束，改账号显示名要重启才生效
 * （与 chat 侧同一笔账）。真要即时，就挂到已有的刷新门铃上。
 */
async function userHomeNames(tree: DocTreeNode): Promise<Record<string, string>> {
  if (!hasUserHomeDirs(tree)) return {};
  const names: Record<string, string> = {};
  const self = useAuthStore.getState().account;
  if (self?.user_id) names[self.user_id] = self.display_name || self.username;
  for (const u of await loadDirectory()) {
    names[u.user_id] = u.display_name || u.username;
  }
  return names;
}

export const useDocTreeStore = create<DocTreeState>((set, get) => ({
  nodes: {},
  expanded: { [DOC_ROOT_DIR_ID]: true },
  loadingDirs: {},
  error: null,
  rootReady: false,
  userDocs: null,
  userDocsLoaded: false,
  projectRootDirs: [],
  projectDocsLoaded: false,
  workflowRootDirs: [],
  workflowDocsLoaded: false,
  refreshingVisible: false,
  selectedNode: null,
  focusedLibraryId: null,
  focusedDirId: null,

  selectNode: (node) => set({ selectedNode: node }),
  setFocusedLibrary: (libraryId) => set({ focusedLibraryId: libraryId }),
  setFocusedDir: (dirId) => set({ focusedDirId: dirId }),

  loadDir: async (dirId, { force = false, offset, limit } = {}): Promise<boolean> => {
    // 收藏夹是服务端分页的虚拟目录：窗口变了就必须重拉，缓存按 dir_id 存
    // 一份「当前页」，不做多页缓存（切页本来就该看最新的收藏）。
    const paged = offset !== undefined && limit !== undefined;
    const cached = get().nodes[dirId];
    if (cached && !force && !paged) return true;
    if (get().loadingDirs[dirId]) return false;
    set((s) => ({ loadingDirs: { ...s.loadingDirs, [dirId]: true } }));
    try {
      const fetched = await docApi.getTree(
        dirId,
        paged ? { offset: offset!, limit: limit! } : undefined,
      );
      // `Documents/<user_id>` 这类平台个人目录：目录名是账号 id（路径要可推导），
      // 人能看懂的是人的名字。只在真有这类目录时才查一次花名册。
      const named = withUserHomeNames(fetched, await userHomeNames(fetched));
      set((s) => ({
        nodes: {
          ...s.nodes,
          // 根节点叠加 `我的文档`（渲染层别名，dir_id 不变）；非根节点原样
          // 返回同一个对象，memo 消费方不会因无关字段变化重渲染。
          [dirId]: mergeUserDocsIntoRoot(
            named,
            s.userDocs,
            DOC_ROOT_DIR_ID,
            s.projectRootDirs,
            s.workflowRootDirs,
          ),
        },
        loadingDirs: { ...s.loadingDirs, [dirId]: false },
        rootReady: s.rootReady || dirId === DOC_ROOT_DIR_ID,
      }));
      return true;
    } catch (e) {
      set((s) => ({ loadingDirs: { ...s.loadingDirs, [dirId]: false } }));
      log.warn(`[doc:tree] loadDir ${dirId} failed:`, e);
      return false;
    }
  },

  loadUserDocs: async ({ force = false } = {}) => {
    if (get().userDocsLoaded && !force) return;
    try {
      const view = await docApi.getUserDocs();
      set((s) => {
        const cachedRoot = s.nodes[DOC_ROOT_DIR_ID];
        return {
          userDocs: view,
          userDocsLoaded: true,
          nodes: cachedRoot
            ? {
                ...s.nodes,
                [DOC_ROOT_DIR_ID]: mergeUserDocsIntoRoot(
                  cachedRoot,
                  view,
                  DOC_ROOT_DIR_ID,
                  s.projectRootDirs,
                  s.workflowRootDirs,
                ),
              }
            : s.nodes,
        };
      });
    } catch (e) {
      // 无账号 / 服务未就绪都不是错误：保持无 `我的文档` 的旧形态即可。
      log.warn("[doc:tree] loadUserDocs failed:", e);
      set({ userDocsLoaded: true });
    }
  },

  loadProjectDocs: async ({ force = false } = {}) => {
    if (get().projectDocsLoaded && !force) return;
    try {
      const view = await docApi.getProjectDocs();
      const projectRootDirs = projectRootEntries(view);
      set((s) => {
        const cachedRoot = s.nodes[DOC_ROOT_DIR_ID];
        return {
          projectRootDirs,
          projectDocsLoaded: true,
          nodes: cachedRoot
            ? {
                ...s.nodes,
                [DOC_ROOT_DIR_ID]: mergeUserDocsIntoRoot(
                  cachedRoot,
                  s.userDocs,
                  DOC_ROOT_DIR_ID,
                  projectRootDirs,
                  s.workflowRootDirs,
                ),
              }
            : s.nodes,
        };
      });
      // Shared shelves come from the server tree (not root synthesis). A just-
      // provisioned `Projects` container is invisible until root is re-fetched.
      if (view.library) {
        await get().loadDir(DOC_ROOT_DIR_ID, { force: true });
      }
    } catch (e) {
      // doc 服务未就绪 / 无账号都不是错误：根目录维持没有项目区的形态。
      log.warn("[doc:tree] loadProjectDocs failed:", e);
      set({ projectDocsLoaded: true });
    }
  },

  loadWorkflowDocs: async ({ force = false } = {}) => {
    if (get().workflowDocsLoaded && !force) return;
    try {
      const view = await docApi.getWorkflowDocs();
      const workflowRootDirs = workflowRootEntries(view);
      set((s) => {
        const cachedRoot = s.nodes[DOC_ROOT_DIR_ID];
        return {
          workflowRootDirs,
          workflowDocsLoaded: true,
          nodes: cachedRoot
            ? {
                ...s.nodes,
                [DOC_ROOT_DIR_ID]: mergeUserDocsIntoRoot(
                  cachedRoot,
                  s.userDocs,
                  DOC_ROOT_DIR_ID,
                  s.projectRootDirs,
                  workflowRootDirs,
                ),
              }
            : s.nodes,
        };
      });
      // Same as project-docs: the `Workflows` shelf arrives via the server
      // tree. Without a force refresh, a container created during this resolve
      // never appears (and the fallback root synthesis would flatten titles).
      if (view.library) {
        await get().loadDir(DOC_ROOT_DIR_ID, { force: true });
      }
    } catch (e) {
      // doc 服务未就绪 / 无账号都不是错误：根目录维持没有工作流区的形态。
      log.warn("[doc:tree] loadWorkflowDocs failed:", e);
      set({ workflowDocsLoaded: true });
    }
  },

  refreshDir: (dirId) => get().loadDir(dirId, { force: true }),

  refreshVisible: async () => {
    // 单次刷新防重入：30s 轮询和手动按钮可能并发；`loadDir` 内部还有
    // `loadingDirs[dirId]` 二次防御，避免同一目录并发请求。
    if (get().refreshingVisible) return;
    set({ refreshingVisible: true });
    try {
      const ids = Object.keys(get().expanded).filter((id) => get().expanded[id]);
      await Promise.all(ids.map((id) => get().loadDir(id, { force: true })));
    } finally {
      set({ refreshingVisible: false });
    }
  },

  toggleDir: async (dirId) => {
    const isOpen = get().expanded[dirId];
    if (isOpen) {
      set((s) => ({ expanded: { ...s.expanded, [dirId]: false } }));
      return;
    }
    // 展开：先加载成功再置展开（失败保持折叠）
    const ok = await get().loadDir(dirId);
    if (ok) {
      set((s) => ({ expanded: { ...s.expanded, [dirId]: true } }));
    }
  },

  expandDir: async (dirId) => {
    if (get().expanded[dirId]) return;
    await get().toggleDir(dirId);
  },

  collapseDir: (dirId) => {
    set((s) => ({ expanded: { ...s.expanded, [dirId]: false } }));
  },

  createDir: async (parentDirId, name) => {
    try {
      const dir = await docApi.createDir({ parent_dir_id: parentDirId, name });
      // 展开父目录（若折叠）并刷新
      set((s) => ({ expanded: { ...s.expanded, [parentDirId]: true } }));
      await get().refreshDir(parentDirId);
      // 自动展开新目录
      set((s) => ({ expanded: { ...s.expanded, [dir.dir_id]: true } }));
      return dir;
    } catch (e) {
      log.warn("[doc:tree] createDir failed:", e);
      set({ error: e instanceof Error ? e.message : String(e) });
      return null;
    }
  },

  createLibrary: async (input) => {
    try {
      const lib = await docApi.createLibrary(input);
      // root 必须展开，否则新库在树里看不见；再强制重拉根层（服务端是真相）。
      set((s) => ({ expanded: { ...s.expanded, [DOC_ROOT_DIR_ID]: true } }));
      await get().refreshDir(DOC_ROOT_DIR_ID);
      return lib;
    } catch (e) {
      log.warn("[doc:tree] createLibrary failed:", e);
      set({ error: e instanceof Error ? e.message : String(e) });
      return null;
    }
  },

  updateLibrary: async (dirId, input) => {
    try {
      const meta = await docApi.updateLibrary(dirId, input);
      const sel = get().selectedNode;
      if (sel?.kind === "dir" && sel.id === dirId) {
        set({ selectedNode: { ...sel, name: meta.name } });
      }
      await get().refreshDir(DOC_ROOT_DIR_ID);
      return true;
    } catch (e) {
      log.warn("[doc:tree] updateLibrary failed:", e);
      set({ error: e instanceof Error ? e.message : String(e) });
      return false;
    }
  },

  renameDir: async (dirId, parentDirId, newName) => {
    try {
      await docApi.renameDir(dirId, { new_name: newName });
      const sel = get().selectedNode;
      if (sel?.kind === "dir" && sel.id === dirId) {
        set({ selectedNode: { ...sel, name: newName } });
      }
      await get().refreshDir(parentDirId);
      return true;
    } catch (e) {
      log.warn("[doc:tree] renameDir failed:", e);
      set({ error: e instanceof Error ? e.message : String(e) });
      return false;
    }
  },

  deleteDir: async (dirId, parentDirId) => {
    try {
      await docApi.deleteDir(dirId);
      // 目录级联删除（含其下所有文档）：移除该目录的展开态与缓存。
      // 选中节点在被删子树内 → 清空（权限卡片不能指向鬼魂节点）。遍历必须在
      // 删缓存之前进行：从 dirId 往下走才能覆盖全部已加载后代（树节点
      // 只有加载后才能被点击选中，缓存遍历足以判定命中）。
      // 同时关掉 FileEditorPanel 里已加载子树中的 doc tabs（右侧文档库打开的），
      // 与 docs 编辑器 closeDoc 对称；未加载进缓存的子孙仍只能靠后续保存 404。
      const sel = get().selectedNode;
      const doomedDocIds: string[] = [];
      {
        const stack = [dirId];
        let hit = sel?.kind === "dir" && sel.id === dirId;
        while (stack.length) {
          const id = stack.pop()!;
          const n = get().nodes[id];
          if (!n) continue;
          for (const f of n.files) {
            if (!f.deleted) doomedDocIds.push(f.doc_id);
            if (sel?.kind === "doc" && f.doc_id === sel.id) hit = true;
          }
          if (sel?.kind === "dir" && n.dirs.some((d) => d.dir_id === sel.id)) hit = true;
          n.dirs.forEach((d) => stack.push(d.dir_id));
        }
        if (hit) set({ selectedNode: null });
      }
      if (doomedDocIds.length > 0) {
        useFileEditorStore.getState().closeDocTabs(doomedDocIds);
      }
      // Docs workbench: if the open doc lived under this dir, close it too.
      const ed = useDocEditorStore.getState();
      if (ed.doc && doomedDocIds.includes(ed.doc.meta.doc_id)) {
        ed.closeDoc();
      }
      set((s) => {
        const expanded = { ...s.expanded };
        delete expanded[dirId];
        const nodes = { ...s.nodes };
        delete nodes[dirId];
        const focusedLibraryId =
          s.focusedLibraryId === dirId ? null : s.focusedLibraryId;
        const focusedDirId =
          s.focusedDirId === dirId
            ? null
            : s.focusedLibraryId === dirId
              ? null
              : s.focusedDirId;
        return { expanded, nodes, focusedLibraryId, focusedDirId };
      });
      await get().refreshDir(parentDirId);
      return true;
    } catch (e) {
      log.warn("[doc:tree] deleteDir failed:", e);
      set({ error: e instanceof Error ? e.message : String(e) });
      return false;
    }
  },

  createDoc: async (parentDirId, title) => {
    try {
      const meta = await docApi.createDoc({ parent_dir_id: parentDirId, title, content: "" });
      set((s) => ({ expanded: { ...s.expanded, [parentDirId]: true } }));
      await get().refreshDir(parentDirId);
      // 新建后自动在编辑器打开（dirty guard 由 editorStore.requestOpen 处理）
      // 打开默认是 preview，但空文档没有可读的东西 —— 新建即切到编辑。
      // ponytail: "blocked"（当前文档有未保存修改、等用户确认）时这篇新文档
      // 确认后仍落在 preview；罕见，点一下「编辑」即可。彻底做法是把 mode
      // 意图挂在 pendingOpenDocId 旁边，由 openDoc 落地时消费。
      const opened = await useDocEditorStore.getState().requestOpen(meta.doc_id);
      if (opened === "opened") useDocEditorStore.getState().setMode("edit");
      // 权限卡片跟随切换到新文档（设计 §9）
      set({ selectedNode: { kind: "doc", id: meta.doc_id, name: meta.name } });
      return meta;
    } catch (e) {
      log.warn("[doc:tree] createDoc failed:", e);
      set({ error: e instanceof Error ? e.message : String(e) });
      return null;
    }
  },

  importFiles: async (dirId, files, track) => {
    const created: DocMeta[] = [];
    let firstError: string | null = null;
    for (const file of files) {
      const hooks = track?.(file);
      try {
        if (isNameTaken(get().nodes[dirId], file.name)) {
          // 本地已有同名条目：直接报重名，不把这几十 MB 白传一遍。
          log.warn(`[doc:tree] importFiles ${file.name} skipped: name already exists`);
          firstError ??= i18n.t("doc.upload.nameExists", { name: file.name });
          continue;
        }
        created.push(await docApi.importDoc(dirId, file, hooks));
      } catch (e) {
        log.warn(`[doc:tree] importFiles ${file.name} failed:`, e);
        firstError ??= `${file.name}: ${e instanceof Error ? e.message : String(e)}`;
      } finally {
        hooks?.done?.();
      }
    }
    if (created.length > 0) {
      // 目标目录必须展开，否则用户看不到刚上传完的东西。
      set((s) => ({ expanded: { ...s.expanded, [dirId]: true } }));
      await get().refreshDir(dirId);
    }
    if (firstError) set({ error: firstError });
    return created;
  },

  renameDoc: async (docId, parentDirId, baseVersion, newTitle) => {
    try {
      const meta = await docApi.renameDoc(docId, baseVersion, newTitle);
      // 权限卡片跟随改名（id 不变，名字变了）
      const sel = get().selectedNode;
      if (sel?.kind === "doc" && sel.id === docId) {
        set({ selectedNode: { ...sel, name: newTitle } });
      }
      // FileEditorPanel tab (right-rail open) keeps its title / version in sync.
      useFileEditorStore.getState().patchDocTabMeta(docId, {
        name: newTitle,
        version: meta.version,
      });
      await get().refreshDir(parentDirId);
      return true;
    } catch (e) {
      log.warn("[doc:tree] renameDoc failed:", e);
      set({ error: e instanceof Error ? e.message : String(e) });
      return false;
    }
  },

  deleteDoc: async (docId, parentDirId) => {
    try {
      await docApi.deleteDoc(docId);
      // 若删除的是正在编辑的文档 → 关闭编辑器（防后续保存打已删文档）
      const ed = useDocEditorStore.getState();
      if (ed.doc?.meta.doc_id === docId) {
        ed.closeDoc();
      }
      // Right-rail FileEditorPanel tab opened via openDocEntry — same gate.
      useFileEditorStore.getState().closeDocTabs([docId]);
      // 选中节点被删 → 回退到打开的文档或清空（权限卡片不能指向鬼魂节点）
      const sel = get().selectedNode;
      if (sel?.kind === "doc" && sel.id === docId) {
        set({ selectedNode: null });
      }
      await get().refreshDir(parentDirId);
      return true;
    } catch (e) {
      log.warn("[doc:tree] deleteDoc failed:", e);
      set({ error: e instanceof Error ? e.message : String(e) });
      return false;
    }
  },

  toggleFavorite: async (docId, favorite) => {
    try {
      await docApi.setFavorite(docId, favorite);
      // 红心状态跟着翻（三个可能正在显示这颗心的地方）：
      //   1. Docs 视图打开着的那个文档（路径栏）；
      //   2. 右侧工作区的文档 tab（FileEditorPanel 工具条）—— 它读自己的
      //      `OpenFile.favorited`，漏了这里就是「点了没变化但确实收藏了」；
      //   3. 已缓存的列表行（下面就地 patch）。
      const ed = useDocEditorStore.getState();
      if (ed.doc?.meta.doc_id === docId) {
        useDocEditorStore.setState({ doc: { ...ed.doc, favorited: favorite } });
      }
      useFileEditorStore.getState().setDocTabFavorited(docId, favorite);
      // 已缓存的列表行就地翻红心（`/tree` 每一行都带 per-caller `favorited`）：
      // 不重拉整层，否则收藏一下就要把当前目录再读一遍。走 `mergeIfChanged`
      // 保持对象标识，行组件不会因为无关字段的新对象而重渲染。
      const cachedNodes = get().nodes;
      let patched: Record<string, DocTreeNode> | null = null;
      for (const [id, node] of Object.entries(cachedNodes)) {
        let files = node.files;
        for (let i = 0; i < files.length; i += 1) {
          if (files[i].doc_id !== docId) continue;
          if (files === node.files) files = files.slice();
          files[i] = mergeIfChanged(files[i], { favorited: favorite });
        }
        if (files === node.files) continue;
        patched = { ...(patched ?? cachedNodes), [id]: { ...node, files } };
      }
      if (patched) set({ nodes: patched });

      // 收藏夹是链接列表：丢掉缓存并折叠，下次展开按新窗口重拉（计数也重新
      // 问服务端）。展开着却把节点丢掉的目录会渲染成空白，所以一起折叠。
      const nodes = get().nodes;
      const stale = Object.keys(nodes).filter(
        (id) => nodes[id].kind === "user_favorites",
      );
      if (stale.length > 0) {
        const nextNodes = { ...nodes };
        const expanded = { ...get().expanded };
        for (const id of stale) {
          delete nextNodes[id];
          expanded[id] = false;
        }
        set({ nodes: nextNodes, expanded });
      }
      return true;
    } catch (e) {
      log.warn("[doc:tree] toggleFavorite failed:", e);
      set({ error: e instanceof Error ? e.message : String(e) });
      return false;
    }
  },

  copyEntry: async (kind, id, targetDirId, suffix) => {
    try {
      if (kind === "dir") await docApi.copyDir(id, targetDirId, suffix);
      else await docApi.copyDoc(id, targetDirId, suffix);
      await get().revealCreated(targetDirId);
      return true;
    } catch (e) {
      log.warn("[doc:tree] copyEntry failed:", e);
      set({ error: e instanceof Error ? e.message : String(e) });
      return false;
    }
  },

  moveEntry: async (kind, id, sourceParentDirId, targetDirId) => {
    try {
      if (kind === "dir") await docApi.moveDir(id, targetDirId);
      else await docApi.moveDoc(id, { target_dir_id: targetDirId, overwrite: false });
      await get().revealCreated(targetDirId);
      if (sourceParentDirId !== targetDirId) await get().refreshDir(sourceParentDirId);
      return true;
    } catch (e) {
      log.warn("[doc:tree] moveEntry failed:", e);
      set({ error: e instanceof Error ? e.message : String(e) });
      return false;
    }
  },

  /** 目标目录展开 + 重拉：新建 / 复制 / 移动后那一行必须看得见。 */
  revealCreated: async (dirId) => {
    set((s) => ({ expanded: { ...s.expanded, [dirId]: true } }));
    await get().refreshDir(dirId);
  },

  clearError: () => set({ error: null }),

  reset: () =>
    set({
      nodes: {},
      expanded: { [DOC_ROOT_DIR_ID]: true },
      loadingDirs: {},
      error: null,
      rootReady: false,
      userDocs: null,
      userDocsLoaded: false,
      projectRootDirs: [],
      projectDocsLoaded: false,
      workflowRootDirs: [],
      workflowDocsLoaded: false,
      refreshingVisible: false,
      selectedNode: null,
      focusedLibraryId: null,
      focusedDirId: null,
    }),
}));
