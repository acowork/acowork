/**
 * DocEditor — doc 视图右侧编辑器（设计 §7 / plan D2-3）。
 *
 * - 单一编辑引擎（ADR-079 D1 / P0）：Tiptap 富文本（懒加载）。Markdown 源码
 *   引擎与分栏模式已下线 —— 编辑只有富文本一种形态。
 * - 编辑/预览两模式：预览 = DocMarkdownView（同渲染栈）。打开默认预览，
 *   切编辑由用户在顶栏显式点选（新建文档例外，见 treeStore.createDoc）。
 * - 保存：PUT 携带 `base_version`（乐观并发）；409 `version_conflict` →
 *   amber banner「文档已被他人更新」+ 刷新按钮（不静默覆盖）。
 * - 来源标记：Agent add-to-doc 导入的文档展示 instance_id 的 display_name
 *   + workspace_path badge（ADR-073：通过 agentStore 把 instance_id
 *   解析为人类可读名，而不是直接显示原始 UUID）。
 * - 切换文档且本地有未保存修改 → ConfirmDialog 确认丢弃。
 * - rich 引擎动态 import()（Tiptap + micromark 不进首屏 chunk）；
 *   加载失败 → amber 提示（显式失败，不静默）。
 */

import { useEffect, useRef, useState } from "react";
import { Check, Eye, FileText, Loader2, Pencil, RefreshCw, Save, Sparkles } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { LibraryLanding } from "./LibraryLanding";
import { LibraryOverview } from "./LibraryOverview";
import {
  confirmPendingNav,
  rememberLibraryForDoc,
} from "./docNav";
import { useDocEditorStore } from "../../stores/doc/editorStore";
import { useDocHealthStore } from "../../stores/doc/healthStore";
import { useDocTreeStore } from "../../stores/doc/treeStore";
import { useAgentStore } from "../../stores/agentStore";
import { ConfirmDialog } from "../../components/common/ConfirmDialog";
import { CapsuleSegmented } from "../../components/common/CapsuleSegmented";
import { cn } from "../../lib/utils";
import { DocMarkdownView } from "./DocMarkdownView";
import { DocFilePreview } from "./DocFilePreview";
import { docEntryFromRead } from "../../lib/docEntry";
// 仅类型引用（懒加载边界：DocRichEditor 运行时经动态 import() 进入）。
import type { DocRichEditor } from "../../components/doc/editor/DocRichEditor";

/** 解析 agent instance_id → 显示名（meta.display_name ?? meta.name ?? id）。
 *  agentStore 是按 instance_id 索引的（ADR-073），与 `import.instance_id`
 *  的语义一致 —— 这里「键即查表 key」。 */
function resolveAgentName(
  agents: Record<string, { meta?: { display_name?: string; name?: string } }>,
  id: string | null,
): string | null {
  if (!id) return null;
  const a = agents[id];
  if (!a?.meta) return id;
  return a.meta.display_name || a.meta.name || id;
}

/**
 * 打开/切换文档时压在顶栏下边框上的 2px 不确定进度条。
 *
 * 绝对定位，不占布局：出现和消失都不会把下面的内容推一格（一条会推挤 2px 的
 * 进度条比没有更刺眼）。扫光样式在 globals.css 的 `.doc-open-bar` —— 那里用
 * `background-position` 而不是位移子元素，reduced-motion 冻结时它停在一条
 * 静止的浅色实线上，不会消失。
 */
function OpeningBar({ active }: { active: boolean }) {
  if (!active) return null;
  return (
    <div
      className="pointer-events-none absolute inset-x-0 -bottom-px z-10 h-[2px] overflow-hidden"
      role="presentation"
    >
      <div className="doc-open-bar h-full w-full" />
    </div>
  );
}

export function DocEditor() {
  const { t } = useTranslation();
  const healthy = useDocHealthStore((s) => s.healthy);
  const doc = useDocEditorStore((s) => s.doc);
  const content = useDocEditorStore((s) => s.content);
  const dirty = useDocEditorStore((s) => s.dirty);
  const saving = useDocEditorStore((s) => s.saving);
  const loading = useDocEditorStore((s) => s.loading);
  const mode = useDocEditorStore((s) => s.mode);
  const conflict = useDocEditorStore((s) => s.conflict);
  const saveError = useDocEditorStore((s) => s.saveError);
  const pendingOpenDocId = useDocEditorStore((s) => s.pendingOpenDocId);
  const pendingNav = useDocEditorStore((s) => s.pendingNav);
  const openingDocId = useDocEditorStore((s) => s.openingDocId);
  /** 正在换文档：旧内容还在屏幕上（`openDoc` 不清 `doc`），所以这一位是
   *  这一屏上唯一的「正在加载」信号。 */
  const opening = Boolean(openingDocId);
  const setMode = useDocEditorStore((s) => s.setMode);
  const setContent = useDocEditorStore((s) => s.setContent);
  const save = useDocEditorStore((s) => s.save);
  const reload = useDocEditorStore((s) => s.reload);
  const confirmPendingOpen = useDocEditorStore((s) => s.confirmPendingOpen);
  const cancelPendingOpen = useDocEditorStore((s) => s.cancelPendingOpen);
  const clearPendingNav = useDocEditorStore((s) => s.clearPendingNav);
  const focusedLibraryId = useDocTreeStore((s) => s.focusedLibraryId);
  const activeTabId = useDocEditorStore((s) => s.activeTabId);
  // ADR-073: agentStore.agents 是按 **instance_id** 索引的（UUID）；
  // `doc.meta.import.instance_id` 正好是同一 key，可直接查表解析为
  // 人类可读的 display name（> name > 原始 UUID）。Store 未加载时
  // fallback 到 instance_id 本身（badge 不至于显示空字符串）。
  const agents = useAgentStore((s) => s.agents);
  const explorerActive = activeTabId === null;

  // Keep breadcrumb "up" aimed at the owning library after any open.
  useEffect(() => {
    if (doc?.meta.doc_id) rememberLibraryForDoc(doc.meta.doc_id);
  }, [doc?.meta.doc_id]);

  // ── Tiptap 富文本引擎（ADR-079 P0）：动态 import() 懒加载 ──────
  // micromark + Tiptap 不进首屏 chunk；加载失败 → 显式报错，不静默回退。
  const [RichEditorComp, setRichEditorComp] = useState<typeof DocRichEditor | null>(null);
  const [richFailed, setRichFailed] = useState(false);
  const richEditorRef = useRef<unknown>(null);
  useEffect(() => {
    let cancelled = false;
    import("../../components/doc/editor/DocRichEditor").then(
      (mod) => {
        if (!cancelled) setRichEditorComp(() => mod.DocRichEditor);
      },
      () => {
        if (!cancelled) setRichFailed(true);
      },
    );
    return () => {
      cancelled = true;
    };
  }, []);

  // Apply doc-library search jump once the TipTap instance is ready.
  useEffect(() => {
    if (mode !== "edit" || loading || !doc) return;
    const hit = useDocEditorStore.getState().pendingSearchHit;
    if (!hit) return;
    const ed = richEditorRef.current;
    if (!ed) return;
    useDocEditorStore.getState().consumePendingSearchHit();
    void import("../../components/doc/docSearchHitFlash").then(({ flashDocSearchHit }) => {
      flashDocSearchHit(ed as never, hit);
    });
  }, [mode, loading, doc?.meta.doc_id, RichEditorComp]);

  const [savedTick, setSavedTick] = useState(0);

  // Explorer tab (or no open doc): library home / folder overview.
  // Open file tabs stay stashed — do not require `!doc` alone.
  if (explorerActive && !loading) {
    if (focusedLibraryId) return <LibraryOverview libraryId={focusedLibraryId} />;
    return <LibraryLanding />;
  }

  if (!doc && !loading) {
    if (focusedLibraryId) return <LibraryOverview libraryId={focusedLibraryId} />;
    return <LibraryLanding />;
  }

  if (loading && !doc) {
    return (
      <div className="flex h-full items-center justify-center gap-2 text-xs text-text-tertiary" role="status">
        <Loader2 className="h-4 w-4 animate-spin" aria-hidden />
        {t("common.loading")}
      </div>
    );
  }

  if (!doc) return null;

  // 导入的文件条目（pdf / docx / 图片…）没有 Markdown 正文可编辑：整块让给
  // 预览面板，用的就是右侧工作区那套 viewer（见 DocFilePreview）。
  if (doc.meta.ext) {
    // 文件条目（pdf / docx / 图片…）没有可编辑正文，也不再需要自己的顶栏：
    // 面包屑在 DocPathBar 那一行里，这里直接给预览面板，避免再空出
    // 一条（没有内容的）标题栏。
    return (
      <div className="flex h-full min-h-0 flex-col" aria-busy={opening || undefined}>
        {/* 零高度锚点：进度条绝对定位，压在预览区顶端，不占布局。 */}
        <div className="relative shrink-0">
          <OpeningBar active={opening} />
        </div>
        <div
          className={cn(
            "min-h-0 flex-1 transition-opacity duration-150",
            opening && "opacity-60",
          )}
          inert={opening}
        >
          <DocFilePreview entry={docEntryFromRead(doc)} dismissDocSelection />
        </div>
        <ConfirmDialog
          open={pendingOpenDocId !== null || pendingNav !== null}
          title={t("doc.discardTitle")}
          message={t("doc.discardSwitchMsg")}
          confirmLabel={t("doc.discard")}
          destructive
          onCancel={() => {
            cancelPendingOpen();
            clearPendingNav();
          }}
          onConfirm={() => {
            if (pendingNav) confirmPendingNav();
            else void confirmPendingOpen();
          }}
        />
      </div>
    );
  }

  const handleSave = async () => {
    const ok = await save();
    if (ok) {
      setSavedTick((n) => n + 1);
      setTimeout(() => setSavedTick((n) => n + 1), 2500);
    }
  };

  return (
    <div className="flex h-full min-w-0 flex-1 flex-col bg-editor-canvas">
      {/* ── 顶栏：导入来源 + 路径 / 版本 + 模式/保存 ──────────────
          面包屑在上方的路径栏（DocPathBar）里，这里只放文档自身的信息。 */}
      <div className="relative flex shrink-0 items-center gap-2 border-b border-border-divider px-3 py-1.5">
        <FileText className="h-4 w-4 shrink-0 text-text-tertiary" aria-hidden />
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            {doc.meta.import && (() => {
              // ADR-073: resolve the runtime instance_id to its human
              // display name. Tooltip keeps the raw UUID for forensic
              // debuggability (so the actual instance can be grepped
              // against the Gateway installed_agents log).
              const importer = resolveAgentName(agents, doc.meta.import.instance_id);
              const instanceId = doc.meta.import.instance_id;
              return (
                <span
                  className="inline-flex max-w-[45%] shrink items-center gap-1 truncate rounded-full bg-violet-50 px-1.5 py-0.5 text-10 text-violet-600 dark:bg-violet-900/30 dark:text-violet-300"
                  title={`${instanceId} · ${doc.meta.import.workspace_path}`}
                >
                  <Sparkles className="h-2.5 w-2.5 shrink-0" aria-hidden />
                  <span className="truncate">{t("doc.importedBy", { agent: importer ?? instanceId })}</span>
                </span>
              );
            })()}
          </div>
          <div className="flex items-center gap-2 text-10 text-text-tertiary">
            <span className="truncate">{doc.path}</span>
            <span aria-label={t("doc.versionLabel")}>v{doc.meta.version}</span>
            {opening && (
              // 进度条只说「有东西在动」，这句说出「在装载哪一篇」的语义，
              // 也是读屏器唯一会念出来的加载信号（`aria-busy` 不发音）。
              <span className="inline-flex shrink-0 items-center gap-1 text-[var(--color-accent)]" role="status">
                <Loader2 className="h-2.5 w-2.5 animate-spin" aria-hidden />
                {t("common.loading")}
              </span>
            )}
            {dirty && <span className="text-warning">{t("doc.unsaved")}</span>}
            {savedTick % 2 === 1 && !dirty && (
              <span className="inline-flex items-center gap-0.5 text-ok">
                <Check className="h-2.5 w-2.5" aria-hidden />
                {t("doc.saved")}
              </span>
            )}
          </div>
        </div>

        {/* 模式切换（编辑 / 预览） */}
        {/* 编辑 / 预览：与右侧设置面板、文档树同一颗胶囊分段控件 */}
        <CapsuleSegmented
          items={[
            { key: "edit" as const, label: t("doc.edit"), icon: <Pencil className="h-3 w-3 shrink-0" aria-hidden /> },
            { key: "preview" as const, label: t("doc.preview"), icon: <Eye className="h-3 w-3 shrink-0" aria-hidden /> },
          ]}
          value={mode}
          onChange={setMode}
          ariaLabel={t("doc.modeLabel")}
          semantics="tab"
          size="sm"
          disabled={!healthy}
          className="shrink-0"
        />

        <button
          type="button"
          disabled={!dirty || saving || !healthy}
          onClick={() => void handleSave()}
          className={cn(
            "flex shrink-0 items-center gap-1 rounded-md px-2 py-1 text-11 font-medium transition-colors disabled:opacity-40",
            dirty
              ? "bg-accent-strong text-white hover:opacity-90"
              : "border border-border-outer text-text-tertiary",
          )}
        >
          {saving ? <Loader2 className="h-3 w-3 animate-spin" aria-hidden /> : <Save className="h-3 w-3" aria-hidden />}
          {t("doc.save")}
        </button>
        <OpeningBar active={opening} />
      </div>

      {/* ── 409 版本冲突 / 错误 banner ─────────────────────── */}
      {conflict && (
        <div className="flex shrink-0 items-center gap-2 border-b border-warning-border bg-warning-surface px-3 py-1.5 text-11 text-warning-quiet">
          <span className="flex-1">{t("doc.versionConflict")}</span>
          <button
            type="button"
            onClick={() => void reload()}
            className="inline-flex items-center gap-1 rounded bg-warning-solid px-2 py-0.5 font-medium text-white hover:bg-amber-700"
          >
            <RefreshCw className="h-3 w-3" aria-hidden />
            {t("doc.refreshNow")}
          </button>
        </div>
      )}
      {saveError && !conflict && (
        <div className="flex shrink-0 items-center gap-2 border-b border-danger-border bg-danger-surface px-3 py-1.5 text-11 text-danger-text">
          <span className="flex-1">{saveError}</span>
        </div>
      )}

      {/* rich 引擎加载失败由下方编辑区就地提示（ADR-079 §7：不静默回退）。 */}

      {/* ── 编辑 / 预览 ───────────────────────────────────── */}
      {/* 打开/切换期间：旧正文降不透明度并 inert —— 保留旧内容是零空白闪烁的
          代价，但它此刻不能「可操作」（点链接 / 打字都会落到即将消失的那一篇
          上）。进度条和顶栏文案才是这一屏的加载信号。 */}
      {mode === "preview" ? (
        <div
          className={cn("h-full min-h-0 transition-opacity duration-150", opening && "opacity-60")}
          inert={opening}
        >
          <DocMarkdownView content={content} basePath={doc.path} />
        </div>
      ) : (
        <div
          className={cn("flex h-full min-h-0 flex-1 transition-opacity duration-150", opening && "opacity-60")}
          inert={opening}
        >
          {/* 编辑引擎：Tiptap 富文本（懒加载） */}
          <div className="min-h-0 min-w-0 flex-1">
            {RichEditorComp ? (
              <RichEditorComp
                key={doc.meta.doc_id}
                contentMd={content}
                readOnly={!healthy}
                placeholder={t("doc.richPlaceholder")}
                onContentChange={setContent}
                onSave={() => void handleSave()}
                onEditorReady={(ed) => {
                  richEditorRef.current = ed;
                  const hit = useDocEditorStore.getState().pendingSearchHit;
                  if (!hit) return;
                  useDocEditorStore.getState().consumePendingSearchHit();
                  void import("../../components/doc/docSearchHitFlash").then(
                    ({ flashDocSearchHit }) => {
                      flashDocSearchHit(ed as never, hit);
                    },
                  );
                }}
              />
            ) : richFailed ? (
              // 加载失败：上面那条 amber 提示已经说明原因，这里不再转圈
              // （源码引擎已下线，没有可降级的目标 —— 转圈会一直转下去）。
              <div className="flex h-full items-center justify-center text-xs text-text-tertiary">
                {t("doc.richLoadFailed")}
              </div>
            ) : (
              <div className="flex h-full items-center justify-center gap-2 text-xs text-text-tertiary">
                <Loader2 className="h-4 w-4 animate-spin" aria-hidden />
                {t("doc.editorLoadingRich")}
              </div>
            )}
          </div>
        </div>
      )}

      {/* ── 切文档 / 回首页 / 进库概览：共用丢弃确认 */}
      <ConfirmDialog
        open={pendingOpenDocId !== null || pendingNav !== null}
        title={t("doc.discardTitle")}
        message={t("doc.discardSwitchMsg")}
        confirmLabel={t("doc.discard")}
        destructive
        onCancel={() => {
          cancelPendingOpen();
          clearPendingNav();
        }}
        onConfirm={() => {
          if (pendingNav) confirmPendingNav();
          else void confirmPendingOpen();
        }}
      />
    </div>
  );
}
