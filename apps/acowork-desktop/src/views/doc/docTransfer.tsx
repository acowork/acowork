/**
 * 「复制路径 / 复制到… / 移动到…」——树行菜单与中间列表的**同一份**实现。
 *
 * 两个界面（左侧 DocTreeSidebar、中间 LibraryOverview）都有行级「更多」菜单，
 * 菜单里的这三项必须一模一样：同一句措辞、同一个目标选择器、同一套落盘后
 * 的刷新与提示。所以状态机住在这里，两个面只负责把**这一行是谁**交进来。
 *
 * 路径是 agent 用的**库内地址**（`研发/会议/纪要.md`），不是宿主磁盘路径：
 * agent 走 MCP 读文档，读不到桌面宿主文件系统；`doc_read` / `doc_stat` 认的
 * 是库内地址或 `doc_id`（core/acowork-doc/src/mcp/tools.rs 的 `resolve_entry`）。
 */
import { useMemo } from "react";
import { useToast } from "../../components/common/ToastProvider";
import { copyText } from "../../lib/clipboard";
import { useTranslation } from "../../i18n/useTranslation";
import { useDocTreeStore } from "../../stores/doc/treeStore";
import { DocImportTargetDialog } from "../../components/doc/DocImportTargetDialog";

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