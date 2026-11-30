/**
 * LibraryIconPicker — 文档库图标选择器（Custom | Builtin，对标 bot 头像弹层）。
 *
 * **预览即触发器** + 右下铅笔角标 + 左 Custom / 右 Builtin：
 * - **Custom**：`+` 上传 + 已上传资产网格 + 默认 docs 图标（值 `null`）。
 *   新建对话框没有 `libraryId` 时，`+` 只把 `File` 交给调用方（object URL
 *   预览），真正上传发生在库落地之后。
 * - **Builtin**：`LIBRARY_ICONS` 静态网格（与 pm / workflow 同源）。
 */

import { useCallback, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Check, Pencil } from "lucide-react";
import { LIBRARY_ICON_IDS, isLibraryCustomIcon } from "../../lib/libraryIcons";
import {
  fetchLibraryIconAssets,
  resolveLibraryIconUrl,
  uploadLibraryIcon,
  type DocIconAsset,
} from "../../lib/doc-api";
import { OverlayScrollbar } from "../../components/common/OverlayScrollbar";
import { AuthedImage } from "../../components/common/AuthedImage";
import { useTranslation } from "../../i18n/useTranslation";
import { log } from "../../lib/logger";
import { cn } from "../../lib/utils";
import { LibraryIcon } from "../../components/common/LibraryIcon";

const IMAGE_EXTENSIONS = ["png", "jpg", "jpeg", "gif", "webp", "svg"];

type PickerTab = "custom" | "builtin";

export function LibraryIconPicker({
  value,
  onChange,
  size = 48,
  disabled,
  /** 已有库：上传 / 列资产。缺省 = 新建草稿（只本地预览 File）。 */
  libraryId,
  /** 草稿期本地预览 URL；与 `onPickFile` 成对。 */
  draftPreviewUrl,
  onPickFile,
}: {
  value: string | null;
  onChange: (icon: string | null) => void;
  size?: number;
  disabled?: boolean;
  libraryId?: string | null;
  draftPreviewUrl?: string | null;
  onPickFile?: (file: File | null) => void;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [tab, setTab] = useState<PickerTab>("custom");
  const [assets, setAssets] = useState<DocIconAsset[]>([]);
  const [busy, setBusy] = useState(false);
  const anchorRef = useRef<HTMLButtonElement>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const [pos, setPos] = useState<{ top: number; left: number } | null>(null);

  const computePos = useCallback(() => {
    const el = anchorRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    setPos({ top: rect.bottom + 8, left: rect.left });
  }, []);

  useEffect(() => {
    if (!open) return;
    // Builtin glyph → Builtin tab; custom path / default / draft file → Custom.
    const isBuiltin =
      !!value && !isLibraryCustomIcon(value) && !draftPreviewUrl;
    setTab(isBuiltin ? "builtin" : "custom");
    computePos();
    if (libraryId) {
      fetchLibraryIconAssets(libraryId)
        .then(setAssets)
        .catch((err) => log.warn("[LibraryIconPicker] fetch assets failed:", err));
    }
    window.addEventListener("resize", computePos);
    window.addEventListener("scroll", computePos, true);
    return () => {
      window.removeEventListener("resize", computePos);
      window.removeEventListener("scroll", computePos, true);
    };
  }, [open, value, draftPreviewUrl, libraryId, computePos]);

  const decide = (icon: string | null) => {
    onPickFile?.(null);
    onChange(icon);
    setOpen(false);
  };

  const handleUpload = async (file: File) => {
    if (!libraryId) {
      // Draft: hand the File to the caller; they preview via object URL.
      onPickFile?.(file);
      onChange(null);
      setOpen(false);
      return;
    }
    setBusy(true);
    try {
      const asset = await uploadLibraryIcon(libraryId, file);
      setAssets((prev) => [...prev, asset]);
      onChange(asset.relative_path);
      setOpen(false);
    } catch (err) {
      log.warn("[LibraryIconPicker] upload failed:", err);
    } finally {
      setBusy(false);
    }
  };

  const tiles: Array<{
    key: string;
    url: string;
    selected: boolean;
    local: boolean;
  }> = [];
  if (draftPreviewUrl) {
    tiles.push({
      key: "local",
      url: draftPreviewUrl,
      selected: true,
      local: true,
    });
  }
  if (libraryId) {
    for (const asset of assets) {
      tiles.push({
        key: asset.relative_path,
        url: resolveLibraryIconUrl(libraryId, asset.relative_path),
        selected: value === asset.relative_path,
        local: false,
      });
    }
  }

  return (
    <>
      <button
        ref={anchorRef}
        type="button"
        disabled={disabled || busy}
        onClick={() => {
          if (!open) computePos();
          setOpen((v) => !v);
        }}
        aria-label={t("doc.library.iconPickerTitle")}
        className="relative block rounded-lg ring-1 ring-border-strong/60 transition hover:ring-border-strong disabled:cursor-not-allowed disabled:opacity-50"
      >
        {draftPreviewUrl ? (
          <img
            src={draftPreviewUrl}
            alt=""
            draggable={false}
            style={{ width: size, height: size }}
            className="rounded-md object-cover"
          />
        ) : (
          <LibraryIcon icon={value} size={size} className="rounded-md" />
        )}
        <span className="absolute -bottom-0.5 -right-0.5 flex h-5 w-5 items-center justify-center rounded-full bg-btn-solid text-white shadow-sm">
          <Pencil className="h-3 w-3" />
        </span>
      </button>

      {open &&
        pos &&
        createPortal(
          <>
            <div className="fixed inset-0 z-[60]" onClick={() => setOpen(false)} />
            <div
              className="fixed z-[61] w-72 rounded-lg border border-border-outer bg-modal-surface p-3 shadow-lg max-h-[min(calc(100vh-120px),460px)] overflow-hidden"
              style={{ top: pos.top, left: pos.left }}
              role="dialog"
              aria-label={t("doc.library.iconPickerTitle")}
            >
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

              <OverlayScrollbar maxHeight="min(calc(100vh-180px),380px)" className="overscroll-contain">
                {tab === "custom" && (
                  <div className="grid grid-cols-4 gap-2">
                    <button
                      type="button"
                      onClick={() => fileInputRef.current?.click()}
                      disabled={busy}
                      aria-label={t("doc.library.uploadIcon")}
                      className="flex aspect-square items-center justify-center rounded-md border border-dashed border-border-strong text-text-tertiary transition-colors hover:border-border-strong hover:text-text-tertiary disabled:opacity-50"
                    >
                      <span className="text-lg">+</span>
                    </button>
                    <IconTile
                      label={t("doc.library.defaultIcon")}
                      selected={value === null && !draftPreviewUrl}
                      onPick={() => decide(null)}
                    >
                      <LibraryIcon icon={null} size={28} />
                    </IconTile>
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
                            onClick={() => {
                              onPickFile?.(null);
                              setOpen(false);
                            }}
                          />
                        ) : (
                          <AuthedImage
                            src={tile.url}
                            alt={tile.key}
                            className="h-full w-full cursor-pointer object-cover"
                            onClick={() => decide(tile.key)}
                          />
                        )}
                      </div>
                    ))}
                  </div>
                )}

                {tab === "builtin" && (
                  <div className="grid grid-cols-5 gap-1.5">
                    {LIBRARY_ICON_IDS.map((id) => (
                      <IconTile
                        key={id}
                        label={id}
                        selected={value === id}
                        onPick={() => decide(id)}
                      >
                        <LibraryIcon icon={id} size={20} />
                      </IconTile>
                    ))}
                  </div>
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
    </>
  );
}

function IconTile({
  label,
  selected,
  onPick,
  children,
}: {
  label: string;
  selected: boolean;
  onPick: () => void;
  children: React.ReactNode;
}) {
  return (
    <button
      type="button"
      onClick={onPick}
      aria-label={label}
      aria-pressed={selected}
      title={label}
      className={cn(
        "relative flex aspect-square items-center justify-center rounded-md p-1 transition-colors",
        selected
          ? "bg-accent/15 ring-1 ring-accent"
          : "hover:bg-[var(--color-accent)]/10",
      )}
    >
      {children}
      {selected && (
        <Check className="absolute -right-0.5 -top-0.5 h-3 w-3 rounded-full bg-btn-solid p-[1px] text-white" />
      )}
    </button>
  );
}
