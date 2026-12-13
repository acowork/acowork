/**
 * DocImportTargetDialog — 「把文件加到文档库」时选目标位置。
 *
 * 两步合成一个对话框：先选文档库（根层节点），再在库里选目录（默认库本身）。
 * 目录浏览器是懒展开的（`getTree(dir_id)` 返回直接子项），与左侧 DocTreeSidebar
 * 同一套数据源、同一套语义——不复制一棵树，只是同一份数据换了个选择用途。
 *
 * 只负责「选目标并确认」，落盘（字节从哪来、怎么上传）留给调用方：
 * 本机上传和工作区导入的来源不同，唯一相同的是目标目录。这样对话框不需要
 * 知道 File / workspace 的存在，测试也不需要 mock blob。
 *
 * 「复制到… / 移动到…」（行菜单）复用同一个选择器：选的东西一模一样，只是
 * 落盘动作不同，所以 `title` / `blockedIds` 是可选参数而不是第二个对话框
 * ——两棵树必然漂移，一份不会。
 */
import { useEffect, useState } from "react";
import { ChevronRight, Folder, Loader2 } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { DIALOG_BACKDROP_CLASS, DIALOG_SHEET_CLASS, DIALOG_COMPACT_MAX_CLASS } from "../../lib/dialogChrome";
import {
  getProjectDocs,
  getUserDocs,
  getWorkflowDocs,
  listLibraries,
  getTree,
} from "../../lib/doc-api";
import {
  composeRootDirs,
  dirLabel,
  libraryLabelsFrom,
  MINE_LABEL_KEY,
  projectRootEntries,
  workflowRootEntries,
} from "../../lib/userDocs";
import { OverlayScrollbar } from "../common/OverlayScrollbar";
import type { DirMeta, DocTreeNode } from "../../lib/doc-types";

interface Props {
  /** 浮动提示里显示的文件名（可空：调用方可能一次传多个）。 */
  fileName?: string;
  /**
   * 可改的文件名（另存为）：给了 `onNameChange` 就渲染一个输入框。
   *
   * 另存为**必须**能改名 —— 只让选目录的话，用户重复另存为同一份文档就只能
   * 得到 `名字 (2).docx`、`名字 (3).docx`，而他要的是「换一个名字」。复制 /
   * 移动传文件名只是提示，所以这里是可选的，默认不可改。
   */
  editableName?: { value: string; onChange: (next: string) => void };
  /** 标题覆盖：复制 / 移动复用本对话框时换成自己的措辞。 */
  title?: string;
  /**
   * 不可选的目标目录（移动一个目录时，它自己和它的子树）。
   * 只做禁用与置灰：合法性的**真相**仍在服务端（`move_dir` 的环路检查）。
   */
  blockedIds?: ReadonlySet<string>;
  onCancel: () => void;
  /** 选定的目标目录 id（document library 本身即合法目标）。 */
  onConfirm: (dirId: string) => void;
  /**
   * 首选目标（可选）。宿主 app 的「另存为 / 新文件」传 `我的文档`，让默认落点
   * 是用户自己的目录而不是列表里碰巧排第一的库。
   */
  preferredDirId?: string | null;
}

/**
 * 增强型数据：拿不到就当「没有」。`我的文档` / 项目目录只是让选择器更完整，
 * 它们取不到时退回 `listLibraries()` 的结果是对的；一个可选视图不该把整个
 * 选择器变成错误页（那会让用户连一个合法的目标都选不到）。
 *
 * `try` 包住调用本身：模块被裁剪或 mock 缺这个函数时，抛的是同步 TypeError，
 * `.catch()` 接不住。
 */
function optional<T>(load: () => Promise<T>): Promise<T | null> {
    try {
        return load().catch(() => null);
    } catch {
        return Promise.resolve(null);
    }
}

export function DocImportTargetDialog({
  fileName,
  editableName,
  title,
  blockedIds,
  onCancel,
  onConfirm,
  preferredDirId,
}: Props) {
  const { t } = useTranslation();
  const [libraries, setLibraries] = useState<DirMeta[] | null>(null);
  const [libraryId, setLibraryId] = useState<string | null>(null);
  const [nodes, setNodes] = useState<Record<string, DocTreeNode>>({});
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const [targetDirId, setTargetDirId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  // 加载文档库列表，默认选中第一个（并把它当目标）。
  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        // 普通用户在根层看不到 `Documents` / `Projects` / `Workflows` 容器
        // （服务端按 ACL 隐藏），个人目录与项目/工作流目录也不在根层 —— 只取
        // `listLibraries()` 会让选择器空着，用户没有任何可写目标。所以根列表
        // 按同一份显示策略合成：置顶 `我的文档` 与自己的项目/工作流目录。
        const [list, view, projectView, workflowView] = await Promise.all([
          listLibraries(),
          optional(getUserDocs),
          optional(getProjectDocs),
          optional(getWorkflowDocs),
        ]);
        if (cancelled) return;
        const composed = composeRootDirs(
          list,
          view,
          projectRootEntries(projectView),
          workflowRootEntries(workflowView),
          t(MINE_LABEL_KEY),
        );
        setLibraries(composed);
        const first = composed[0];
        if (first) {
          setLibraryId(first.dir_id);
          setTargetDirId(first.dir_id);
          setExpanded({ [first.dir_id]: true });
          // 首屏就把默认库的直接子项拉下来：不拉的话目录面板只剩一行「库根目录」，
          // 看起来像这个库是空的，用户得先点一下根行才看到目录。
          const node = await getTree(first.dir_id);
          if (!cancelled) setNodes({ [first.dir_id]: node });
          // 首选目标只影响选中项，不改变「首个库即默认」的兜底。
          const preferred = preferredDirId
            ? composed.find((d) => d.dir_id === preferredDirId)
            : undefined;
          if (preferred && !cancelled) {
            setLibraryId(preferred.dir_id);
            setTargetDirId(preferred.dir_id);
            setExpanded({ [preferred.dir_id]: true });
            const node = await getTree(preferred.dir_id);
            if (!cancelled) setNodes((n) => ({ ...n, [preferred.dir_id]: node }));
          }
        }
      } catch (e) {
        if (!cancelled) setError(e instanceof Error ? e.message : String(e));
      }
    })();
    return () => {
      cancelled = true;
    };
    // `t` is stable across language ticks for this dialog's lifetime; including
    // it would re-fetch on every render under the identity-mock used in tests.
    // eslint-disable-next-line react-hooks/exhaustive-deps -- intentional
  }, [preferredDirId]);

  const loadDir = async (dirId: string) => {
    if (nodes[dirId]) return;
    try {
      const node = await getTree(dirId);
      setNodes((n) => ({ ...n, [dirId]: node }));
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  };

  const pickLibrary = (dirId: string) => {
    setLibraryId(dirId);
    setTargetDirId(dirId);
    setExpanded({ [dirId]: true });
    void loadDir(dirId);
  };

  const toggleDir = (dirId: string) => {
    const open = !expanded[dirId];
    setExpanded((e) => ({ ...e, [dirId]: open }));
    if (open) void loadDir(dirId);
  };

  const renderDirRows = (dirId: string, depth: number) => {
    const node = nodes[dirId];
    if (!node) return null;
    return node.dirs
      .filter((d) => !d.deleted)
      .map((d) => {
        const open = !!expanded[d.dir_id];
        const blocked = blockedIds?.has(d.dir_id) ?? false;
        const selected = !blocked && targetDirId === d.dir_id;
        return (
          <div key={d.dir_id}>
            <div
              className={cn(
                "flex items-center gap-1 rounded-md py-1 pr-1 text-xs",
                blocked
                  ? "opacity-40"
                  : selected
                    ? "bg-[var(--color-accent)]/15 text-text"
                    : "hover:bg-[var(--color-accent)]/10",
              )}
              style={{ paddingLeft: depth * 14 }}
            >
              <button
                type="button"
                aria-label={t(open ? "doc.collapseDir" : "doc.expandDir")}
                className="flex h-4 w-4 shrink-0 items-center justify-center text-text-tertiary"
                onClick={() => toggleDir(d.dir_id)}
              >
                <ChevronRight className={cn("h-3 w-3 transition-transform", open && "rotate-90")} />
              </button>
              <button
                type="button"
                className="flex min-w-0 flex-1 items-center gap-1 text-left"
                onClick={() => {
                  if (!blocked) setTargetDirId(d.dir_id);
                }}
                onDoubleClick={() => toggleDir(d.dir_id)}
              >
                <Folder className="h-3 w-3 shrink-0 text-text-tertiary" aria-hidden />
                <span className="truncate">{dirLabel(d, libraryLabelsFrom(t), t(MINE_LABEL_KEY))}</span>
              </button>
            </div>
            {open ? renderDirRows(d.dir_id, depth + 1) : null}
          </div>
        );
      });
  };

  const activeLibrary = libraries?.find((l) => l.dir_id === libraryId) ?? null;

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center">
      <div className={DIALOG_BACKDROP_CLASS} onClick={onCancel} />
      <div
        className={cn(DIALOG_SHEET_CLASS, DIALOG_COMPACT_MAX_CLASS, "flex w-full max-w-lg flex-col")}
        role="dialog"
        aria-modal="true"
        aria-label={title ?? t("doc.importTarget.title")}
      >
        <h3 className="flex items-center border-b border-border-divider px-5 py-3 text-sm font-semibold text-text">
          {title ?? t("doc.importTarget.title")}
        </h3>

        <div className="flex min-h-0 flex-1 flex-col gap-2 px-3 py-2">
          {editableName ? (
            <label className="flex flex-col gap-1 px-1 pb-1">
              <span className="text-11 text-text-tertiary">{t("doc.saveAsName")}</span>
              <input
                value={editableName.value}
                onChange={(e) => editableName.onChange(e.target.value)}
                spellCheck={false}
                aria-label={t("doc.saveAsName")}
                className="w-full rounded-md border border-border-outer bg-page-bg px-2 py-1 text-xs text-text outline-none focus:border-[var(--color-accent)]"
              />
            </label>
          ) : fileName ? (
            <p className="truncate px-1 text-11 text-text-tertiary">
              {t("doc.importTarget.file", { name: fileName })}
            </p>
          ) : null}

          {error ? (
            <p className="px-1 text-11 text-error-quiet">{error}</p>
          ) : libraries === null ? (
            <div className="flex items-center gap-2 px-1 py-3 text-xs text-text-tertiary">
              <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden />
              {t("common.loading")}
            </div>
          ) : libraries.length === 0 ? (
            <p className="px-1 py-3 text-xs text-text-tertiary">
              {t("doc.importTarget.noLibrary")}
            </p>
          ) : (
            // 两栏：左边文档库列表（竖排、可滚动），右边选中库的目录树。
            // 库多的时候横排 chip 只能横向翻滚，竖列表才是「有多少滚多少」。
            <div className="flex min-h-0 flex-1 gap-2">
              <div className="flex w-32 shrink-0 flex-col">
                <span className="px-1 pb-1 text-10 uppercase tracking-wide text-text-tertiary">
                  {t("doc.importTarget.library")}
                </span>
                <OverlayScrollbar
                  fill="flex"
                  className="rounded-md border border-border-divider p-1"
                >
                  {libraries.map((lib) => {
                    const label = dirLabel(lib, libraryLabelsFrom(t), t(MINE_LABEL_KEY));
                    return (
                    <button
                      key={lib.dir_id}
                      type="button"
                      // 库本身不可移动 / 复制到库根之外，但**库内的目录**仍可
                      // 作为目标，所以只是不能把它当终点，不是不能看。
                      onClick={() => pickLibrary(lib.dir_id)}
                      title={label}
                      className={cn(
                        "block w-full truncate rounded-md px-2 py-1 text-left text-xs",
                        libraryId === lib.dir_id
                          ? "bg-[var(--color-accent)] text-white"
                          : "text-text-secondary hover:bg-[var(--color-accent)]/10",
                      )}
                    >
                      {label}
                    </button>
                    );
                  })}
                </OverlayScrollbar>
              </div>

              {/* 目录选择（默认 = 库本身） */}
              <OverlayScrollbar
                fill="flex"
                className="rounded-md border border-border-divider p-1"
              >
                <div
                  className={cn(
                    "flex items-center gap-1 rounded-md px-1 py-1 text-xs",
                    targetDirId === libraryId
                      ? "bg-[var(--color-accent)]/15 text-text"
                      : "hover:bg-[var(--color-accent)]/10",
                  )}
                >
                  <button
                    type="button"
                    className="flex min-w-0 flex-1 items-center gap-1 text-left"
                    onClick={() => {
                      if (libraryId) {
                        setTargetDirId(libraryId);
                        setExpanded((e) => ({ ...e, [libraryId]: true }));
                        void loadDir(libraryId);
                      }
                    }}
                  >
                    <Folder className="h-3 w-3 shrink-0 text-text-tertiary" aria-hidden />
                    <span className="truncate">
                      {activeLibrary
                        ? dirLabel(activeLibrary, libraryLabelsFrom(t), t(MINE_LABEL_KEY))
                        : t("doc.importTarget.libraryRoot")}
                      <span className="ml-1 text-10 text-text-tertiary">
                        {t("doc.importTarget.libraryRoot")}
                      </span>
                    </span>
                  </button>
                </div>
                {libraryId ? renderDirRows(libraryId, 1) : null}
              </OverlayScrollbar>
            </div>
          )}
        </div>

        <div className="flex items-center justify-end gap-2 border-t border-border-divider px-5 py-2">
          <button
            type="button"
            onClick={onCancel}
            className="rounded-md px-3 py-1.5 text-xs font-medium text-text-secondary hover:bg-[var(--color-accent)]/10"
          >
            {t("common.cancel")}
          </button>
          <button
            type="button"
            disabled={!targetDirId || (editableName ? !editableName.value.trim() : false)}
            onClick={() => targetDirId && onConfirm(targetDirId)}
            className="btn-accent rounded-md px-3 py-1.5 text-xs font-medium disabled:opacity-40"
          >
            {t("doc.importTarget.confirm")}
          </button>
        </div>
      </div>
    </div>
  );
}