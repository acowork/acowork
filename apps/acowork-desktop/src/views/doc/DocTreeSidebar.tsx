/**
 * DocTreeSidebar — doc 视图左侧目录树（设计 §7）。
 *
 * - 根 = 文档库根（root 固定，不可改名/删除）；目录可展开/折叠（懒加载）。
 * - 行内操作：目录 → 新建子目录/新建文档/重命名/复制到/移动到/删除；
 *   文档 → 重命名/复制到/移动到/删除。
 * - 删除进回收站（ConfirmDialog 说明可恢复）；回收站入口在底部。
 * - 新建/重命名用 inline input（Enter 确认 / Esc 取消 / blur 提交）。
 *
 * a11y：树形结构 role="tree"，行可聚焦；方向键展开/折叠在 D2-7 细化。
 */

import { createContext, useContext, useEffect, useRef, useState } from "react";
import {
  BookOpen,
  ChevronRight,
  Copy,
  Download,
  FilePlus2,
  Folder,
  FolderPlus,
  FolderOpen,
  FolderInput,
  Heart,
  Link2,
  Loader2,
  MessageSquarePlus,
  Pencil,
  Plus,
  RefreshCw,
  Trash2,
  Upload,
} from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { useDocTreeStore } from "../../stores/doc/treeStore";
import { useDocEditorStore } from "../../stores/doc/editorStore";
import { useDocHealthStore } from "../../stores/doc/healthStore";
import { useFileEditorStore } from "../../stores/fileEditorStore";
import { useToast } from "../../components/common/ToastProvider";
import { useUploadingFiles } from "../../components/common/uploadProgress";
import { UploadingFileChips } from "../../components/chat/uploadProgress";
import { attachWorkspaceRef, useAddToChatTarget } from "../../lib/addToChat";
import { TreeGuideBranch, TreeGuideGroup, TREE_GUIDE_ROW_CN } from "../../components/common/treeGuide";
import { useAgentStore } from "../../stores/agentStore";
import { ConfirmDialog } from "../../components/common/ConfirmDialog";
import { cn } from "../../lib/utils";
import { listRowHover, listRowSelected } from "../../lib/ui-styles";
import { CAPSULE_PANE_CN } from "../../components/common/capsule";
import { DOC_ROOT_DIR_ID, docFileName, docPathOf } from "../../lib/doc-types";
import type { DirMeta, DocMeta, LibraryMeta } from "../../lib/doc-types";
import { docEntryFromMeta } from "../../lib/docEntry";
import { LibraryIcon } from "./LibraryIcon";
import { LibraryAvatar } from "./LibraryAvatar";
import { RowActionsMenu } from "./RowActionsMenu";
import { FavoriteButton } from "../../components/doc/FavoriteButton";
import {
  DocDownloadBar,
  DocTransferDialog,
  useCopyPath,
  useDocDownloads,
} from "./docTransfer";
import type { TransferTarget } from "./docTransfer";
import { SidebarEntityRow } from "../../components/common/SidebarEntityRow";
import { getFileIcon } from "../../components/workspace/FileTree/fileIcons";
import { SetiIcon } from "../../components/common/SetiIcon";
import { DocLibraryDialog } from "./DocLibraryDialog";
import { DOC_IMPORT_ACCEPT } from "../../lib/doc-api";
import {
  dirLabel,
  isPlatformNode,
  libraryLabelsFrom,
  MINE_LABEL_KEY,
  realPathOf,
} from "../../lib/userDocs";

import {
  enterFolder,
  enterLibrary,
  goDocHome,
  libraryIdOwningDir,
  rememberLibraryForDoc,
} from "./docNav";
import { DocLibrarySearch } from "./DocLibrarySearch";

/**
 * When the tree is nested under AgentList's Docs L1, clicking a library /
 * folder / doc must also bring the center pane to `docs` — same contract as
 * chat leaves calling `showChatPane`. Standalone (non-embedded) mode leaves
 * this null: the docs view is already the host.
 */
const DocsViewActivateContext = createContext<(() => void) | null>(null);

function useActivateDocsView(): () => void {
  const activate = useContext(DocsViewActivateContext);
  return () => activate?.();
}

/**
 * How a doc / library / folder click should open.
 *
 * - `docs-view` (default): switch to the Docs workbench + `requestOpen` /
 *   `enterLibrary` / `enterFolder` (existing left-nav / Docs view behaviour).
 * - `editor-panel`: stay on Chat; click selects, double-click opens into the
 *   middle `FileEditorPanel` via `openDocEntry` (same as workspace FileTree).
 *   Library / folder clicks only expand the tree — they must not call
 *   `focusExplorer` (that would stash the Docs-view editor) or flip
 *   `currentView` away from chat.
 */
type DocTreeOpenMode = "docs-view" | "editor-panel";
const DocTreeOpenModeContext = createContext<DocTreeOpenMode>("docs-view");

/**
 * Whether this tree hangs under the sidebar's L1 `Docs` header, and so should
 * paint the elbow from that header's rail into each library row. The standalone
 * panel (right rail, docs view) has nothing above its libraries — a branch there
 * would dangle from empty space.
 */
const DocsGuidedContext = createContext(false);

function useDocTreeOpenMode(): DocTreeOpenMode {
  return useContext(DocTreeOpenModeContext);
}

/**
 * 树的行缩进几何 —— 只有这两个数字，一处定义。
 *
 * 每级步长 = 一个行内图标的宽（14px，与 `SetiIcon size={14}` / 目录图标的
 * `h-3.5` 同宽）。再宽下去，「库 → 目录 → 文档」三层之后的文档名就只剩几个
 * 字了。
 *
 * `BASE` 必须是**所有**行的共同起点：原本目录行是 `depth*14 + 4`、文档行与
 * 两个 inline 编辑行是 `depth*14 + 20`，于是同一个父目录下的子目录和子文档
 * 差 16px —— 看起来像隔了一层，而且每多一层就多浪费 16px 宽度。
 */
const TREE_INDENT_STEP = 14;
const TREE_INDENT_BASE = 4;

/** 一行在 depth 层的左内边距（目录行 / 文档行 / inline 编辑行共用）。 */
const rowIndent = (depth: number) => ({
  paddingLeft: depth * TREE_INDENT_STEP + TREE_INDENT_BASE,
});

/* 引导线几何（`components/common/treeGuide`）。行是平铺的 —— 缩进吃的是行内
 * padding，不是嵌套 padding —— 所以每一行的左边缘都在同一个 x 上，引导线可以
 * 直接按 depth 算绝对坐标，不需要测量任何东西。
 *
 * `railX(depth)`：这一行的父节点那一列的竖线位置。depth=1 时是 12，正好落在
 * 库行头像的左边缘上（改版前硬编码的 `left-3`），沿用下来。
 * `iconX(depth)`：这一行首个图标的左边缘，也就是肘形横线要抵达的位置。 */
/** A library row's own mark: `SidebarEntityRow` pads it `px-2`. The rail under
 *  a library must sit on that edge, not 4px to its right — the line is read as
 *  "these came out of THAT row" only when it is the row's own left edge. */
const LIBRARY_MARK_X = 8;

const railX = (depth: number) =>
  depth === 1 ? LIBRARY_MARK_X : depth * TREE_INDENT_STEP - TREE_INDENT_STEP + TREE_INDENT_BASE;
const iconX = (depth: number) => depth * TREE_INDENT_STEP + TREE_INDENT_BASE;


/** inline 编辑态：新建或重命名 */
type InlineEdit =
  | { mode: "create"; kind: "dir" | "doc"; parentDirId: string }
  | { mode: "rename"; kind: "dir" | "doc"; id: string; parentDirId: string; value: string }
  | null;

/** 待确认删除目标（目录级联删除需强调） */
type DeleteTarget =
  | { kind: "doc"; doc: DocMeta; parentDirId: string }
  | { kind: "dir"; dir: DirMeta; parentDirId: string }
  | null;

export function DocTreeSidebar({
  width,
  /** Nest under the left-tree Docs L1 — no capsule / title band / fixed width. */
  embedded = false,
  /** Embedded only: switch the workbench center pane to Docs. */
  onActivateView,
  /**
   * Right-rail WorkspaceExplorer Docs source: fill the panel height and open
   * entries into FileEditorPanel instead of the Docs workbench.
   */
  openInEditorPanel = false,
  /** Grow with the host (workspace panel). Overrides the AgentList max-height. */
  fillHeight = false,
}: {
  width?: number;
  embedded?: boolean;
  onActivateView?: () => void;
  openInEditorPanel?: boolean;
  fillHeight?: boolean;
}) {
  const { t } = useTranslation();
  const toast = useToast();
  const healthy = useDocHealthStore((s) => s.healthy);
  const rootReady = useDocTreeStore((s) => s.rootReady);
  const nodes = useDocTreeStore((s) => s.nodes);
  const expanded = useDocTreeStore((s) => s.expanded);
  const loadingDirs = useDocTreeStore((s) => s.loadingDirs);
  const refreshingVisible = useDocTreeStore((s) => s.refreshingVisible);
  const refreshVisible = useDocTreeStore((s) => s.refreshVisible);
  const docsViewSelectedDocId = useDocEditorStore((s) => s.doc?.meta.doc_id ?? null);
  // Right-rail Docs source: highlight follows tree selection (click = select,
  // double-click = open) — same contract as the workspace FileTree. Docs view
  // still highlights the open editor doc.
  const treeSelectedDocId = useDocTreeStore((s) =>
    s.selectedNode?.kind === "doc" ? s.selectedNode.id : null,
  );
  const selectedDocId = openInEditorPanel ? treeSelectedDocId : docsViewSelectedDocId;
  const treeError = useDocTreeStore((s) => s.error);
  const clearTreeError = useDocTreeStore((s) => s.clearError);
  const openMode: DocTreeOpenMode = openInEditorPanel ? "editor-panel" : "docs-view";

  const [editing, setEditing] = useState<InlineEdit>(null);
  const { uploadingFiles, begin: beginUpload, cancel: cancelUpload } = useUploadingFiles();
  const uploading = uploadingFiles.length > 0;
  // 本机上传：隐藏的 file input 只负责弹选择框，落盘走 store.importFiles。
  const uploadInputRef = useRef<HTMLInputElement>(null);
  /** 这一次选择框是替哪一行弹的 —— 库行 / 目录行的 `⋯`「上传文件」在开框前
   *  写这里，`onChange` 读它。没有全局上传入口，目标永远是某一行的容器。 */
  const uploadTargetRef = useRef<string | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<DeleteTarget>(null);
  // 「复制到… / 移动到…」：先记录作用对象，再用目标选择器选落点。
  const [transfer, setTransfer] = useState<TransferTarget | null>(null);
  // 文档库对话框：新建 / 编辑（名称、图标、描述、所有者）。
  const [libraryDialog, setLibraryDialog] = useState<
    | { mode: "create" }
    | { mode: "edit"; library: LibraryMeta }
    | null
  >(null);

  // 首次挂载：加载根（树根不自动展开，懒加载第一层）+ 解析 `我的文档`。
  // 两件事分开拉：根是「有什么」，user-docs 是「谁在看」，合并发生在 store
  // 的根节点缓存里（见 lib/userDocs.ts），组件不感知别名。
  const loadDir = useDocTreeStore((s) => s.loadDir);
  const loadUserDocs = useDocTreeStore((s) => s.loadUserDocs);
  const loadProjectDocs = useDocTreeStore((s) => s.loadProjectDocs);
  const loadWorkflowDocs = useDocTreeStore((s) => s.loadWorkflowDocs);
  // 健康轮询的起点：这棵树挂在哪儿（左导航 / chat 右侧面板 / Docs 视图）就从
  // 哪儿开始探，`ensurePolling` 幂等，重复挂载不会起第二个定时器。
  const ensureHealthPolling = useDocHealthStore((s) => s.ensurePolling);
  useEffect(() => {
    ensureHealthPolling?.();
  }, [ensureHealthPolling]);
  useEffect(() => {
    if (!rootReady && healthy !== false) {
      void loadDir(DOC_ROOT_DIR_ID);
    }
  }, [rootReady, healthy, loadDir]);
  useEffect(() => {
    if (healthy !== false) void loadUserDocs();
  }, [healthy, loadUserDocs]);
  // 项目 / 工作流文档区：与 user-docs 并行解析，同样合成进根节点缓存。
  useEffect(() => {
    if (healthy !== false) void loadProjectDocs();
  }, [healthy, loadProjectDocs]);
  useEffect(() => {
    if (healthy !== false) void loadWorkflowDocs();
  }, [healthy, loadWorkflowDocs]);

  // store 层操作错误 → toast（错误已在 store 记录并 clear）
  useEffect(() => {
    if (!treeError) return;
    toast.addToast({ type: "error", message: treeError });
    clearTreeError();
  }, [treeError, toast, clearTreeError]);

  /**
   * 上传到**点开这一行**的容器（库行 / 目录行的 `⋯` →「上传文件」）。
   *
   * 之前这里按「当前焦点目录」（`focusedDocDirId`）猜目标，那只是没有入口时的
   * 权宜之计：竞态不说（焦点可能已经换），文件会落到用户没指的那个目录里。
   * 现在目标由点击的那一行显式给出。
   */
  const handleUploadFiles = async (files: FileList | null) => {
    const targetDirId = uploadTargetRef.current;
    uploadTargetRef.current = null;
    if (!files || files.length === 0 || !targetDirId) return;
    try {
      const created = await useDocTreeStore
        .getState()
        .importFiles(targetDirId, Array.from(files), (f) => beginUpload(f));
      if (created.length > 0) {
        toast.addToast({
          type: "success",
          message: t("doc.upload.uploaded", { count: created.length }),
        });
      }
      // 失败原因已进 store.error（上面的 effect 会 toast）。
    } finally {
      // 允许重复选同一个文件（否则 change 不再触发）
      if (uploadInputRef.current) uploadInputRef.current.value = "";
    }
  };

  /** 库行 / 目录行的「上传文件」：记住目标 → 弹系统选择框。 */
  const requestUpload = (dirId: string) => {
    // `healthy` 是 `boolean | null`（null = 还没探到）。「没探到」不等于离线：
    // 只有明确判了离线才拦，跟同文件其它 `healthy === false` 的门一致。
    if (healthy === false || uploading) return;
    uploadTargetRef.current = dirId;
    uploadInputRef.current?.click();
  };

  const handleCreate = (kind: "dir" | "doc", parentDirId: string) => {
    if (healthy === false) return;
    setEditing({ mode: "create", kind, parentDirId });
  };
  const handleRename = (kind: "dir" | "doc", id: string, parentDirId: string, value: string) => {
    if (healthy === false) return;
    setEditing({ mode: "rename", kind, id, parentDirId, value });
  };
  const requestDelete = (target: DeleteTarget) => {
    if (healthy === false) return;
    setDeleteTarget(target);
  };
  const requestTransfer = (target: TransferTarget) => {
    if (healthy === false) return;
    setTransfer(target);
  };

  return (
    <DocTreeOpenModeContext.Provider value={openMode}>
    <DocsViewActivateContext.Provider value={onActivateView ?? null}>
    <DocsGuidedContext.Provider value={embedded}>
    <aside
      className={cn(
        embedded || fillHeight
          ? "flex w-full min-h-0 flex-1 flex-col text-xs"
          : cn(CAPSULE_PANE_CN, "h-full shrink-0 bg-nav-surface text-xs"),
      )}
      style={embedded || fillHeight ? undefined : { width: width ?? 240 }}
      aria-label={t("doc.sidebarLabel")}
    >
      <DocLibrarySearch openInEditorPanel={openInEditorPanel} />
      {/* Hidden picker always mounted — library/folder `⋯` → upload. */}
      <input
        ref={uploadInputRef}
        type="file"
        multiple
        accept={DOC_IMPORT_ACCEPT}
        className="hidden"
        aria-label={t("doc.upload.label")}
        onChange={(e) => void handleUploadFiles(e.target.files)}
      />
      {/* 正在上传的文件：文件名 + 已传字节 + 取消。大文件不能只有一个转圈。 */}
      {uploadingFiles.length > 0 && (
        <div className="flex flex-col gap-1 border-b border-border-divider px-3 py-2">
          <UploadingFileChips files={uploadingFiles} onCancel={cancelUpload} />
        </div>
      )}
      {/* ── 头部：标题 + 刷新 ─────────────────────────────
          高度绑 --ui-list-header-h，与 pm 搜索栏 / harness、settings
          标题栏同一高度，四个列表胶囊顶边才能横向对齐。

          上传和「新建文档库」都**不在这里**：根层只能是文档库，一个游离在
          所有库之外的全局上传按钮没有落点（文件属于某个库/目录，不属于
          「文档树」这种东西）。上传收进库行 / 目录行的 `⋯` 菜单，落到那一行
          所指的容器里；新建库保留底部的整宽按钮（与 ProjectSidebar 同一语法），
          顶部的 + 是它的重复入口，已删。

          Embedded under AgentList Docs L1 / right-rail editor-panel: skip the
          title band — the host already names Docs, and `goDocHome()` would
          stash the Docs workbench editor while Chat stays on screen. */}
      {!embedded && !openInEditorPanel && (
        <div className="flex min-h-[var(--ui-list-header-h)] items-center gap-1 border-b border-border-divider px-3">
          <BookOpen className="mr-1 h-3.5 w-3.5 text-text-tertiary" aria-hidden />
          <button
            type="button"
            onClick={() => goDocHome()}
            className="flex-1 truncate text-left font-medium text-text-secondary transition-colors hover:text-text"
            title={t("doc.nav.backHome")}
          >
            {t("doc.title")}
          </button>
          <IconBtn
            label={t("common.refresh")}
            disabled={healthy === false || refreshingVisible}
            onClick={() => void refreshVisible()}
            title={t("common.refresh")}
          >
            {refreshingVisible ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden />
            ) : (
              <RefreshCw className="h-3.5 w-3.5" aria-hidden />
            )}
          </IconBtn>
        </div>
      )}

      {/* ── 树 ─────────────────────────────────────────────── */}
      <div
        className={cn(
          "min-h-0 overflow-y-auto px-1 py-1",
          fillHeight ? "flex-1" : embedded ? "max-h-[min(420px,50vh)]" : "flex-1",
        )}
        role="tree"
        aria-label={t("doc.treeLabel")}
      >
        <DirContents
          dirId={DOC_ROOT_DIR_ID}
          depth={0}
          nodes={nodes}
          expanded={expanded}
          loadingDirs={loadingDirs}
          selectedDocId={selectedDocId}
          editing={editing}
          onEditChange={setEditing}
          onRequestDelete={requestDelete}
          onCreate={handleCreate}
          onRename={handleRename}
          onRequestUpload={requestUpload}
          onRequestTransfer={requestTransfer}
          onLoadDir={loadDir}
          onEditLibrary={(library) => setLibraryDialog({ mode: "edit", library })}
        />
      </div>

      {/* ── 底部：新建文档库 ──────────────────────────────────
          chat（AgentList）和 pm（ProjectSidebar）的底部都只有一个 + ：宽按钮
          在这里既重复又不属于「列表行」的语汇，三栏并排时还会读成三个不同的
          控件。文字退到 aria-label / title 上，视觉只留图标。 */}
      <div className="p-1.5">
        <button
          type="button"
          onClick={() => setLibraryDialog({ mode: "create" })}
          disabled={healthy === false}
          className="flex w-full items-center justify-center rounded-md px-0 py-[var(--ui-btn-py)] text-xs font-medium text-text-secondary transition-colors hover:bg-[var(--color-accent)]/10 focus-visible:bg-nav-control disabled:cursor-not-allowed disabled:opacity-40 disabled:hover:bg-transparent"
          aria-label={t("doc.library.newLibrary")}
          title={t("doc.library.newLibrary")}
        >
          <Plus className="h-3.5 w-3.5" />
        </button>
      </div>

      {/* ── 底部：离线提示（回收站入口已迁入右侧齿轮轨唤出的 DocSettingsPanel） ─────────────────────────── */}
      {healthy === false && (
        <div className="border-t border-border-divider p-1">
          <div className="rounded-md bg-warning-surface px-2 py-1 text-11 text-warning-quiet">
            {t("doc.offlineHint")}
          </div>
        </div>
      )}

      {/* ── 删除确认 ────────────────────────────────────────── */}
      <ConfirmDialog
        open={deleteTarget !== null}
        title={deleteTarget?.kind === "dir" ? t("doc.deleteDirTitle") : t("doc.deleteDocTitle")}
        message={
          deleteTarget?.kind === "dir"
            ? t("doc.deleteDirMsg", { name: deleteTarget.dir.name })
            : deleteTarget?.kind === "doc"
              ? t("doc.deleteDocMsg", { name: deleteTarget.doc.name })
              : ""
        }
        confirmLabel={t("common.delete")}
        destructive
        onCancel={() => setDeleteTarget(null)}
        onConfirm={async () => {
          const target = deleteTarget;
          setDeleteTarget(null);
          if (!target) return;
          if (target.kind === "doc") {
            const ok = await useDocTreeStore
              .getState()
              .deleteDoc(target.doc.doc_id, target.parentDirId);
            if (ok) toast.addToast({ type: "success", message: t("doc.deletedToTrash", { name: target.doc.name }) });
          } else {
            const ok = await useDocTreeStore
              .getState()
              .deleteDir(target.dir.dir_id, target.parentDirId);
            if (ok) toast.addToast({ type: "success", message: t("doc.deletedToTrash", { name: target.dir.name }) });
          }
        }}
      />

      <DocTransferDialog target={transfer} onClose={() => setTransfer(null)} />

      {libraryDialog?.mode === "create" && (
        <DocLibraryDialog mode="create" onClose={() => setLibraryDialog(null)} />
      )}
      {libraryDialog?.mode === "edit" && (
        <DocLibraryDialog
          mode="edit"
          library={libraryDialog.library}
          onClose={() => setLibraryDialog(null)}
        />
      )}
    </aside>
    </DocsGuidedContext.Provider>
    </DocsViewActivateContext.Provider>
    </DocTreeOpenModeContext.Provider>
  );
}

/** 行尾小图标按钮（hover 时出现；键盘聚焦也可见） */
function IconBtn({
  label,
  onClick,
  disabled,
  title,
  children,
}: {
  label: string;
  onClick: () => void;
  disabled?: boolean;
  title?: string;
  children: React.ReactNode;
}) {
  return (
    <button
      type="button"
      aria-label={label}
      title={title ?? label}
      disabled={disabled}
      onClick={(e) => {
        e.stopPropagation();
        onClick();
      }}
      className="rounded p-1 text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-secondary focus-visible:bg-nav-item-hover focus-visible:text-text-secondary disabled:opacity-30 dark:focus-visible:text-text"
    >
      {children}
    </button>
  );
}

/** 某个目录的内容（dirs + files）。dirId = root 时渲染为顶层列表 */
function DirContents({
  dirId,
  depth,
  nodes,
  expanded,
  loadingDirs,
  selectedDocId,
  editing,
  onEditChange,
  onRequestDelete,
  onCreate,
  onRename,
  onRequestUpload,
  onRequestTransfer,
  onLoadDir,
  onEditLibrary,
}: {
  dirId: string;
  depth: number;
  nodes: Record<string, import("../../lib/doc-types").DocTreeNode>;
  expanded: Record<string, boolean>;
  loadingDirs: Record<string, boolean>;
  selectedDocId: string | null;
  editing: InlineEdit;
  onEditChange: (e: InlineEdit) => void;
  onRequestDelete: (t: DeleteTarget) => void;
  onCreate: (kind: "dir" | "doc", parentDirId: string) => void;
  onRename: (kind: "dir" | "doc", id: string, parentDirId: string, value: string) => void;
  /** 库行 / 目录行的 `⋯`「上传文件」：落到这一行所指的容器里。 */
  onRequestUpload: (dirId: string) => void;
  /** 行菜单「复制到… / 移动到…」：记下作用对象，弹目标选择器。 */
  onRequestTransfer: (target: TransferTarget) => void;
  onLoadDir: (dirId: string, opts?: { force?: boolean }) => Promise<boolean>;
  onEditLibrary: (library: LibraryMeta) => void;
}) {
  const { t } = useTranslation();
  const node = nodes[dirId];
  const loading = loadingDirs[dirId];

  if (!node) {
    if (loading) {
      return (
        <div className="flex items-center gap-1 px-2 py-1 text-text-tertiary" style={rowIndent(depth)}>
          <Loader2 className="h-3 w-3 animate-spin" aria-hidden />
          <span className="text-11">…</span>
        </div>
      );
    }
    return null;
  }

  const isEmpty = node.dirs.length === 0 && node.files.length === 0;
  // **只用来压掉空目录提示**，不再负责渲染创建行：这一层的创建行由所属的
  // 行自己渲染（`LibraryRow` / `DirRow`）。两处都渲染时会同时挂上两个
  // input，后挂的那个抢走焦点，先挂的那个 `onBlur` 用空名字提交、
  // 立刻 `onDone()` —— 展开态的「新建文档」于是一点反应都没有。
  const creatingHere = editing?.mode === "create" && editing.parentDirId === dirId;

  const isRootLevel = dirId === DOC_ROOT_DIR_ID;

  return (
    <div>
      {node.dirs.map((dir) =>
        isRootLevel ? (
          <LibraryRow
            key={dir.dir_id}
            library={dir}
            nodes={nodes}
            expanded={expanded}
            loadingDirs={loadingDirs}
            selectedDocId={selectedDocId}
            editing={editing}
            onEditChange={onEditChange}
            onRequestDelete={onRequestDelete}
            onCreate={onCreate}
            onRename={onRename}
            onRequestUpload={onRequestUpload}
            onRequestTransfer={onRequestTransfer}
            onLoadDir={onLoadDir}
            onEditLibrary={onEditLibrary}
          />
        ) : (
          <DirRow
            key={dir.dir_id}
            dir={dir}
            parentDirId={dirId}
            parentPath={node.path}
            depth={depth}
            nodes={nodes}
            expanded={expanded}
            loadingDirs={loadingDirs}
            selectedDocId={selectedDocId}
            editing={editing}
            onEditChange={onEditChange}
            onRequestDelete={onRequestDelete}
            onCreate={onCreate}
            onRename={onRename}
            onRequestUpload={onRequestUpload}
            onRequestTransfer={onRequestTransfer}
            onLoadDir={onLoadDir}
            onEditLibrary={onEditLibrary}
          />
        ),
      )}
      {node.files.map((file) => (
        <DocRow
          key={file.doc_id}
          doc={file}
          parentDirId={dirId}
          parentPath={node.path}
          depth={depth}
          selectedDocId={selectedDocId}
          editing={editing}
          onEditChange={onEditChange}
          onRequestDelete={onRequestDelete}
          onRename={onRename}
          onRequestTransfer={onRequestTransfer}
        />
      ))}
      {isEmpty && dirId === DOC_ROOT_DIR_ID && <div className="h-2" />}
      {/* 空容器展开后必须有东西落下来：原来只有一个箭头转 90°，行本身不变长，
          「展开了一个空库」和「点了没反应」在屏幕上长得一模一样。
          缩进对齐兄弟行的**文字**（图标 14 + 间隙 6），而不是对齐它们的图标 ——
          它是一句说明，不是一行可以点开的节点。
          正在这一层 inline 新建时（`creatingHere`）不显示：那时输入框本身就是
          「这里还是空的」，两行叠在一起只是噪音。 */}
      {isEmpty && !creatingHere && dirId !== DOC_ROOT_DIR_ID && (
        <div
          className="select-none py-1 pr-1 text-11 italic text-text-tertiary"
          style={{
            paddingLeft: TREE_INDENT_STEP * depth + TREE_INDENT_BASE + TREE_INDENT_STEP + 6,
          }}
          role="note"
        >
          {depth <= 1 ? t("doc.emptyLibrary") : t("doc.emptyDir")}
        </div>
      )}
    </div>
  );
}

/**
 * 文档库行（root 的直接子节点）。
 *
 * 布局与 `ProjectSidebar` 的项目行**同构**，两者都由
 * `components/common/SidebarEntityRow` 渲染：左侧 40px 圆角方块图标位，
 * 右侧两行（名称 / 描述），几何尺寸由 `lib/ui-styles.ts` 的
 * `sidebarRow*` 令牌唯一持有 —— 这正是 bots list（`AgentList`）的
 * 行语法。库是「像项目一样的容器」，所以它们在侧栏里长得一样。
 *
 * 与项目行的差异只有两处数据事实带来的：
 * - 库下面还有目录树 → 行尾留一个展开箭头（旋转 90° = 已展开）；
 * - 行内操作（新建子目录/文档、编辑库、删除）比项目多 → 交给
 *   `actions` 槽，hover / 键盘聚焦时出现，不挤占名称与描述。
 *
 * 描述现在直接占用第二行（原先挂在 `title` 悬浮提示上，因为单行行的
 * 行高必须和项目行一致）；超长时仍保留 native tooltip。
 */
function LibraryRow({
  library,
  nodes,
  expanded,
  loadingDirs,
  selectedDocId,
  editing,
  onEditChange,
  onRequestDelete,
  onCreate,
  onRename,
  onRequestUpload,
  onRequestTransfer,
  onLoadDir,
  onEditLibrary,
}: {
  library: DirMeta;
  nodes: Record<string, import("../../lib/doc-types").DocTreeNode>;
  expanded: Record<string, boolean>;
  loadingDirs: Record<string, boolean>;
  selectedDocId: string | null;
  editing: InlineEdit;
  onEditChange: (e: InlineEdit) => void;
  onRequestDelete: (t: DeleteTarget) => void;
  onCreate: (kind: "dir" | "doc", parentDirId: string) => void;
  onRename: (kind: "dir" | "doc", id: string, parentDirId: string, value: string) => void;
  /** 库行 / 目录行的 `⋯`「上传文件」：落到这一行所指的容器里。 */
  onRequestUpload: (dirId: string) => void;
  onRequestTransfer: (target: TransferTarget) => void;
  onLoadDir: (dirId: string, opts?: { force?: boolean }) => Promise<boolean>;
  onEditLibrary: (library: LibraryMeta) => void;
}) {
  const { t } = useTranslation();
  const libraryLabels = libraryLabelsFrom(t);
  const libraryTitle = dirLabel(library, libraryLabels, t(MINE_LABEL_KEY));
  const copyPath = useCopyPath();
  const activateDocsView = useActivateDocsView();
  const openMode = useDocTreeOpenMode();
  // The row's actions are offered but not performed when the doc service is
  // offline — the trigger stays reachable (same rule as the sidebar header).
  const healthy = useDocHealthStore((s) => s.healthy);
  // 平台节点（Documents 容器 / 某人的个人目录）不改名、不转移、不删除：服务端
  // 一律 403，菜单里就不该出现。`我的文档` 这一行正是个人目录。
  const userDocs = useDocTreeStore((s) => s.userDocs);
  const platform = isPlatformNode(library);
  const isOpen = !!expanded[library.dir_id];
  const childCount = nodes[library.dir_id]?.files.length ?? 0;
  // 选中态与项目行同语义：右侧面板此刻作用在这一个库上。取原始值，
  // 避免每次 store 变化都换一个新选择器结果。
  const selectedDirId = useDocTreeStore((s) =>
    s.selectedNode?.kind === "dir" ? s.selectedNode.id : null,
  );
  const focusedLibraryId = useDocTreeStore((s) => s.focusedLibraryId);
  const guided = useContext(DocsGuidedContext);
  // Highlight when this library is the center-pane focus (overview or a doc
  // inside it), not only when selectedNode happens to be the library row.
  const selected =
    selectedDirId === library.dir_id || focusedLibraryId === library.dir_id;
  const childCreating =
    editing?.mode === "create" && editing.parentDirId === library.dir_id;

  return (
    <div role="treeitem" aria-expanded={isOpen} aria-selected={selected}>
      <SidebarEntityRow
        selected={selected}
        onClick={() => {
          // Tree row: each click toggles expand/collapse. Docs-view mode also
          // focuses the library overview; editor-panel mode stays on Chat and
          // only mutates tree expand / selection.
          if (openMode === "docs-view") activateDocsView();
          if (isOpen) {
            const tree = useDocTreeStore.getState();
            if (openMode === "docs-view") {
              useDocEditorStore.getState().focusExplorer();
            }
            tree.selectNode({
              kind: "dir",
              id: library.dir_id,
              name: libraryTitle,
            });
            tree.setFocusedLibrary(library.dir_id);
            tree.setFocusedDir(null);
            tree.collapseDir(library.dir_id);
          } else if (openMode === "editor-panel") {
            const tree = useDocTreeStore.getState();
            tree.selectNode({
              kind: "dir",
              id: library.dir_id,
              name: libraryTitle,
            });
            tree.setFocusedLibrary(library.dir_id);
            tree.setFocusedDir(null);
            void tree.expandDir(library.dir_id);
          } else {
            enterLibrary(library.dir_id, libraryTitle);
          }
        }}
        ariaCurrent={selected ? "page" : undefined}
        titleAttr={library.description ?? undefined}
        /** From the L1 `Docs` rail (18) into this library's mark: the row's left
         *  edge is the nest's 12 + the tree's `px-1` = 16, the avatar sits 8 into
         *  it. Only painted embedded — see `DocsGuidedContext`. */
        guide={guided ? { from: 2, to: LIBRARY_MARK_X } : undefined}
        testId={`doc-library-row-${library.dir_id}`}
        avatar={<LibraryAvatar icon={library.icon} selected={selected} />}
        // 名称 + 库内文档数同侧内联：数字是「这个库的信息」，跟名称走。
        // 放进右侧簇的话，`⋯` 一出现它就被夹在两个图标中间。
        title={
          <span className="flex min-w-0 items-center gap-1.5">
            <span className="min-w-0 truncate">{libraryTitle}</span>
            {childCount > 0 && (
              <span
                className={cn(
                  "shrink-0 rounded-full px-1.5 text-[length:var(--ui-text-meta)]",
                  "bg-surface text-text-tertiary",
                )}
              >
                {childCount}
              </span>
            )}
          </span>
        }
        meta={library.description}
        // Status chevron only — expand/collapse rides the whole row click.
        tail={
          <ChevronRight
            className={cn(
              "h-3 w-3 shrink-0 transition-transform",
              isOpen && "rotate-90",
              "text-text-tertiary",
            )}
            aria-hidden
          />
        }
        actions={
          <RowActionsMenu
            disabled={healthy === false}
            actions={[
              {
                key: "new-doc",
                icon: <FilePlus2 className="h-3.5 w-3.5" />,
                label: t("doc.newDoc"),
                onSelect: () => onCreate("doc", library.dir_id),
              },
              {
                key: "new-dir",
                icon: <FolderPlus className="h-3.5 w-3.5" />,
                label: t("doc.newDir"),
                onSelect: () => onCreate("dir", library.dir_id),
              },
              {
                // 上传落到**这一行**的容器里：文件属于某个库 / 目录，
                // 不属于「所有库的外面」，所以没有全局上传入口了。
                key: "upload",
                icon: <Upload className="h-3.5 w-3.5" />,
                label: t("doc.upload.label"),
                onSelect: () => onRequestUpload(library.dir_id),
              },
              ...(platform
                ? []
                : [
                    {
                      key: "edit",
                      icon: <Pencil className="h-3.5 w-3.5" />,
                      label: t("doc.library.editTitle"),
                      onSelect: () => onEditLibrary(library),
                    },
                  ]),
              {
                key: "copy-path",
                icon: <Link2 className="h-3.5 w-3.5" />,
                label: t("doc.copyPath"),
                // 库恒在根层：库内地址就是它的名字。两个渲染别名例外 ——
                // `我的文档`（`Documents/u-alice`）与项目/工作流目录
                // （`Projects/<id>` / `Workflows/<id>`，显示名是标题），它们
                // 带真实路径，复制路径必须给真实那条。
                onSelect: () =>
                  copyPath(realPathOf(library, userDocs) ?? library.name),
              },
              ...(platform
                ? []
                : [
                    {
                      key: "delete",
                      icon: <Trash2 className="h-3.5 w-3.5" />,
                      label: t("doc.delete"),
                      danger: true,
                      onSelect: () =>
                        onRequestDelete({
                          kind: "dir" as const,
                          dir: library,
                          parentDirId: DOC_ROOT_DIR_ID,
                        }),
                    },
                  ]),
            ]}
          />
        }
      />

      {/* 展开态的归属关系由统一的引导线组件画（`components/common/treeGuide`）：
          库子树一条竖线，每个下级行一枚圆角肘形接进图标。线绝对定位，不参与
          布局，`depth*14` 缩进一个像素都不动。
          改版前这里是库子树专用的一根 `w-0.5 bg-border-strong`，还兼做库选中时
          的高亮 —— 同一根线承担「结构」和「你在这里」两个意思，且目录层根本没有
          线。现在结构归引导线（低对比、每层都有），「你在这里」归行底色。 */}
      {(isOpen || childCreating) && (
        <TreeGuideGroup railX={railX(1)} ariaLabel={libraryTitle}>
          {isOpen && (
            <DirContents
              dirId={library.dir_id}
              depth={1}
              nodes={nodes}
              expanded={expanded}
              loadingDirs={loadingDirs}
              selectedDocId={selectedDocId}
              editing={editing}
              onEditChange={onEditChange}
              onRequestDelete={onRequestDelete}
              onCreate={onCreate}
              onRename={onRename}
              onRequestUpload={onRequestUpload}
              onRequestTransfer={onRequestTransfer}
              onLoadDir={onLoadDir}
              onEditLibrary={onEditLibrary}
            />
          )}
          {childCreating && (
            <CreateRow
              kind={editing.kind}
              depth={1}
              parentDirId={library.dir_id}
              onDone={() => onEditChange(null)}
            />
          )}
        </TreeGuideGroup>
      )}
    </div>
  );
}

/** 目录行 */
function DirRow({
  dir,
  parentDirId,
  parentPath,
  depth,
  nodes,
  expanded,
  loadingDirs,
  selectedDocId,
  editing,
  onEditChange,
  onRequestDelete,
  onCreate,
  onRename,
  onRequestUpload,
  onRequestTransfer,
  onLoadDir,
  onEditLibrary,
}: {
  dir: DirMeta;
  parentDirId: string;
  /** 父目录的库内路径（`研发/会议`；根为 `""`）—— 复制路径用。 */
  parentPath: string;
  depth: number;
  nodes: Record<string, import("../../lib/doc-types").DocTreeNode>;
  expanded: Record<string, boolean>;
  loadingDirs: Record<string, boolean>;
  selectedDocId: string | null;
  editing: InlineEdit;
  onEditChange: (e: InlineEdit) => void;
  onRequestDelete: (t: DeleteTarget) => void;
  onCreate: (kind: "dir" | "doc", parentDirId: string) => void;
  onRename: (kind: "dir" | "doc", id: string, parentDirId: string, value: string) => void;
  /** 库行 / 目录行的 `⋯`「上传文件」：落到这一行所指的容器里。 */
  onRequestUpload: (dirId: string) => void;
  onRequestTransfer: (target: TransferTarget) => void;
  onLoadDir: (dirId: string, opts?: { force?: boolean }) => Promise<boolean>;
  onEditLibrary: (library: LibraryMeta) => void;
}) {
  const { t } = useTranslation();
  const copyPath = useCopyPath();
  const activateDocsView = useActivateDocsView();
  const openMode = useDocTreeOpenMode();
  const isOpen = !!expanded[dir.dir_id];
  // depth 0 = root 的直接子节点 = 文档库（有图标/描述/所有者）；
  // 再往下才是普通目录，不渲染库语义。
  const isLibrary = depth === 0;
  const isLoading = !!loadingDirs[dir.dir_id];
  const childCount = nodes[dir.dir_id]?.files.length ?? 0;

  // inline 重命名当前行
  if (editing?.mode === "rename" && editing.kind === "dir" && editing.id === dir.dir_id) {
    return (
      <RenameRow
        initial={dir.name}
        depth={depth}
        onSubmit={async (name) => {
          const ok = await useDocTreeStore.getState().renameDir(dir.dir_id, parentDirId, name);
          onEditChange(null);
          return ok;
        }}
        onCancel={() => onEditChange(null)}
      />
    );
  }

  const childCreating = editing?.mode === "create" && editing.parentDirId === dir.dir_id;

  return (
    <div role="treeitem" aria-expanded={isOpen} aria-selected={false}>
      <div
        className={cn(
          cn(TREE_GUIDE_ROW_CN, "group flex cursor-pointer items-center gap-0.5 rounded-md py-1 pr-1 text-text-secondary", listRowHover),
        )}
        style={rowIndent(depth)}
      >
        {/* 上级引导线：从父节点的竖线拐进本行图标（库行 depth=0 没有上级）。 */}
        {depth > 0 && <TreeGuideBranch from={railX(depth)} to={iconX(depth)} />}
        <span
          role="button"
          tabIndex={0}
          aria-label={isOpen ? t("doc.collapse") : t("doc.expand")}
          className="flex min-w-0 flex-1 items-center gap-1.5 rounded py-0.5 select-none focus:outline-none focus-visible:ring-1 focus-visible:ring-current"
          onClick={() => void toggle()}
          onKeyDown={(e) => {
            // → expand; ← collapse (same as body click toggle).
            if (e.key === "ArrowRight" && !isOpen) {
              e.preventDefault();
              if (openMode === "docs-view") {
                activateDocsView();
                enterFolder(dir.dir_id, dir.name);
              } else {
                void useDocTreeStore.getState().expandDir(dir.dir_id);
              }
            } else if (e.key === "ArrowLeft" && isOpen) {
              e.preventDefault();
              useDocTreeStore.getState().collapseDir(dir.dir_id);
            }
          }}
        >
          {/* 顶层 = 文档库：图标是库自己的（`DirMeta.icon`），展开态用
              文件夹开合表达；库内目录仍是文件夹图标。 */}
          {isLoading ? (
            <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin text-text-tertiary" aria-hidden />
          ) : isLibrary ? (
            <LibraryIcon icon={dir.icon} size={16} />
          ) : dir.kind === "user_favorites" ? (
            // 收藏夹是虚拟目录（内容是链接，不落文件）：用心形而不是文件夹，
            // 否则它看起来像一个真能往里放东西的目录。
            <Heart className="h-3.5 w-3.5 shrink-0 text-info" aria-hidden />
          ) : isOpen ? (
            <FolderOpen className="h-3.5 w-3.5 shrink-0 text-info" aria-hidden />
          ) : (
            <Folder className="h-3.5 w-3.5 shrink-0 text-info" aria-hidden />
          )}
          {/* `font-medium` 与 chat 侧边栏的 agent 名一致（见 SectionPane）——
              行高比 pm/harness/settings 密一档，字重保持同档才不会显轻。 */}
          {/* 项目/工作流目录的 `name` 是 id（路径要可推导），显示用标题；
              平台容器走 kind → i18n。 */}
          <span className="min-w-0 flex-1 truncate font-medium">
            {dirLabel(dir, libraryLabelsFrom(t), t(MINE_LABEL_KEY))}
          </span>
          {/* 数字属于名称一侧：放进右侧簇的话，`⋯` 一出现就被夹到中间。 */}
          {isOpen && childCount > 0 && (
            <span className="shrink-0 text-10 text-text-secondary">{childCount}</span>
          )}
          {/* Status chevron only — expand/collapse rides the row click. */}
          <ChevronRight
            className={cn(
              "h-3 w-3 shrink-0 text-text-tertiary transition-transform",
              isOpen && "rotate-90",
            )}
            aria-hidden
          />
        </span>
        <span className="hidden shrink-0 items-center group-hover:flex group-focus-within:flex has-[.row-menu-open]:flex">
          <RowActionsMenu
            actions={[
              {
                key: "new-doc",
                icon: <FilePlus2 className="h-3.5 w-3.5" />,
                label: t("doc.newDoc"),
                onSelect: () => onCreate("doc", dir.dir_id),
              },
              {
                key: "new-dir",
                icon: <FolderPlus className="h-3.5 w-3.5" />,
                label: t("doc.newDir"),
                onSelect: () => onCreate("dir", dir.dir_id),
              },
              {
                // 上传落到**这一行**的容器里：文件属于某个库 / 目录，
                // 不属于「所有库的外面」，所以没有全局上传入口了。
                key: "upload",
                icon: <Upload className="h-3.5 w-3.5" />,
                label: t("doc.upload.label"),
                onSelect: () => onRequestUpload(dir.dir_id),
              },
              {
                key: "edit",
                icon: <Pencil className="h-3.5 w-3.5" />,
                label: isLibrary ? t("doc.library.editTitle") : t("doc.rename"),
                onSelect: () =>
                  isLibrary
                    ? onEditLibrary(dir)
                    : onRename("dir", dir.dir_id, parentDirId, dir.name),
              },
              {
                key: "copy-path",
                icon: <Link2 className="h-3.5 w-3.5" />,
                label: t("doc.copyPath"),
                onSelect: () => copyPath(docPathOf(parentPath, dir.name)),
              },
              {
                key: "copy-to",
                icon: <Copy className="h-3.5 w-3.5" />,
                label: t("doc.copyTo"),
                onSelect: () =>
                  onRequestTransfer({
                    mode: "copy",
                    kind: "dir",
                    id: dir.dir_id,
                    name: dir.name,
                    parentDirId,
                  }),
              },
              {
                key: "move-to",
                icon: <FolderInput className="h-3.5 w-3.5" />,
                label: t("doc.moveTo"),
                onSelect: () =>
                  onRequestTransfer({
                    mode: "move",
                    kind: "dir",
                    id: dir.dir_id,
                    name: dir.name,
                    parentDirId,
                  }),
              },
              {
                key: "delete",
                icon: <Trash2 className="h-3.5 w-3.5" />,
                label: t("doc.delete"),
                danger: true,
                onSelect: () => onRequestDelete({ kind: "dir", dir, parentDirId }),
              },
            ]}
          />
        </span>
      </div>

      {(isOpen || childCreating) && (
        <TreeGuideGroup railX={railX(depth + 1)}>
          {isOpen && (
            <DirContents
              dirId={dir.dir_id}
              depth={depth + 1}
              nodes={nodes}
              expanded={expanded}
              loadingDirs={loadingDirs}
              selectedDocId={selectedDocId}
              editing={editing}
              onEditChange={onEditChange}
              onRequestDelete={onRequestDelete}
              onCreate={onCreate}
              onRename={onRename}
              onRequestUpload={onRequestUpload}
              onRequestTransfer={onRequestTransfer}
              onLoadDir={onLoadDir}
              onEditLibrary={onEditLibrary}
            />
          )}
          {childCreating && (
            <CreateRow
              kind={editing.kind}
              depth={depth + 1}
              parentDirId={dir.dir_id}
              onDone={() => onEditChange(null)}
            />
          )}
        </TreeGuideGroup>
      )}
    </div>
  );

  async function toggle() {
    // Tree row: each click toggles expand/collapse. Docs-view mode also
    // focuses the folder overview; editor-panel mode only mutates the tree.
    if (openMode === "docs-view") activateDocsView();
    if (isOpen) {
      const tree = useDocTreeStore.getState();
      if (openMode === "docs-view") {
        useDocEditorStore.getState().focusExplorer();
      }
      const libId = libraryIdOwningDir(dir.dir_id, tree.nodes);
      tree.selectNode({ kind: "dir", id: dir.dir_id, name: dir.name });
      if (libId) tree.setFocusedLibrary(libId);
      tree.setFocusedDir(dir.dir_id === libId ? null : dir.dir_id);
      tree.collapseDir(dir.dir_id);
      return;
    }
    if (openMode === "editor-panel") {
      const tree = useDocTreeStore.getState();
      const libId = libraryIdOwningDir(dir.dir_id, tree.nodes);
      tree.selectNode({ kind: "dir", id: dir.dir_id, name: dir.name });
      if (libId) tree.setFocusedLibrary(libId);
      tree.setFocusedDir(dir.dir_id === libId ? null : dir.dir_id);
      await tree.expandDir(dir.dir_id);
      return;
    }
    enterFolder(dir.dir_id, dir.name);
  }
}

/** 文档行 */
function DocRow({
  doc,
  parentDirId,
  parentPath,
  depth,
  selectedDocId,
  editing,
  onEditChange,
  onRequestDelete,
  onRename,
  onRequestTransfer,
}: {
  doc: DocMeta;
  parentDirId: string;
  /** 父目录的库内路径 —— 复制路径用。 */
  parentPath: string;
  depth: number;
  selectedDocId: string | null;
  editing: InlineEdit;
  onEditChange: (e: InlineEdit) => void;
  onRequestDelete: (t: DeleteTarget) => void;
  onRename: (kind: "dir" | "doc", id: string, parentDirId: string, value: string) => void;
  onRequestTransfer: (target: TransferTarget) => void;
}) {
  const { t } = useTranslation();
  const copyPath = useCopyPath();
  // 一行一份状态：行本身是组件，进度只重渲染这一行，不必往上抬。
  const download = useDocDownloads();
  const activateDocsView = useActivateDocsView();
  const openMode = useDocTreeOpenMode();
  // 「添加到对话」的落点：右侧面板和 Chat 同屏，所以这一页里的 add to chat
  // 和文件树的那个是同一件事（见 `lib/addToChat`）。按行订阅，和上面两个
  // 布尔选择器同理 —— 逐层透传要改四层签名。
  const addToChatTarget = useAddToChatTarget(useAgentStore((s) => s.selectedAgentId));
  const rowRef = useRef<HTMLDivElement>(null);
  const docLibraryPath = docPathOf(parentPath, docFileName(doc));
  const requestOpen = useDocEditorStore((s) => s.requestOpen);
  const openDocEntry = useFileEditorStore((s) => s.openDocEntry);
  // 按行订阅而不是逐层透传：两个选择器都只返回布尔值，`openingDocId` 只在
  // 开档 / 结束各翻转一次，一行最多跟着重渲染两次；透传则要改
  // DirContents / LibraryRow / DirRow / DocRow 四层签名（树是递归的）。
  const openingThis = useDocEditorStore((s) => s.openingDocId === doc.doc_id);
  const openingOther = useDocEditorStore((s) => Boolean(s.openingDocId));
  // editor-panel: also treat a loading FileEditorPanel doc tab as "opening"
  // so the row highlights immediately on click (same "选中跟着点击走" rule).
  const editorPanelOpeningThis = useFileEditorStore(
    (s) =>
      openMode === "editor-panel" &&
      s.openFiles.some((f) => f.kind === "doc" && f.docId === doc.doc_id && f.loading),
  );
  // 选中态跟着「点击」走，而不是跟着「已加载」走：点下去高亮立刻搬到这一行、
  // 原来那行让位。否则请求这段时间里整棵树一动不动 —— 那正是「卡住」的观感。
  const selected =
    openMode === "editor-panel"
      ? editorPanelOpeningThis || selectedDocId === doc.doc_id
      : openingThis || (!openingOther && selectedDocId === doc.doc_id);

  if (editing?.mode === "rename" && editing.kind === "doc" && editing.id === doc.doc_id) {
    return (
      <RenameRow
        initial={doc.name}
        depth={depth}
        onSubmit={async (name) => {
          // Prefer the FileEditorPanel tab's version after a panel save —
          // the tree row's `doc.version` can lag until the next refreshDir.
          const openTab = useFileEditorStore
            .getState()
            .openFiles.find((f) => f.kind === "doc" && f.docId === doc.doc_id);
          const baseVersion = openTab?.docVersion ?? doc.version;
          const ok = await useDocTreeStore
            .getState()
            .renameDoc(doc.doc_id, parentDirId, baseVersion, name);
          // 改名后名称变了，编辑器打开的最新元数据也需刷新（重拉）
          if (ok && useDocEditorStore.getState().doc?.meta.doc_id === doc.doc_id) {
            await useDocEditorStore.getState().reload();
          }
          onEditChange(null);
          return ok;
        }}
        onCancel={() => onEditChange(null)}
      />
    );
  }

  return (
    <div role="treeitem" aria-selected={selected} aria-busy={openingThis || undefined}>
      <div
        ref={rowRef}
        className={cn(
          cn(TREE_GUIDE_ROW_CN, "group flex items-center gap-1 rounded-md py-1 pr-1 text-text-secondary", listRowHover),
          selected &&
            // 选中态只吃背景色，字不跟着变 accent —— 文字 + 背景双高亮太刺眼
            // （`listRowSelected` 的约定：只染底色，label 保留自身前景色）。
            listRowSelected,
        )}
        style={rowIndent(depth)}
      >
        {/* 上级引导线（同目录行）。 */}
        {depth > 0 && <TreeGuideBranch from={railX(depth)} to={iconX(depth)} />}
        <button
          type="button"
          onClick={() => {
            // Select always. Docs view still opens on single click (workbench
            // affordance). Right-rail editor-panel matches workspace FileTree:
            // click = select only; open is onDoubleClick below.
            useDocTreeStore
              .getState()
              .selectNode({ kind: "doc", id: doc.doc_id, name: doc.name });
            rememberLibraryForDoc(doc.doc_id);
            if (openMode === "editor-panel") return;
            activateDocsView();
            void requestOpen(doc.doc_id);
          }}
          onDoubleClick={() => {
            if (openMode !== "editor-panel") return;
            useDocTreeStore
              .getState()
              .selectNode({ kind: "doc", id: doc.doc_id, name: doc.name });
            rememberLibraryForDoc(doc.doc_id);
            openDocEntry(
              docEntryFromMeta(doc, docPathOf(parentPath, docFileName(doc))),
            );
          }}
          className="flex min-w-0 flex-1 items-center gap-1.5 py-0.5 text-left select-none"
        >
          {/* 和工作区同一张扩展名 → 图标表（Seti），所以 .pdf / .docx / .xlsx /
              Markdown 在两侧长得一样；`ext` 为空的普通文档按 .md 取图标。 */}
          <SetiIcon
            name={getFileIcon(docFileName(doc)).name}
            size={14}
          />
          {/* 字重恒定，不靠 selected 切换 —— 否则同一棵树里目录恒 medium、
              文件只在选中时 medium，展开一层就忽粗忽细。选中态由行底色
              （accent/10 + accent 文字色）承担，见上方容器。 */}
          <span className="truncate font-medium">{doc.name}</span>
          {/* 导入的文件条目：标出格式，否则同名的 a.pdf / a.docx 长得一样，
              用户也看不出它不能被当文本编辑。与目录行的数字同理 —— 它是
              名称一侧的信息，不进右侧簇。 */}
          {doc.ext ? (
            <span className="shrink-0 text-[10px] uppercase text-text-tertiary">
              {doc.ext}
            </span>
          ) : null}
        </button>
        {/* 与库行 / 目录行同一套：操作收成一枚 `⋯`，hover 时才出现。
            打开中这一行的 spinner 挂在同一簇的末尾（zero gap），不做它的兄弟
            节点 —— 行容器的 `gap-1` 会在两者之间开一个 4px 的洞，而且 hover
            才出现的 `⋯` 会把 indicator 顶得左右横跳（SidebarEntityRow 的约定）。 */}
        <span className="flex shrink-0 items-center gap-0">
          <DocDownloadBar state={download.states[doc.doc_id]} />
          <FavoriteButton
            docId={doc.doc_id}
            favorited={doc.favorited}
            revealOnHover
          />
          <span className="hidden items-center group-hover:flex group-focus-within:flex has-[.row-menu-open]:flex">
            <RowActionsMenu
              contextTarget={rowRef}
              actions={[
                // 只在右侧面板出现：文档库自己那一页旁边没有对话（`openMode`
                // 是 `docs-view`），那里放一个没有落点的入口只会变成灰按钮。
                ...(openMode === "editor-panel"
                  ? [
                      {
                        key: "add-to-chat",
                        icon: <MessageSquarePlus className="h-3.5 w-3.5" />,
                        label: t("workspace.contextMenu.addToChat"),
                        // 没有可落笔的会话（未选中 bot / 只读会话）就没有落点。
                        disabled: addToChatTarget === null,
                        onSelect: () =>
                          attachWorkspaceRef(addToChatTarget, {
                            // 库内路径就是这个文档在对话里的可点地址：agent 用
                            // `doc_read` 读的也是它，`doc:` 前缀只是让同 id 的
                            // 文件引用与文档引用不互相顶掉。
                            id: `doc:${doc.doc_id}`,
                            type: "file",
                            name: doc.name,
                            absPath: docLibraryPath,
                          }),
                      },
                    ]
                  : []),
                {
                  key: "rename",
                  icon: <Pencil className="h-3.5 w-3.5" />,
                  label: t("doc.rename"),
                  onSelect: () => onRename("doc", doc.doc_id, parentDirId, doc.name),
                },
                {
                  // 下载 = 把 `/file` 那份字节落盘；能 view 就能下载（无独立权限位），
                  // 所以这一项恒在，不查 ACL。
                  key: "download",
                  icon: <Download className="h-3.5 w-3.5" />,
                  label: t("doc.download"),
                  onSelect: () => download.start(doc),
                },
                {
                  key: "copy-path",
                  icon: <Link2 className="h-3.5 w-3.5" />,
                  label: t("doc.copyPath"),
                  onSelect: () => copyPath(docLibraryPath),
                },
                {
                  key: "copy-to",
                  icon: <Copy className="h-3.5 w-3.5" />,
                  label: t("doc.copyTo"),
                  onSelect: () =>
                    onRequestTransfer({
                      mode: "copy",
                      kind: "doc",
                      id: doc.doc_id,
                      name: doc.name,
                      parentDirId,
                    }),
                },
                {
                  key: "move-to",
                  icon: <FolderInput className="h-3.5 w-3.5" />,
                  label: t("doc.moveTo"),
                  onSelect: () =>
                    onRequestTransfer({
                      mode: "move",
                      kind: "doc",
                      id: doc.doc_id,
                      name: doc.name,
                      parentDirId,
                    }),
                },
                {
                  key: "delete",
                  icon: <Trash2 className="h-3.5 w-3.5" />,
                  label: t("doc.delete"),
                  danger: true,
                  onSelect: () => onRequestDelete({ kind: "doc", doc, parentDirId }),
                },
              ]}
            />
          </span>
          {openingThis && (
            <Loader2 className="h-3.5 w-3.5 animate-spin text-[var(--color-accent)]" aria-hidden />
          )}
        </span>
      </div>
    </div>
  );
}

/** inline 新建行（Enter 提交 / Esc 取消） */
function CreateRow({
  kind,
  depth,
  parentDirId,
  onDone,
}: {
  kind: "dir" | "doc";
  depth: number;
  parentDirId: string;
  onDone: () => void;
}) {
  const { t } = useTranslation();
  const [value, setValue] = useState("");

  const submit = async () => {
    const name = value.trim();
    if (!name) {
      onDone();
      return;
    }
    if (kind === "dir") {
      await useDocTreeStore.getState().createDir(parentDirId, name);
    } else {
      await useDocTreeStore.getState().createDoc(parentDirId, name);
    }
    onDone();
  };

  return (
    <div style={rowIndent(depth)} className={cn(TREE_GUIDE_ROW_CN, "py-0.5 pr-1")}>
      {depth > 0 && <TreeGuideBranch from={railX(depth)} to={iconX(depth)} />}
      <input
        autoFocus
        value={value}
        placeholder={kind === "dir" ? t("doc.dirNamePlaceholder") : t("doc.docNamePlaceholder")}
        onChange={(e) => setValue(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter") void submit();
          else if (e.key === "Escape") onDone();
        }}
        onBlur={() => void submit()}
        className="w-full rounded border border-[var(--color-accent)] bg-input px-1.5 py-0.5 text-xs outline-none"
        aria-label={kind === "dir" ? t("doc.newDir") : t("doc.newDoc")}
      />
    </div>
  );
}

/** inline 重命名行 */
function RenameRow({
  initial,
  depth,
  onSubmit,
  onCancel,
}: {
  initial: string;
  depth: number;
  onSubmit: (name: string) => Promise<boolean>;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const [value, setValue] = useState(initial);
  const inputRef = useRef<HTMLInputElement>(null);

  // 全选现有名字，方便直接替换
  useEffect(() => {
    inputRef.current?.focus();
    inputRef.current?.select();
  }, []);

  const submit = async () => {
    const name = value.trim();
    if (!name) {
      onCancel();
      return;
    }
    const ok = await onSubmit(name);
    if (!ok) onCancel();
  };

  return (
    <div style={rowIndent(depth)} className="py-0.5 pr-1">
      <input
        ref={inputRef}
        value={value}
        onChange={(e) => setValue(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter") void submit();
          else if (e.key === "Escape") onCancel();
        }}
        onBlur={() => void submit()}
        className="w-full rounded border border-[var(--color-accent)] bg-input px-1.5 py-0.5 text-xs outline-none"
        aria-label={t("doc.rename")}
      />
    </div>
  );
}
