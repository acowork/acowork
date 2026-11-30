/**
 * 项目图标（project icon）引用解析与 URL 构造。
 *
 * 图标引用零迁移地存进 `PmProject.metadata.icon`，shape 见 [`ProjectIconRef`]：
 * - `{ kind: "builtin", id: "book-open" }` —— 文档库字形集 `LIBRARY_ICONS`
 *   （与 doc 图标选择器同源）；历史上曾写过 agent 立绘 `BUILTIN_ICONS` id，
 *   读侧仍兼容。
 * - `{ kind: "custom", path: "projects/{pid}/icon/icon-01.png" }` —— 经
 *   `GET /api/pm/projects/{pid}/icon-file?path=…` 服务端渲染（[`resolveProjectIconUrl`]）
 * - 缺失 / 非法 → `null`，UI 兜底为默认项目图标资源
 *
 * 与头像（`lib/avatar.ts`）同一范式，只是作用域是项目、且 custom 走 PM 端点。
 * 物理落盘与命名（`icon-NN.{ext}`）在服务端（`core/acowork-pm/src/api/icon.rs`）。
 *
 * 这里是**读侧**；写侧（回写 metadata 的 `withProjectIcon`）在
 * `lib/pm-icon-settings.ts`，与 board / view settings 同族，纯函数、零运行时
 * 依赖 —— 数据层不该为了合并一个字段把本模块的 config / 静态资源依赖拖进来。
 */

import { BUILTIN_ICONS } from "./builtinIcons";
import { LIBRARY_ICONS } from "./libraryIcons";
import { getGatewayUrl } from "./config";
import projectDefaultIconUrl from "../assets/nav-icons/projects.png";
import workflowDefaultIconUrl from "../assets/nav-icons/workflow.png";

/** 默认项目图标 = 左侧导航栏 PM 按钮的同一张 artwork（`assets/nav-icons/projects.png`），
 *  未设置图标时的兜底。Vite `?url` 解析为哈希化静态资源 URL。 */
export const DEFAULT_PROJECT_ICON = projectDefaultIconUrl;

/** 默认工作流图标 = `assets/nav-icons/workflow.png`，与其它 nav-icons 同规格
 *  （128×128 RGBA、透明背景）。工作流未设置图标时用它兜底，而不是项目图标 ——
 *  一个工作流和一个项目在侧边栏里长得一样，会让人分不清自己在哪。 */
export const DEFAULT_WORKFLOW_ICON = workflowDefaultIconUrl;

/** 按容器作用域取默认图标。 */
export function defaultIconForScope(scope: "project" | "workflow"): string {
  return scope === "workflow" ? DEFAULT_WORKFLOW_ICON : DEFAULT_PROJECT_ICON;
}

/** 项目图标引用（存进 `metadata.icon`）。 */
export type ProjectIconRef =
  | { kind: "builtin"; id: string }
  | { kind: "custom"; path: string };

/**
 * 构造服务端渲染 custom 图标的字节 URL。
 *
 * 走 Gateway 透明反代 `/api/pm/*`（[pm_proxy.rs]），图片字节需 bearer，
 * 故由 `AuthedImage` 经 `window.fetch` 加载（拦截器附带 token）。
 */
export function resolveProjectIconUrl(pid: string, relPath: string): string {
  return `${getGatewayUrl()}/api/pm/projects/${encodeURIComponent(pid)}/icon-file?path=${encodeURIComponent(relPath)}`;
}

/** Same as [`resolveProjectIconUrl`], scoped to a workflow (`/workflows/{wid}/icon-file`). */
export function resolveWorkflowIconUrl(wid: string, relPath: string): string {
  return `${getGatewayUrl()}/api/pm/workflows/${encodeURIComponent(wid)}/icon-file?path=${encodeURIComponent(relPath)}`;
}

/** Icon byte URL for a project or workflow container. */
export function resolveContainerIconUrl(
  scope: "project" | "workflow",
  id: string,
  relPath: string,
): string {
  return scope === "workflow"
    ? resolveWorkflowIconUrl(id, relPath)
    : resolveProjectIconUrl(id, relPath);
}

/**
 * 从 `metadata.icon` 解析出图标引用，含向后兼容：
 * 非法 / 缺失 / builtin id 不在内置集 → `null`（调用方兜底默认图标）。
 */
export function parseProjectIcon(
  metadata: Record<string, unknown> | null | undefined,
): ProjectIconRef | null {
  const raw = metadata?.icon;
  if (!raw || typeof raw !== "object") return null;
  const icon = raw as Record<string, unknown>;
  if (icon.kind === "builtin" && typeof icon.id === "string") {
    // Prefer the shared doc/pm/workflow glyph catalogue; keep agent portraits
    // as a read-side fallback for any older metadata that already stored them.
    if (LIBRARY_ICONS[icon.id] || BUILTIN_ICONS[icon.id]) {
      return { kind: "builtin", id: icon.id };
    }
  }
  if (icon.kind === "custom" && typeof icon.path === "string" && icon.path) {
    return { kind: "custom", path: icon.path };
  }
  return null;
}
