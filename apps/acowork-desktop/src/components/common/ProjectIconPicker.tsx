/**
 * ProjectIconPicker — 项目 / 工作流图标选择器（Custom | Builtin，对标 bot 头像弹层）。
 *
 * 对标头像的自定义图标设置（[AgentSetupTab.tsx]）：**图标预览本身即触发器**
 * （点击弹出选择弹层，右下角铅笔角标提示可编辑），不额外放"更换图标"按钮。
 * 弹层经 portal 渲染到 `document.body`、`position:fixed` 锚定预览 rect，点击
 * 遮罩关闭；选中 / 清除即回调 `onChange(ProjectIconRef | null)` 由父组件持久化
 * 到 `metadata.icon`（`null` → 清除，回落默认图标）。
 *
 * 弹层两页（左 Custom / 右 Builtin，与 bot 头像选择器同形）：
 * - **Custom**：`"+"` 上传（隐藏 `<input type=file>`，复用 PM multipart 端点）
 *   + 已上传资产网格；上传成功后**立即选中**返回的相对路径。
 * - **Builtin**：文档库同源字形集 `LIBRARY_ICONS`（与 doc 图标选择器同一份目录）。
 *
 * 三种数据源（`mode` 判别，视觉同一份 markup）：
 * - `mode="project"`：已有项目，资产列表与上传都走 PM `/projects/:pid/icon*`。
 * - `mode="workflow"`：已有工作流，走 `/workflows/:wid/icon*`。
 * - `mode="draft"`：**新建对话框** —— 容器还不存在，没有 id，
 *   `POST /…/:id/icon` 无从调用。所以 "+" 只把 `File` 交给调用方
 *   （本地 object URL 预览），Builtin 则把 `iconBuiltinId` 交给调用方；
 *   真正落盘发生在容器落地之后（见 `stores/pm/*Store.ts` 的 create* 编排）。
 */

import { useCallback, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Check } from "lucide-react";
import { AuthedImage } from "./AuthedImage";
import { ProjectAvatar } from "./ProjectAvatar";
import {
  defaultIconForScope,
  resolveContainerIconUrl,
  type ProjectIconRef,
} from "../../lib/projectIcon";
import { LIBRARY_ICON_IDS } from "../../lib/libraryIcons";
import {
  fetchProjectIconAssets,
  fetchWorkflowIconAssets,
  uploadProjectIcon,
  uploadWorkflowIcon,
  type PmIconAsset,
} from "../../lib/pm-api";
import { OverlayScrollbar } from "./OverlayScrollbar";
import { LibraryIcon } from "./LibraryIcon";
import { useTranslation } from "../../i18n/useTranslation";
import { log } from "../../lib/logger";
import { cn } from "../../lib/utils";
import type { PmProject, PmWorkflow } from "../../lib/pm-types";

const IMAGE_EXTENSIONS = ["png", "jpg", "jpeg", "gif", "webp", "svg"];

/**
 * 草稿模式数据源 —— 选中的 `File` / builtin id 由调用方持有（创建后才落盘），
 * 本组件只负责预览与"选/清"两个动作。Custom 与 Builtin 互斥：选一边清另一边。
 */
export interface DraftIconSource {
  /**
   * 草稿属于哪个容器 —— 只用来挑默认图标（项目 → `projects.png`，
   * 工作流 → `workflow.png`）。草稿没有 id / metadata，`mode` 也推不出来，
   * 所以必须由调用方说清楚；缺省成 project 就是新建工作流时显示项目图标。
   */
  scope: "project" | "workflow";
  /** 本地预览 URL（object URL）；null = 还没选图。 */
  previewUrl: string | null;
  /** "+" 选完文件；`null` = 清除自定义图。 */
  onPickFile: (file: File | null) => void;
  /** 草稿期选中的 builtin 字形 id；与 previewUrl 互斥。 */
  builtinId?: string | null;
  /** Builtin 选中 / 清除（`null` = 清掉 builtin）。 */
  onPickBuiltin?: (id: string | null) => void;
}

type CommonProps = {
  /** 预览边长（px）。默认 64（与头像设置一致）。 */
  size?: number;
  /** 离线等场景禁用。 */
  disabled?: boolean;
};

type ContainerIconProps = {
  /** 当前图标引用（用于高亮选中项）。 */
  value: ProjectIconRef | null;
  /** 选中 / 清除回调（`null` = 用默认图标）。 */
  onChange: (ref: ProjectIconRef | null) => void;
};

export type ProjectIconPickerProps = CommonProps &
  (
    | ({
        mode: "project";
        project: PmProject;
      } & ContainerIconProps)
    | ({
        mode: "workflow";
        workflow: Pick<PmWorkflow, "id" | "title" | "metadata">;
      } & ContainerIconProps)
    | {
        mode: "draft";
        draft: DraftIconSource;
      }
  );

type PickerTab = "custom" | "builtin";

export function ProjectIconPicker(props: ProjectIconPickerProps) {
  const { disabled, size = 64 } = props;
  const draft = props.mode === "draft" ? props.draft : null;
  const value =
    props.mode === "project" || props.mode === "workflow" ? props.value : null;
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [tab, setTab] = useState<PickerTab>("custom");
  const [assets, setAssets] = useState<PmIconAsset[]>([]);
  const [busy, setBusy] = useState(false);

  const anchorRef = useRef<HTMLDivElement>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const [popupPos, setPopupPos] = useState<{ top: number; left: number } | null>(null);

  const computePos = useCallback(() => {
    const el = anchorRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    setPopupPos({ top: rect.bottom + 8, left: rect.left });
  }, []);

  const containerId =
    props.mode === "project"
      ? props.project.id
      : props.mode === "workflow"
        ? props.workflow.id
        : null;
  const iconScope: "project" | "workflow" =
    props.mode === "workflow" ? "workflow" : props.mode === "draft" ? props.draft.scope : "project";

  // Open on the tab that matches the current selection (builtin → Builtin,
  // otherwise Custom — including default / custom upload / empty draft).
  useEffect(() => {
    if (!open) return;
    const isBuiltin =
      (value?.kind === "builtin") ||
      (draft != null && !!draft.builtinId && !draft.previewUrl);
    setTab(isBuiltin ? "builtin" : "custom");
  }, [open, value, draft]);

  useEffect(() => {
    if (!open) return;
    computePos();
    if (containerId) {
      const fetchAssets =
        iconScope === "workflow" ? fetchWorkflowIconAssets : fetchProjectIconAssets;
      fetchAssets(containerId)
        .then(setAssets)
        .catch((err) => log.warn("[ProjectIconPicker] fetch assets failed:", err));
    }
    window.addEventListener("resize", computePos);
    window.addEventListener("scroll", computePos, true);
    return () => {
      window.removeEventListener("resize", computePos);
      window.removeEventListener("scroll", computePos, true);
    };
  }, [open, containerId, iconScope, computePos]);

  const select = useCallback(
    (ref: ProjectIconRef | null) => {
      if (draft) {
        if (ref === null) {
          draft.onPickFile(null);
          draft.onPickBuiltin?.(null);
        } else if (ref.kind === "builtin") {
          draft.onPickFile(null);
          draft.onPickBuiltin?.(ref.id);
        } else {
          // custom path cannot exist in draft (no upload yet) — ignore
        }
      } else if (props.mode === "project" || props.mode === "workflow") {
        props.onChange(ref);
      }
      setOpen(false);
    },
    [draft, props],
  );

  const handleUpload = useCallback(
    async (file: File) => {
      if (draft) {
        draft.onPickBuiltin?.(null);
        draft.onPickFile(file);
        setOpen(false);
        return;
      }
      if (props.mode !== "project" && props.mode !== "workflow") return;
      const id = props.mode === "project" ? props.project.id : props.workflow.id;
      const upload = props.mode === "workflow" ? uploadWorkflowIcon : uploadProjectIcon;
      setBusy(true);
      try {
        const asset = await upload(id, file);
        setAssets((prev) => [...prev, asset]);
        select({ kind: "custom", path: asset.relative_path });
      } catch (err) {
        log.warn("[ProjectIconPicker] upload failed:", err);
      } finally {
        setBusy(false);
      }
    },
    [draft, props, select],
  );

  const tiles = draft
    ? draft.previewUrl
      ? [{ key: "local", url: draft.previewUrl, selected: true, local: true }]
      : []
    : props.mode === "project" || props.mode === "workflow"
      ? assets.map((asset) => ({
          key: asset.relative_path,
          url: resolveContainerIconUrl(iconScope, containerId!, asset.relative_path),
          selected:
            props.value?.kind === "custom" && props.value.path === asset.relative_path,
          local: false,
        }))
      : [];

  const avatarEntity =
    props.mode === "project"
      ? props.project
      : props.mode === "workflow"
        ? props.workflow
        : null;

  const selectedBuiltinId =
    value?.kind === "builtin"
      ? value.id
      : draft?.builtinId && !draft.previewUrl
        ? draft.builtinId
        : null;

  const showClear =
    (!draft && value != null) ||
    (!!draft && (!!draft.previewUrl || !!draft.builtinId));

  return (
    <div className="relative" ref={anchorRef}>
      <button
        type="button"
        disabled={disabled || busy}
        onClick={() => {
          if (!open) computePos();
          setOpen((v) => !v);
        }}
        aria-label={t("pm.iconPicker.title")}
        className="fixed-radius relative block rounded-lg ring-1 ring-border-strong/60 transition hover:ring-border-strong disabled:cursor-not-allowed disabled:opacity-50"
      >
        {draft ? (
          draft.builtinId && !draft.previewUrl ? (
            <span
              className="inline-flex items-center justify-center rounded-md bg-surface text-text"
              style={{ width: size, height: size }}
            >
              <LibraryIcon
                icon={draft.builtinId}
                size={Math.max(12, Math.round(size * 0.55))}
              />
            </span>
          ) : (
            <img
              src={draft.previewUrl ?? defaultIconForScope(iconScope)}
              alt=""
              draggable={false}
              style={{ width: size, height: size }}
              className="rounded-md object-cover"
            />
          )
        ) : avatarEntity ? (
          <ProjectAvatar project={avatarEntity} scope={iconScope} size={size} />
        ) : null}
        <span className="absolute -bottom-0.5 -right-0.5 flex h-5 w-5 items-center justify-center rounded-full bg-btn-solid text-white shadow-sm">
          <svg viewBox="0 0 16 16" className="h-3 w-3 fill-current" xmlns="http://www.w3.org/2000/svg">
            <path d="M11.013 1.427a1.75 1.75 0 0 1 2.474 0l1.086 1.086a1.75 1.75 0 0 1 0 2.474l-8.61 8.61c-.21.21-.47.364-.756.445l-3.251.93a.75.75 0 0 1-.927-.928l.929-3.25c.081-.286.235-.547.445-.758l8.61-8.61Zm.176 4.823L11.5 7l-3-3-.31.31a.75.75 0 0 0-.177.764l.93 3.251a.75.75 0 0 1-.927.928l-3.251-.93Z" />
          </svg>
        </span>
      </button>

      {open &&
        createPortal(
          <>
            <div className="fixed inset-0 z-40" onClick={() => setOpen(false)} />
            <div
              className="fixed z-50 w-72 rounded-lg border border-border-outer bg-modal-surface p-3 shadow-lg max-h-[min(calc(100vh-120px),460px)] overflow-hidden"
              style={{ top: popupPos?.top ?? 0, left: popupPos?.left ?? 0 }}
            >
              {/* Tabs — same grammar as bot avatar picker (AgentSetupTab) */}
              <div className="mb-3 flex gap-1 border-b border-border-divider">
                <button
                  type="button"
                  onClick={() => setTab("custom")}
                  className={`px-3 py-1 text-xs font-medium transition-colors ${
                    tab === "custom"
                      ? "border-b-2 border-text text-text "
                      : "text-text-tertiary hover:text-text-tertiary "
                  }`}
                >
                  Custom
                </button>
                <button
                  type="button"
                  onClick={() => setTab("builtin")}
                  className={`px-3 py-1 text-xs font-medium transition-colors ${
                    tab === "builtin"
                      ? "border-b-2 border-text text-text "
                      : "text-text-tertiary hover:text-text-tertiary "
                  }`}
                >
                  Builtin
                </button>
              </div>

              <OverlayScrollbar
                maxHeight="min(calc(100vh-180px),380px)"
                className="overscroll-contain"
              >
                {tab === "custom" && (
                  <div className="grid grid-cols-4 gap-2">
                    <button
                      type="button"
                      onClick={() => fileInputRef.current?.click()}
                      disabled={busy}
                      aria-label={t("pm.iconPicker.upload")}
                      className="flex aspect-square items-center justify-center rounded-md border border-dashed border-border-strong text-text-tertiary transition-colors hover:border-border-strong hover:text-text-tertiary disabled:opacity-50"
                    >
                      <span className="text-lg">+</span>
                    </button>
                    {tiles.map((tile) => (
                      <div
                        key={tile.key}
                        className={`relative aspect-square overflow-hidden rounded-md border-2 transition-colors ${
                          tile.selected
                            ? "border-text"
                            : "border-transparent hover:border-border-strong"
                        }`}
                      >
                        {tile.local ? (
                          <img
                            src={tile.url}
                            alt={tile.key}
                            draggable={false}
                            className="h-full w-full cursor-pointer object-cover"
                            onClick={() => select(null)}
                          />
                        ) : (
                          <AuthedImage
                            src={tile.url}
                            alt={tile.key}
                            className="h-full w-full cursor-pointer object-cover"
                            onClick={() =>
                              select({ kind: "custom", path: tile.key })
                            }
                          />
                        )}
                      </div>
                    ))}
                  </div>
                )}

                {tab === "builtin" && (
                  <div className="grid grid-cols-5 gap-1.5">
                    {LIBRARY_ICON_IDS.map((id) => {
                      const selected = selectedBuiltinId === id;
                      return (
                        <button
                          key={id}
                          type="button"
                          disabled={busy}
                          onClick={() => select({ kind: "builtin", id })}
                          aria-label={id}
                          aria-pressed={selected}
                          title={id}
                          className={cn(
                            "relative flex aspect-square items-center justify-center rounded-md p-1 transition-colors",
                            selected
                              ? "bg-accent/15 ring-1 ring-accent"
                              : "hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15",
                          )}
                        >
                          <LibraryIcon icon={id} size={20} />
                          {selected && (
                            <Check className="absolute -right-0.5 -top-0.5 h-3 w-3 rounded-full bg-btn-solid p-[1px] text-white" />
                          )}
                        </button>
                      );
                    })}
                  </div>
                )}

                {showClear && (
                  <button
                    type="button"
                    onClick={() => select(null)}
                    disabled={busy}
                    className="mt-3 w-full rounded-md px-3 py-1.5 text-xs font-medium text-text-tertiary hover:bg-[var(--color-accent)]/10 disabled:opacity-50 dark:hover:bg-[var(--color-accent)]/15"
                  >
                    {t("pm.iconPicker.clear")}
                  </button>
                )}
              </OverlayScrollbar>
            </div>
          </>,
          document.body,
        )}

      <input
        ref={fileInputRef}
        type="file"
        accept={IMAGE_EXTENSIONS.map((e) => `.${e}`).join(",")}
        className="hidden"
        onChange={(e) => {
          const file = e.target.files?.[0];
          e.target.value = "";
          if (file) void handleUpload(file);
        }}
      />
    </div>
  );
}
