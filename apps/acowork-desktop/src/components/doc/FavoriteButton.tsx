/**
 * FavoriteButton — 收藏 / 取消收藏的红心（一个文档、一个按钮，多个表面共用）。
 *
 * 收藏是**链接不是副本**：翻的只是一个 per-caller 标志，所以这个按钮在哪一
 * 表面出现都不需要该表面知道「收藏夹在哪」。状态翻转走
 * `treeStore.toggleFavorite`：它写服务端、翻打开的文档、并patch 已缓存的列表
 * 行、丢掉缓存的收藏夹节点 —— 于是同一颗心在路径栏 / 列表行 / 右侧 tab 里
 * 同时变。
 *
 * 为什么需要它出现在这么多地方：docx/pptx/xlsx/pdf 这类导入文件在 Docs 视图
 * 会被移交给托管应用（`DocOpenInHostedApp`）并清空打开态，路径栏整行消失；
 * 右侧工作区的文档是 file tab，也没有路径栏。任何单一位置都会漏掉一种打开
 * 方式，所以挂在「能找到这个文档的每一处」。
 */

import { Heart } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { useDocTreeStore } from "../../stores/doc/treeStore";
import { docTopBarAction } from "../../lib/ui-styles";

export function FavoriteButton({
  docId,
  favorited,
  /** 图标尺寸类，各表面行高不同（路径栏 14px、列表行 14px、编辑器工具条 14px）。 */
  className = "h-3.5 w-3.5",
  /** 未收藏时是否只在 hover 才出现（列表行用：长列表不该满是空心）。 */
  revealOnHover = false,
}: {
  docId: string;
  favorited: boolean | undefined;
  className?: string;
  revealOnHover?: boolean;
}) {
  const { t } = useTranslation();
  const toggleFavorite = useDocTreeStore((s) => s.toggleFavorite);
  const on = !!favorited;
  const label = on ? t("doc.favorite.remove") : t("doc.favorite.add");

  return (
    <button
      type="button"
      title={label}
      aria-label={label}
      aria-pressed={on}
      onClick={(e) => {
        // 行内按钮：不要连带触发整行的「打开文档」。
        e.stopPropagation();
        void toggleFavorite(docId, !on);
      }}
      className={
        docTopBarAction +
        " " +
        (on
          ? "text-[var(--color-danger-solid)]"
          : revealOnHover
            ? // 只有「未收藏」藏起来：已收藏的必须能一眼扫到。
              "text-text-tertiary opacity-0 group-hover:opacity-100 group-focus-within:opacity-100"
            : "text-text-tertiary") +
        " hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
      }
    >
      <Heart className={className} fill={on ? "currentColor" : "none"} aria-hidden />
    </button>
  );
}
