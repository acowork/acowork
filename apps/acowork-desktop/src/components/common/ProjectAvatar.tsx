/**
 * ProjectAvatar — 项目图标渲染（custom / builtin / 默认兜底）。
 *
 * 与 `MemberAvatar`/`AgentAvatar` 同一圆角/描边语法，渲染优先级：
 * 1. custom（`metadata.icon.path`）—— 走 PM `icon-file` 端点，需 bearer → `AuthedImage`
 * 2. builtin（`metadata.icon.id`）—— 优先 `LIBRARY_ICONS`（doc 同源字形），
 *    其次兼容旧的 agent 立绘 `BUILTIN_ICONS`
 * 3. 默认容器图标资源（项目 → `DEFAULT_PROJECT_ICON`，工作流 → `DEFAULT_WORKFLOW_ICON`）
 *    —— 未设置 / 非法时兜底
 *
 * custom 字节加载失败（离线 / 401）时同样落默认图标（`AuthedImage` fallback）。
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
  /** 追加样式类（合并进根元素的 ring/圆角基础类之外）。 */
  className?: string;
}

/**
 * A project's identity is a **rounded square, never a circle** — a circle is
 * the bot/user portrait grammar (`AgentAvatar` / `UserAvatar`), and a project
 * that reads as a face in the same list is the confusion this avoids.
 *
 * The radius is a percentage, not a fixed `rounded-md` step: the same icon is
 * rendered at 18px (board rows), 22px (header) and 40px (sidebar row), and a
 * fixed 6px reads as "nearly round" at 18px but as "nearly square" at 40px.
 * A percentage keeps ONE corner ratio at every size, which is what makes the
 * rounded square legible as a shape rather than as an accident of scale.
 */
const BASE_RING =
  "rounded-[22%] object-cover ring-1 ring-border-strong/60";

export function ProjectAvatar({
  project,
  scope = "project",
  size = 20,
  className,
}: ProjectAvatarProps) {
  const icon = parseProjectIcon(project.metadata);
  const cls = className ? `${BASE_RING} ${className}` : BASE_RING;
  const style = { width: size, height: size };

  if (icon?.kind === "custom") {
    return (
      <AuthedImage
        src={resolveContainerIconUrl(scope, project.id, icon.path)}
        alt={project.title}
        className={cls}
        style={style}
        fallback={<DefaultIcon scope={scope} size={size} className={className} />}
      />
    );
  }

  if (icon?.kind === "builtin" && LIBRARY_ICONS[icon.id]) {
    return (
      <span
        className={cn(
          "inline-flex items-center justify-center bg-surface text-text ring-1 ring-border-strong/60",
          "rounded-[22%]",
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
        className={cls}
        style={style}
      />
    );
  }

  return <DefaultIcon scope={scope} size={size} className={className} />;
}

/**
 * 默认容器图标（项目 / 工作流各一张 artwork）。导出给没有容器实体的场景
 * 复用同一副圆角方形语法：「我的待办」下的两行与两行头部的图标。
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
      className={className ? `${BASE_RING} ${className}` : BASE_RING}
      style={{ width: size, height: size }}
    />
  );
}
