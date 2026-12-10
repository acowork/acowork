/**
 * 「复制路径 / 复制到… / 移动到… / 下载」——树行菜单与中间列表的**同一份**
 * 实现。
 *
 * 两个界面（左侧 DocTreeSidebar、中间 LibraryOverview）都有行级「更多」菜单，
 * 菜单里的这几项必须一模一样：同一句措辞、同一个目标选择器、同一套落盘后
 * 的刷新与提示。所以状态机住在这里，两个面只负责把**这一行是谁**交进来。
 *
 * 路径是 agent 用的**库内地址**（`研发/会议/纪要.md`），不是宿主磁盘路径：
 * agent 走 MCP 读文档，读不到桌面宿主文件系统；`doc_read` / `doc_stat` 认的
 * 是库内地址或 `doc_id`（core/acowork-doc/src/mcp/tools.rs 的 `resolve_entry`）。
 */
import { useCallback, useMemo, useState } from "react";
import { showToast, useToast } from "../../components/common/ToastProvider";
import { copyText } from "../../lib/clipboard";
import { cn } from "../../lib/utils";
import { useTranslation } from "../../i18n/useTranslation";
import { useDocTreeStore } from "../../stores/doc/treeStore";
import { DocImportTargetDialog } from "../../components/doc/DocImportTargetDialog";
import { docFileName, type DocMeta } from "../../lib/doc-types";
import { downloadDocEntry } from "../../lib/docFileBlob";

/**
 * 「复制到… / 移动到…」的作用对象。`parentPath` 是它所在目录的库内路径
 * （库根为库名，`root` 为 `""`），复制路径时与名字拼成完整地址。
 */
export interface TransferTarget {
  mode: "copy" | "move";
  kind: "dir" | "doc";
  id: string;
  name: string;
  parentDirId: string;
}

/** 复制一串地址到剪贴板并提示。空串不提示（`copyText` 返回 false）。 */
export function useCopyPath(): (path: string) => void {
  const { t } = useTranslation();
  const toast = useToast();
  return (path: string) => {
    void copyText(path).then((ok) => {
      if (ok) {
        toast.addToast({
          type: "success",
          message: t("doc.pathCopied", { path }),
        });
      }
    });
  };
}

/**
 * 目标选择器 + 落盘。`target === null` = 关闭。
 *
 * 移动一个目录时它自己和整棵子树都不能当目标：服务端也会拒（环路），这里
 * 只是让那些行点不动。集合走树缓存 —— 没加载过的后代根本不在选择器上显示，
 * 所以缓存就是完整的可见集合。
 */
export function DocTransferDialog({
  target,
  onClose,
}: {
  target: TransferTarget | null;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const toast = useToast();
  const nodes = useDocTreeStore((s) => s.nodes);

  const blockedIds = useMemo(() => {
    if (target?.mode !== "move" || target.kind !== "dir") return undefined;
    const blocked = new Set<string>([target.id]);
    const stack = [target.id];
    while (stack.length > 0) {
      const node = nodes[stack.pop()!];
      if (!node) continue;
      for (const child of node.dirs) {
        if (blocked.has(child.dir_id)) continue;
        blocked.add(child.dir_id);
        stack.push(child.dir_id);
      }
    }
    return blocked;
  }, [target, nodes]);

  if (!target) return null;

  return (
    <DocImportTargetDialog
      title={target.mode === "copy" ? t("doc.copyTo") : t("doc.moveTo")}
      fileName={target.name}
      blockedIds={blockedIds}
      onCancel={onClose}
      onConfirm={(targetDirId) => {
        const { mode, kind, id, name, parentDirId } = target;
        onClose();
        void (async () => {
          const store = useDocTreeStore.getState();
          const ok =
            mode === "copy"
              ? await store.copyEntry(kind, id, targetDirId, t("doc.copySuffix"))
              : await store.moveEntry(kind, id, parentDirId, targetDirId);
          if (ok) {
            toast.addToast({
              type: "success",
              message: t(mode === "copy" ? "doc.copiedTo" : "doc.movedTo", { name }),
            });
          }
        })();
      }}
    />
  );
}

/**
 * 「下载」—— 行内短进度条 + 落盘，树行与中间列表共用这一份。
 *
 * 进度是真进度：Rust 侧 (`save_attachment.rs`) 边写盘边把已写字节数推回来。
 * 总量用列举时投影的 `DocMeta.file_size_bytes`，拿不到（文件被外部删掉、索引
 * 与磁盘不一致）就画不确定态的脉冲条 —— 宁可显示「在动」也不假装 0%。
 *
 * `states` 里没有这个 docId = 没在下载，行里什么都不占；结束（成功 / 取消 /
 * 失败）都删掉那个键，不留一条卡住的进度条。
 */
export interface DocDownloadState {
  /** `0..100`；`null` = 总量未知，画不确定态。 */
  pct: number | null;
}

/**
 * 一次下载一个条目，但**状态按 docId 存在面板层**：两个界面都是「一行一个
 * 组件」的 map，行内不能各自 hold state（hook 不能进循环），所以列表 / 树在
 * 自己的层级调一次，行只读 `states[docId]`。
 *
 * ponytail: 每个进度 tick 重渲染整个列表（没有逐行 memo）。列表 20 行封顶、
 * 传输是秒级，够用；真出现大文件卡顿再把 tick 节流到 ~10Hz，或把行拆成
 * memo 组件，不提前做。
 */
export function useDocDownloads(): {
  states: Record<string, DocDownloadState>;
  start: (doc: DocMeta) => void;
} {
  const { t } = useTranslation();
  const [states, setStates] = useState<Record<string, DocDownloadState>>({});
  const start = useCallback(
    (doc: DocMeta) => {
      const id = doc.doc_id;
      const total = doc.file_size_bytes ?? 0;
      setStates((prev) => ({ ...prev, [id]: { pct: total > 0 ? 0 : null } }));
      void downloadDocEntry(doc.doc_id, docFileName(doc), (received) => {
        if (total <= 0) return;
        const pct = Math.min(100, (received / total) * 100);
        setStates((prev) => (prev[id] ? { ...prev, [id]: { pct } } : prev));
      })
        .catch((e) =>
          showToast({
            type: "error",
            message: `${t("doc.downloadFailed")}: ${String(e)}`,
          }),
        )
        .finally(() =>
          setStates((prev) => {
            if (!prev[id]) return prev;
            const next = { ...prev };
            delete next[id];
            return next;
          }),
        );
    },
    [t],
  );
  return { states, start };
}

/** 行内 40px 进度条：只占日期 / `⋯` 前面那一小段，不挡名字。 */
export function DocDownloadBar({ state }: { state?: DocDownloadState }) {
  if (!state) return null;
  const determinate = state.pct !== null;
  return (
    <span
      role="progressbar"
      aria-valuemin={0}
      aria-valuemax={100}
      {...(determinate ? { "aria-valuenow": Math.round(state.pct!) } : {})}
      className="h-1 w-10 shrink-0 overflow-hidden rounded-full bg-black/[0.06] dark:bg-white/[0.08]"
    >
      <span
        className={cn(
          "block h-full rounded-full bg-[var(--color-accent)]",
          determinate ? "transition-[width] duration-200" : "w-full animate-pulse",
        )}
        style={determinate ? { width: `${Math.max(6, state.pct!)}%` } : undefined}
      />
    </span>
  );
}
