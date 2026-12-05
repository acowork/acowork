/**
 * LibraryAvatar — 文档库的「头像位」（侧栏行 / 将来的卡片与对话框共用）。
 *
 * 为什么要有这一层：`LibraryIcon` 的线条字形没有自己的形状语法 —— 摆在 40px
 * 的大图标位里，一行字形读起来是「列表里的一个符号」，而不是「一个可以走进去
 * 的容器」。所以给它一个**圆角正方形**底块，和项目图标（`ProjectAvatar`）用同
 * 一套尺寸与同一套圆角比例：项目与文档库都是「容器」，身份语法一致。
 *
 * 例外：缺省的 docs 成品图本身就是圆角方块（自带底色 / 圆角 / 内边距），再套
 * 底块就成了画框套画框，图会浮在一圈空白装裱中间。它因此铺满整格，见
 * `libraryIconIsGlyph`。
 *
 * 圆角给的是百分比（22%）而不是固定 `rounded-md`：同一个库图标会以 40px
 * （侧栏行）、18px（选择器/对话框）出现，固定 6px 在小尺寸上看着接近正圆、
 * 在大尺寸上看着接近方形。百分比让「圆角正方形」这个形状在任何尺寸下都成立
 * —— 正圆是 bot / 用户头像的语法，容器类实体一个都不用。
 *
 * 字形吃 `currentColor`（`LIBRARY_ICONS` 是线条字形），所以选中态由调用方
 * 传 `selected` 统一刷白；缺省图标是位图产品图，不受前景色影响。
 */

import { cn } from "../../lib/utils";
import { SIDEBAR_ROW_AVATAR_PX } from "../../lib/ui-styles";
import { LibraryIcon, libraryIconIsGlyph } from "./LibraryIcon";

export interface LibraryAvatarProps {
  /** `DirMeta.icon`（`LIBRARY_ICONS` 的 key）；缺省走 docs 产品图。 */
  icon?: string | null;
  /** 底色/字形跟随选中态刷白（侧栏行的 accent 底上）。 */
  selected?: boolean;
  /** 边长（px）。默认与侧栏行行高绑定（`SIDEBAR_ROW_AVATAR_PX`）。 */
  size?: number;
  className?: string;
}

export function LibraryAvatar({
  icon,
  selected = false,
  size = SIDEBAR_ROW_AVATAR_PX,
  className,
}: LibraryAvatarProps) {
  // 自带形状的成品图（缺省的 docs 产品图）铺满整格：它本身就是一个圆角方块，
  // 底色、圆角、内边距都在图里，再套一层底块就只剩一圈空白装裱 —— 也就是
  // 「图标没撑满、边上 margin 太多」的成因。线条字形没有形状语法，仍然需要
  // 底块托着，所以下面那条路径原样保留。
  if (!libraryIconIsGlyph(icon)) {
    return <LibraryIcon icon={icon} size={size} className={cn("rounded-[22%]", className)} />;
  }

  return (
    <span
      className={cn(
        "flex items-center justify-center rounded-[22%] ring-1",
        selected
          // Light mode: white-on-white/20 is invisible on the light selected
          // row — the light theme keeps the glyph dark, only the dark theme
          // (dark row) paints it white.
          ? "bg-black/10 text-text-primary ring-black/10 dark:bg-white/20 dark:text-white dark:ring-white/30"
          : "bg-surface-strong text-text-secondary ring-border-strong/60",
        className,
      )}
      style={{ width: size, height: size }}
    >
      {/* 0.55 是「字形占底块一半多一点」：再大就贴边，再小就缩成一颗星号。
          只有线条字形走这条路 —— 成品图在上面已经铺满整格了。 */}
      <LibraryIcon icon={icon} size={Math.round(size * 0.55)} />
    </span>
  );
}