/**
 * LibraryAvatar — 文档库的「头像位」（侧栏行 / 将来的卡片与对话框共用）。
 *
 * 为什么要有这一层：`LibraryIcon` 只是一个字形，它没有自己的形状语法 —— 摆在
 * 40px 的大图标位里，一行字形读起来是「列表里的一个符号」，而不是「一个可以
 * 走进去的容器」。这里给它一个**圆角正方形**底块，和项目图标（`ProjectAvatar`）
 * 用同一套尺寸与同一套圆角比例：项目与文档库都是「容器」，身份语法一致。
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
import { LibraryIcon } from "./LibraryIcon";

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
  return (
    <span
      className={cn(
        "flex items-center justify-center rounded-[22%] ring-1",
        selected
          ? "bg-white/20 text-white ring-white/30"
          : "bg-surface-strong text-text-secondary ring-border-strong/60",
        className,
      )}
      style={{ width: size, height: size }}
    >
      {/* 0.55 是「字形占底块一半多一点」：再大就贴边，再小就缩成一颗星号。
          位图缺省图标同尺寸渲染，`object-contain` 保证它自己居中。 */}
      <LibraryIcon icon={icon} size={Math.round(size * 0.55)} />
    </span>
  );
}