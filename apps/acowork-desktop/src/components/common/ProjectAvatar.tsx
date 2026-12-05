/**
 * ProjectAvatar — 项目 / 工作流图标（custom / builtin / 默认兜底）。
 *
 * Shape grammar matches `LibraryAvatar` (docs), not bot/user portraits:
 * - Line glyphs sit in a rounded-square tile (`bg-surface-strong` + ring)
 * - Self-framed artwork (default PNG / custom upload) fills the slot — no
 *   extra mat, or it reads as a frame-in-frame
 * - Never a circle — that is `AgentAvatar` / `UserAvatar` territory
 *
 * Render priority:
 * 1. custom (`metadata.icon.path`) → PM `icon-file` via `AuthedImage`
 * 2. builtin (`metadata.icon.id`) → `LIBRARY_ICONS`, then legacy `BUILTIN_ICONS`
 * 3. default artwork (`DEFAULT_PROJECT_ICON` / `DEFAULT_WORKFLOW_ICON`)
 */

import { BUILTIN_ICONS } from "../../lib/builtinIcons";
import { LIBRARY_ICONS } from "../../lib/libraryIcons";
import {
  defaultIconForScope,
  parseProjectIcon,
  resolveContainerIconUrl,
} from "../../lib/projectIcon";
import { AuthedImage } from "./AuthedImage";
import { LibraryIcon } from "./LibraryIcon";
import type { PmProject } from "../../lib/pm-types";
import { cn } from "../../lib/utils";

export interface ProjectAvatarProps {
  project: Pick<PmProject, "id" | "title" | "metadata">;
  /** Icon byte endpoint scope. Workflows share metadata.icon but hit `/workflows/…`. */
  scope?: "project" | "workflow";
  /** 边长（px）。默认 20（列表行 / 头部小尺寸）。 */
  size?: number;
  /** 侧栏选中态：字形底块刷白（与 `LibraryAvatar` 同形）。 */
  selected?: boolean;
  /** 追加样式类。 */
  className?: string;
}

export function ProjectAvatar({
  project,
  scope = "project",
  size = 20,
  selected = false,
  className,
}: ProjectAvatarProps) {
  const icon = parseProjectIcon(project.metadata);
  const style = { width: size, height: size };

  if (icon?.kind === "custom") {
    return (
      <AuthedImage
        src={resolveContainerIconUrl(scope, project.id, icon.path)}
        alt={project.title}
        className={cn("rounded-[22%] object-cover", className)}
        style={style}
        fallback={<DefaultIcon scope={scope} size={size} className={className} />}
      />
    );
  }

  if (icon?.kind === "builtin" && LIBRARY_ICONS[icon.id]) {
    return (
      <span
        className={cn(
          "flex items-center justify-center rounded-[22%] ring-1",
          selected
            // Light mode: a white glyph on a white/20 tile is invisible on the
            // light selected row — so the light theme keeps the glyph dark and
            // only the dark theme (dark row) paints it white.
            ? "bg-black/10 text-text-primary ring-black/10 dark:bg-white/20 dark:text-white dark:ring-white/30"
            : "bg-surface-strong text-text-secondary ring-border-strong/60",
          className,
        )}
        style={style}
        role="img"
        aria-label={project.title}
      >
        <LibraryIcon icon={icon.id} size={Math.max(12, Math.round(size * 0.55))} />
      </span>
    );
  }

  if (icon?.kind === "builtin" && BUILTIN_ICONS[icon.id]) {
    return (
      <img
        src={BUILTIN_ICONS[icon.id]}
        alt={project.title}
        draggable={false}
        className={cn("rounded-[22%] object-cover", className)}
        style={style}
      />
    );
  }

  return <DefaultIcon scope={scope} size={size} className={className} />;
}

/**
 * 默认容器图标（项目 / 工作流各一张 artwork）。与 docs 缺省图同形：
 * 成品图自带底色与圆角，直接铺满槽位，不再套 ring 装裱。
 */
export function DefaultIcon({
  scope,
  size,
  className,
}: {
  scope: "project" | "workflow";
  size: number;
  className?: string;
}) {
  return (
    <img
      src={defaultIconForScope(scope)}
      alt=""
      draggable={false}
      className={cn("rounded-[22%] object-cover", className)}
      style={{ width: size, height: size }}
    />
  );
}
