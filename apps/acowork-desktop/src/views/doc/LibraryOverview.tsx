/**
 * LibraryOverview — center pane for a library root or a folder inside it.
 *
 * Lists **every** direct child (folders then documents) with client-side
 * pagination. Rename / delete appear on a row when the caller may manage
 * that node (admin ∨ creator — same gate as `DocInfoCard`).
 */

import { useEffect, useMemo, useRef, useState } from "react";
import {
  ChevronLeft,
  ChevronRight,
  Copy,
  Download,
  FilePlus2,
  FileText,
  Folder,
  FolderInput,
  Link2,
  Loader2,
  Pencil,
  Trash2,
  Upload,
} from "lucide-react";
import { ConfirmDialog } from "../../components/common/ConfirmDialog";
import { OverlayScrollbar } from "../../components/common/OverlayScrollbar";
import { SetiIcon } from "../../components/common/SetiIcon";
import { showToast } from "../../components/common/ToastProvider";
import { useUploadingFiles } from "../../components/common/uploadProgress";
import { UploadingFileChips } from "../../components/chat/uploadProgress";
import { getFileIcon } from "../../components/workspace/FileTree/fileIcons";
import { useTranslation } from "../../i18n/useTranslation";
import { DOC_ROOT_DIR_ID, docFileName, docPathOf } from "../../lib/doc-types";
import { dirLabel, libraryLabelsFrom, realPathOf } from "../../lib/userDocs";
import type { DirMeta, DocMeta, LibraryMeta } from "../../lib/doc-types";
import { cardSurface, docTopBarRow, listRowHover } from "../../lib/ui-styles";
import { cn } from "../../lib/utils";
import { useAuthStore } from "../../stores/authStore";
import { useDocEditorStore } from "../../stores/doc/editorStore";
import { useDocHealthStore } from "../../stores/doc/healthStore";
import { useDocTreeStore } from "../../stores/doc/treeStore";
import type { UserAccount } from "../../lib/types";
import { useResolvedMembers } from "../pm/pmMembers";
import { DOC_IMPORT_ACCEPT } from "../../lib/doc-api";
import { DocBreadcrumb } from "./DocBreadcrumb";
import {
  DocDownloadBar,
  DocTransferDialog,
  useCopyPath,
  useDocDownloads,
} from "./docTransfer";
import type { TransferTarget } from "./docTransfer";
import { ReviewQueue } from "./ReviewQueue";
import { LibraryIcon } from "./LibraryIcon";
import { RowActionsMenu } from "./RowActionsMenu";
import { FavoriteButton } from "../../components/doc/FavoriteButton";
import {
  dirBreadcrumbPath,
  enterFolder,
  libraryIdOwningDir,
  rememberLibraryForDoc,
} from "./docNav";

const PAGE_SIZE = 20;

type OverviewEntry =
  | { kind: "dir"; dir: DirMeta }
  | { kind: "doc"; doc: DocMeta };

type RenameState = { kind: "dir" | "doc"; id: string; name: string };
type DeleteTarget =
  | { kind: "dir"; dir: DirMeta }
  | { kind: "doc"; doc: DocMeta };

/** Same manage gate as DocInfoCard / server `check_manage`: admin ∨ creator. */
function canMutate(
  creator: string | null | undefined,
  account: UserAccount | null,
): boolean {
  return !!account && (account.role === "admin" || (!!creator && creator === account.user_id));
}

export function LibraryOverview({ libraryId }: { libraryId: string }) {
  const { t } = useTranslation();
  const account = useAuthStore((s) => s.account);
  const healthy = useDocHealthStore((s) => s.healthy);
  const root = useDocTreeStore((s) => s.nodes[DOC_ROOT_DIR_ID]);
  const nodes = useDocTreeStore((s) => s.nodes);
  const focusedDirId = useDocTreeStore((s) => s.focusedDirId);
  const viewDirId = focusedDirId && focusedDirId !== libraryId ? focusedDirId : libraryId;
  const atLibraryRoot = viewDirId === libraryId;
  const node = nodes[viewDirId];
  const loading = useDocTreeStore((s) => !!s.loadingDirs[viewDirId]);
  const loadDir = useDocTreeStore((s) => s.loadDir);
  const createDoc = useDocTreeStore((s) => s.createDoc);
  const [creating, setCreating] = useState(false);
  const [page, setPage] = useState(1);
  const [renaming, setRenaming] = useState<RenameState | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<DeleteTarget | null>(null);
  const [deleting, setDeleting] = useState(false);
  // 「复制路径 / 复制到… / 移动到…」：与左侧树共用一套实现（docTransfer.tsx）。
  const [transfer, setTransfer] = useState<TransferTarget | null>(null);
  const { uploadingFiles, begin: beginUpload, cancel: cancelUpload } = useUploadingFiles();
  const uploading = uploadingFiles.length > 0;
  const uploadInputRef = useRef<HTMLInputElement>(null);
  const copyPath = useCopyPath();
  // 下载进度按 docId 存在面板层（行是 map 出来的，hook 不能进循环）。
  const download = useDocDownloads();
  const userDocs = useDocTreeStore((s) => s.userDocs);

  const library = useMemo<LibraryMeta | null>(
    () => root?.dirs.find((d) => d.dir_id === libraryId) ?? null,
    [root, libraryId],
  );

  const libraryLabels = useMemo(() => libraryLabelsFrom(t), [t]);
  const mineLabel = t("doc.library.mine");
  const crumbs = useMemo(
    () => dirBreadcrumbPath(viewDirId, nodes, libraryLabels, mineLabel),
    [viewDirId, nodes, libraryLabels, mineLabel],
  );

  const folderName = useMemo(() => {
    if (atLibraryRoot) return null;
    return crumbs[crumbs.length - 1]?.name ?? viewDirId;
  }, [atLibraryRoot, crumbs, viewDirId]);

  useEffect(() => {
    setPage(1);
    setRenaming(null);
    setDeleteTarget(null);
  }, [viewDirId]);

  useEffect(() => {
    if (focusedDirId && libraryIdOwningDir(focusedDirId, nodes) !== libraryId) {
      useDocTreeStore.getState().setFocusedDir(null);
    }
  }, [focusedDirId, libraryId, nodes]);

  const ownerMembers = useMemo(
    () =>
      library?.creator
        ? [{ instance_id: library.creator, kind: "user" as const, added_at: "" }]
        : [],
    [library?.creator],
  );
  const owners = useResolvedMembers(ownerMembers);
  const ownerName = owners[0]?.displayName ?? library?.creator ?? null;

  // Direct children only — folders first (name), then docs (updated_at desc).
  const entries = useMemo<OverviewEntry[]>(() => {
    if (!node) return [];
    const dirs = node.dirs
      .filter((d) => !d.deleted)
      .slice()
      .sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: "base" }))
      .map((dir) => ({ kind: "dir" as const, dir }));
    const docs = node.files
      .filter((f) => !f.deleted)
      .slice()
      // 收藏夹保持服务端顺序（最近收藏在前）：窗口只有一页，本地再排一次
      // 会让「第 1 页最新」这个约定在页内失真。
      .sort((a, b) =>
        node.kind === "user_favorites"
          ? 0
          : (b.updated_at ?? "").localeCompare(a.updated_at ?? ""),
      )
      .map((doc) => ({ kind: "doc" as const, doc }));
    return [...dirs, ...docs];
  }, [node]);

  // 收藏夹是**虚拟目录**：条目是服务端按收藏索引解析出来的链接，且它是分页
  // 返回的（`node.files` 只有当前窗口，`node.total` 是索引里的总条数）。所以
  // 这一层的分页归服务端，前端的 `page` 只是窗口起点；其余目录照旧客户端切页。
  //
  // kind 从**父层**的 dirs 里读，不等收藏夹自己的节点加载完才认出它是收藏夹
  // （否则第一次进入会先整层拉一次、再按窗口重拉一次）。
  const serverPaged =
    (nodes[libraryId]?.dirs.find((d) => d.dir_id === viewDirId)?.kind ??
      node?.kind) === "user_favorites";
  const totalCount = serverPaged ? (node?.total ?? 0) : entries.length;
  const totalPages = Math.max(1, Math.ceil(totalCount / PAGE_SIZE));
  const currentPage = Math.min(page, totalPages);
  const pageEntries = serverPaged
    ? entries
    : entries.slice((currentPage - 1) * PAGE_SIZE, currentPage * PAGE_SIZE);
  const rangeStart = totalCount === 0 ? 0 : (currentPage - 1) * PAGE_SIZE + 1;
  const rangeEnd = Math.min(currentPage * PAGE_SIZE, totalCount);

  useEffect(() => {
    if (serverPaged) {
      // 窗口由服务端切：offset 跟着页码走。`page` 越界时下面的 clamp 会把它
      // 拉回最后一页，不停在空窗口上。
      void loadDir(viewDirId, { offset: (page - 1) * PAGE_SIZE, limit: PAGE_SIZE });
      return;
    }
    void loadDir(viewDirId);
  }, [viewDirId, page, serverPaged, loadDir]);

  // 收藏夹的页数来自服务端的 `total`：删掉最后几条后当前页可能已经不存在。
  useEffect(() => {
    if (page > totalPages) setPage(totalPages);
  }, [page, totalPages]);

  // 收藏夹的「N 篇文档」必须是索引总数（`total`），不是这一页的条数 —— 否则
  // 头部会写「20 篇文档」而翻页显示 3 页。
  const docCount = serverPaged
    ? totalCount
    : (node?.files.filter((f) => !f.deleted).length ?? 0);
  const dirCount = node?.dirs.filter((d) => !d.deleted).length ?? 0;
  const empty = !loading && totalCount === 0;

  /**
   * 上传到正在浏览的目录（`viewDirId`）。
   *
   * 入口在头部、和「新建文档」并排：两者都是「往这个目录加东西」，位置相同
   * 才不用先想「这个按钮管的是哪儿」。目标不靠猜 —— 就是面包屑指的这层。
   */
  const handleUpload = async (files: FileList | null) => {
    if (!files || files.length === 0) return;
    try {
      const created = await useDocTreeStore
        .getState()
        .importFiles(viewDirId, Array.from(files), (f) => beginUpload(f));
      if (created.length > 0) {
        showToast({
          type: "success",
          message: t("doc.upload.uploaded", { count: created.length }),
        });
      }
    } finally {
      // 允许重复选同一个文件（否则 change 不再触发）
      if (uploadInputRef.current) uploadInputRef.current.value = "";
    }
  };

  /** 本目录的库内路径 —— 行内条目的完整地址由它 + 名字拼出。 */
  const viewPath = node?.path ?? "";

  const openDoc = (docId: string) => {
    rememberLibraryForDoc(docId);
    void useDocEditorStore.getState().requestOpen(docId);
  };

  const handleNewDoc = async () => {
    if (creating || healthy === false) return;
    setCreating(true);
    try {
      const meta = await createDoc(viewDirId, t("doc.untitled"));
      if (!meta) {
        showToast({ type: "error", message: t("doc.createDocFailed") });
        return;
      }
      rememberLibraryForDoc(meta.doc_id);
    } finally {
      setCreating(false);
    }
  };

  const submitRename = async (next: string) => {
    if (!renaming) return;
    const name = next.trim();
    if (!name || name === renaming.name) {
      setRenaming(null);
      return;
    }
    const store = useDocTreeStore.getState();
    let ok = false;
    if (renaming.kind === "dir") {
      ok = await store.renameDir(renaming.id, viewDirId, name);
    } else {
      const doc = node?.files.find((f) => f.doc_id === renaming.id);
      if (!doc) {
        setRenaming(null);
        return;
      }
      ok = await store.renameDoc(renaming.id, viewDirId, doc.version, name);
      if (ok && useDocEditorStore.getState().doc?.meta.doc_id === renaming.id) {
        await useDocEditorStore.getState().reload();
      }
    }
    if (!ok) {
      showToast({ type: "error", message: t("doc.info.saveFailed") });
    }
    setRenaming(null);
  };

  const confirmDelete = async () => {
    if (!deleteTarget || deleting) return;
    setDeleting(true);
    try {
      const store = useDocTreeStore.getState();
      let ok = false;
      const name =
        deleteTarget.kind === "dir" ? deleteTarget.dir.name : deleteTarget.doc.name;
      if (deleteTarget.kind === "dir") {
        ok = await store.deleteDir(deleteTarget.dir.dir_id, viewDirId);
      } else {
        ok = await store.deleteDoc(deleteTarget.doc.doc_id, viewDirId);
      }
      if (ok) {
        showToast({ type: "success", message: t("doc.deletedToTrash", { name }) });
      } else {
        showToast({ type: "error", message: t("doc.info.saveFailed") });
      }
    } finally {
      setDeleting(false);
      setDeleteTarget(null);
    }
  };

  if (!library) {
    return (
      <div className="flex h-full items-center justify-center text-xs text-text-tertiary">
        {t("doc.library.overviewMissing")}
      </div>
    );
  }

  return (
    <div className="flex h-full flex-col overflow-hidden">
      <div className={docTopBarRow}>
        <DocBreadcrumb path={crumbs} />
        {/* 审核入口：文档打开时它在路径栏（DocPathBar）里，这里是库概览的
            同一入口 —— 没有它，概览页就完全看不到待审核提醒。 */}
        <ReviewQueue />
      </div>

      <OverlayScrollbar fill="flex" className="p-4">
        <div className="mx-auto flex w-full max-w-2xl flex-col gap-5">
          <header className="flex items-start gap-3">
            {atLibraryRoot ? (
              <LibraryIcon icon={library.icon} size={40} />
            ) : (
              <Folder className="h-10 w-10 shrink-0 text-text-tertiary" aria-hidden />
            )}
            <div className="min-w-0 flex-1">
              <h2 className="truncate text-sm font-semibold text-text">
                {atLibraryRoot ? dirLabel(library, libraryLabels, mineLabel) : folderName}
              </h2>
              {atLibraryRoot ? (
                <p className="mt-1 text-11 text-text-tertiary">
                  {library.description || t("doc.library.noDescription")}
                </p>
              ) : null}
              <p className="mt-2 text-10 text-text-tertiary">
                {atLibraryRoot && (
                  <>
                    {t("doc.library.owner")}: {ownerName ?? t("doc.library.unknownOwner")}
                    {" · "}
                  </>
                )}
                {t("doc.info.contentsValue", { docs: docCount, dirs: dirCount })}
              </p>
            </div>
            <input
              ref={uploadInputRef}
              type="file"
              multiple
              accept={DOC_IMPORT_ACCEPT}
              className="hidden"
              aria-label={t("doc.upload.label")}
              onChange={(e) => void handleUpload(e.target.files)}
            />
            <button
              type="button"
              disabled={healthy === false || uploading}
              onClick={() => uploadInputRef.current?.click()}
              className="flex shrink-0 items-center gap-1 rounded-full bg-black/[0.06] px-3 py-1.5 text-xs font-medium text-text-secondary transition-colors hover:bg-[var(--color-accent)]/10 disabled:cursor-not-allowed disabled:opacity-40 disabled:hover:bg-[var(--color-accent)]/10 dark:bg-white/10 dark:hover:bg-[var(--color-accent)]/15"
            >
              {uploading ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden />
              ) : (
                <Upload className="h-3.5 w-3.5" aria-hidden />
              )}
              {t("doc.upload.label")}
            </button>
            <button
              type="button"
              disabled={healthy === false || creating}
              onClick={() => void handleNewDoc()}
              className="btn-accent flex shrink-0 items-center gap-1 rounded-full px-3 py-1.5 text-xs font-medium disabled:cursor-not-allowed disabled:opacity-40"
            >
              {creating ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden />
              ) : (
                <FilePlus2 className="h-3.5 w-3.5" aria-hidden />
              )}
              {t("doc.newDoc")}
            </button>
          </header>

          {/* 正在上传的文件：文件名 + 已传字节 + 取消（与左侧树共用同一套）。 */}
          {uploadingFiles.length > 0 && (
            <div className="flex flex-col gap-1">
              <UploadingFileChips files={uploadingFiles} onCancel={cancelUpload} />
            </div>
          )}

          {loading && !node ? (
            <div className="flex items-center justify-center gap-2 py-10 text-xs text-text-tertiary">
              <Loader2 className="h-4 w-4 animate-spin" aria-hidden />
              {t("common.loading")}
            </div>
          ) : empty ? (
            // CTA lives in the header only — a second "New document" here
            // doubles the same action in an empty pane.
            <div className="flex flex-col items-center gap-2 rounded-[14px] border border-dashed border-black/[0.08] px-4 py-10 text-center text-text-tertiary dark:border-white/12">
              <FileText className="h-8 w-8 opacity-50" aria-hidden />
              <p className="text-xs font-medium text-text-secondary">
                {t("doc.library.overviewEmptyTitle")}
              </p>
              <p className="max-w-sm text-11">{t("doc.library.overviewEmptyHint")}</p>
            </div>
          ) : (
            <section>
              {/* SettingsSection title outside soft body. */}
              <div className="mb-2 flex items-center justify-between gap-2 px-0.5">
                <h3 className="text-[length:var(--ui-text-size)] font-semibold text-text-tertiary">
                  {t("doc.library.contents")}
                </h3>
                <span className="text-10 text-text-tertiary">
                  {t("doc.library.pageShowing", {
                    start: rangeStart,
                    end: rangeEnd,
                    total: totalCount,
                  })}
                </span>
              </div>

              {/* The pane's only content block: it floats on the panel the way
                  the home cards float on the page, so it wears the SAME card
                  face + lift (`cardSurface`) instead of a concave grey slab.
                  Rows stay hairline-separated INSIDE the card — a 13-row list
                  is one surface, not 13 cards. */}
              <div className={cardSurface}>
              <ul className="divide-y divide-border-divider">
                {pageEntries.map((entry) => {
                  if (entry.kind === "dir") {
                    const { dir } = entry;
                    const mutable = canMutate(dir.creator, account);
                    const isRenaming =
                      renaming?.kind === "dir" && renaming.id === dir.dir_id;
                    return (
                      <li key={`dir-${dir.dir_id}`} className={cn("group", listRowHover)}>
                        {isRenaming ? (
                          <OverviewRenameInput
                            initial={dir.name}
                            onSubmit={(name) => void submitRename(name)}
                            onCancel={() => setRenaming(null)}
                          />
                        ) : (
                          <div className="flex items-center gap-1 px-2 py-1.5">
                            <button
                              type="button"
                              onClick={() => enterFolder(dir.dir_id, dir.name)}
                              className="flex min-w-0 flex-1 items-center gap-2 rounded px-1 py-0.5 text-left text-xs text-text-secondary"
                            >
                              <Folder
                                className="h-3.5 w-3.5 shrink-0 text-text-tertiary"
                                aria-hidden
                              />
                              <span className="min-w-0 flex-1 truncate">
                                {dirLabel(dir, libraryLabels, mineLabel)}
                              </span>
                            </button>
                            <div className="shrink-0 opacity-0 transition-opacity group-hover:opacity-100 group-focus-within:opacity-100">
                              <RowActionsMenu
                                disabled={healthy === false}
                                actions={[
                                  {
                                    key: "rename",
                                    disabled: !mutable,
                                    icon: <Pencil className="h-3.5 w-3.5" />,
                                    label: t("doc.rename"),
                                    onSelect: () =>
                                      setRenaming({
                                        kind: "dir",
                                        id: dir.dir_id,
                                        name: dir.name,
                                      }),
                                  },
                                  {
                                    key: "copy-path",
                                    icon: <Link2 className="h-3.5 w-3.5" />,
                                    label: t("doc.copyPath"),
                                    // `realPathOf` 优先：根层的项目目录显示的是项目名，
                                    // 真实路径是 `Projects/<project_id>`（服务端给的 path）。
                                    onSelect: () =>
                                      copyPath(
                                        realPathOf(dir, userDocs) ?? docPathOf(viewPath, dir.name),
                                      ),
                                  },
                                  {
                                    key: "copy-to",
                                    icon: <Copy className="h-3.5 w-3.5" />,
                                    label: t("doc.copyTo"),
                                    onSelect: () =>
                                      setTransfer({
                                        mode: "copy",
                                        kind: "dir",
                                        id: dir.dir_id,
                                        name: dir.name,
                                        parentDirId: viewDirId,
                                      }),
                                  },
                                  {
                                    key: "move-to",
                                    icon: <FolderInput className="h-3.5 w-3.5" />,
                                    label: t("doc.moveTo"),
                                    onSelect: () =>
                                      setTransfer({
                                        mode: "move",
                                        kind: "dir",
                                        id: dir.dir_id,
                                        name: dir.name,
                                        parentDirId: viewDirId,
                                      }),
                                  },
                                  {
                                    key: "delete",
                                    disabled: !mutable,
                                    icon: <Trash2 className="h-3.5 w-3.5" />,
                                    label: t("doc.delete"),
                                    danger: true,
                                    onSelect: () => setDeleteTarget({ kind: "dir", dir }),
                                  },
                                ]}
                              />
                            </div>
                          </div>
                        )}
                      </li>
                    );
                  }

                  const { doc } = entry;
                  const mutable = canMutate(doc.creator, account);
                  const isRenaming =
                    renaming?.kind === "doc" && renaming.id === doc.doc_id;
                  return (
                    <li key={`doc-${doc.doc_id}`} className={cn("group", listRowHover)}>
                      {isRenaming ? (
                        <OverviewRenameInput
                          initial={doc.name}
                          onSubmit={(name) => void submitRename(name)}
                          onCancel={() => setRenaming(null)}
                        />
                      ) : (
                        <div className="flex items-center gap-1 px-2 py-1.5">
                          <button
                            type="button"
                            onClick={() => openDoc(doc.doc_id)}
                            className="flex min-w-0 flex-1 items-center gap-2 rounded px-1 py-0.5 text-left text-xs text-text-secondary"
                          >
                            <SetiIcon
                              name={getFileIcon(docFileName(doc)).name}
                              size={14}
                            />
                            <span className="min-w-0 flex-1 truncate">{doc.name}</span>
                            <DocDownloadBar state={download.states[doc.doc_id]} />
                            {doc.updated_at && (
                              <span className="shrink-0 text-10 text-text-tertiary">
                                {doc.updated_at.slice(0, 10)}
                              </span>
                            )}
                          </button>
                          {/* 收藏：已收藏恒显（长列表要能扫），未收藏 hover 才出现。
                              导入文件（pdf/docx/…）打开即移交托管应用、没有路径栏，
                              这颗心是它们唯一的收藏入口。 */}
                          <FavoriteButton
                            docId={doc.doc_id}
                            favorited={doc.favorited}
                            revealOnHover
                          />
                          <div className="shrink-0 opacity-0 transition-opacity group-hover:opacity-100 group-focus-within:opacity-100">
                            <RowActionsMenu
                              disabled={healthy === false}
                              actions={[
                                {
                                  key: "rename",
                                  disabled: !mutable,
                                  icon: <Pencil className="h-3.5 w-3.5" />,
                                  label: t("doc.rename"),
                                  onSelect: () =>
                                    setRenaming({
                                      kind: "doc",
                                      id: doc.doc_id,
                                      name: doc.name,
                                    }),
                                },
                                {
                                  // 下载 = 把 `/file` 那份字节落盘；能 view 就能下载
                                  // （无独立权限位），所以这一项恒在，不查 ACL。
                                  key: "download",
                                  icon: <Download className="h-3.5 w-3.5" />,
                                  label: t("doc.download"),
                                  onSelect: () => download.start(doc),
                                },
                                {
                                  key: "copy-path",
                                  icon: <Link2 className="h-3.5 w-3.5" />,
                                  label: t("doc.copyPath"),
                                  onSelect: () => copyPath(docPathOf(viewPath, docFileName(doc))),
                                },
                                {
                                  key: "copy-to",
                                  icon: <Copy className="h-3.5 w-3.5" />,
                                  label: t("doc.copyTo"),
                                  onSelect: () =>
                                    setTransfer({
                                      mode: "copy",
                                      kind: "doc",
                                      id: doc.doc_id,
                                      name: doc.name,
                                      parentDirId: viewDirId,
                                    }),
                                },
                                {
                                  key: "move-to",
                                  icon: <FolderInput className="h-3.5 w-3.5" />,
                                  label: t("doc.moveTo"),
                                  onSelect: () =>
                                    setTransfer({
                                      mode: "move",
                                      kind: "doc",
                                      id: doc.doc_id,
                                      name: doc.name,
                                      parentDirId: viewDirId,
                                    }),
                                },
                                {
                                  key: "delete",
                                  disabled: !mutable,
                                  icon: <Trash2 className="h-3.5 w-3.5" />,
                                  label: t("doc.delete"),
                                  danger: true,
                                  onSelect: () => setDeleteTarget({ kind: "doc", doc }),
                                },
                              ]}
                            />
                          </div>
                        </div>
                      )}
                    </li>
                  );
                })}
              </ul>

              {totalPages > 1 && (
                <div className="flex items-center justify-between border-t border-black/[0.04] px-2 py-1.5 dark:border-white/[0.06]">
                  <button
                    type="button"
                    onClick={() => setPage((p) => Math.max(1, p - 1))}
                    disabled={currentPage <= 1}
                    aria-label={t("doc.library.prevPage")}
                    className="inline-flex items-center rounded-full px-1.5 py-0.5 text-text-tertiary hover:bg-[var(--color-accent)]/10 disabled:opacity-30 dark:hover:bg-[var(--color-accent)]/15"
                  >
                    <ChevronLeft className="h-3.5 w-3.5" />
                  </button>
                  <span className="text-11 text-text-tertiary">
                    {t("doc.library.pageOf", {
                      current: currentPage,
                      total: totalPages,
                    })}
                  </span>
                  <button
                    type="button"
                    onClick={() => setPage((p) => Math.min(totalPages, p + 1))}
                    disabled={currentPage >= totalPages}
                    aria-label={t("doc.library.nextPage")}
                    className="inline-flex items-center rounded-full px-1.5 py-0.5 text-text-tertiary hover:bg-[var(--color-accent)]/10 disabled:opacity-30 dark:hover:bg-[var(--color-accent)]/15"
                  >
                    <ChevronRight className="h-3.5 w-3.5" />
                  </button>
                </div>
              )}
              </div>
            </section>
          )}
        </div>
      </OverlayScrollbar>

      <DocTransferDialog target={transfer} onClose={() => setTransfer(null)} />

      <ConfirmDialog
        open={deleteTarget !== null}
        title={
          deleteTarget?.kind === "dir" ? t("doc.deleteDirTitle") : t("doc.deleteDocTitle")
        }
        message={
          deleteTarget?.kind === "dir"
            ? t("doc.deleteDirMsg", { name: deleteTarget.dir.name })
            : deleteTarget?.kind === "doc"
              ? t("doc.deleteDocMsg", { name: deleteTarget.doc.name })
              : ""
        }
        confirmLabel={t("common.delete")}
        destructive
        onCancel={() => {
          if (!deleting) setDeleteTarget(null);
        }}
        onConfirm={() => void confirmDelete()}
      />
    </div>
  );
}

function OverviewRenameInput({
  initial,
  onSubmit,
  onCancel,
}: {
  initial: string;
  onSubmit: (name: string) => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const [value, setValue] = useState(initial);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    inputRef.current?.focus();
    inputRef.current?.select();
  }, []);

  return (
    <div className="px-3 py-1.5">
      <input
        ref={inputRef}
        value={value}
        onChange={(e) => setValue(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter") onSubmit(value);
          else if (e.key === "Escape") onCancel();
        }}
        onBlur={() => onSubmit(value)}
        className="w-full rounded border border-[var(--color-accent)] bg-input px-1.5 py-0.5 text-xs outline-none"
        aria-label={t("doc.rename")}
      />
    </div>
  );
}
