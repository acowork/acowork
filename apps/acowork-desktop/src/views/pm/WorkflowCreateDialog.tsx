/**
 * WorkflowCreateDialog — 新建工作流对话框（一步到位）。
 *
 * 与 `ProjectCreateDialog` **同构**：同一个弹层外壳、同一套控件语法
 * （`ProjectIconPicker` 草稿态 / `StyledInput` / `StyledTextarea` /
 * `Dropdown` / 候选成员行），一次收齐 图标 / 名称 / 描述 / 成员 / 群主。
 *
 * 为什么不是侧栏里的一个内联输入框：工作流建完还要去设置面板补图标、
 * 邀成员 —— 和项目当初一样的三段式往返。这里一步收齐。
 *
 * 图标为什么是「创建后上传」：`POST /workflows/:wid/icon` 按工作流寻址，
 * 草稿期没有 wid。选中的文件先以 object URL 本地预览，工作流落地后才
 * 真正上传并回写 `metadata.icon`；上传失败不影响工作流本体，只降级成
 * 一条 warning toast（见 `stores/pm/workflowStore.ts` 的 `createWorkflow`）。
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Check, X } from "lucide-react";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import type { PmMemberKind } from "../../lib/pm-types";
import { Dropdown } from "../../components/common/Dropdown";
import { OverlayScrollbar } from "../../components/common/OverlayScrollbar";
import { StyledInput, StyledTextarea } from "../../components/common/StyledInput";
import { ProjectIconPicker } from "../../components/common/ProjectIconPicker";
import { showToast } from "../../components/common/ToastProvider";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import {
  DIALOG_BACKDROP_CLASS,
  DIALOG_SHEET_CLASS,
  DIALOG_STD_MAX_CLASS,
} from "../../lib/dialogChrome";
import {
  MemberAvatar,
  useInviteCandidates,
  useSelfAccount,
  type ResolvedMember,
} from "./pmMembers";

/** 警告键 → 文案 key（store 不做 i18n，调用方映射）。 */
const WARNING_KEYS = {
  icon: "pm.createWarnIcon",
  member: "pm.createWarnMember",
  owner: "pm.createWarnOwner",
} as const;

export function WorkflowCreateDialog({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const createWorkflow = usePmWorkflowStore((s) => s.createWorkflow);

  const self = useSelfAccount();
  const { agents: agentCandidates, humans: humanCandidates } = useInviteCandidates();

  const [title, setTitle] = useState("");
  const [description, setDescription] = useState("");
  const [iconFile, setIconFile] = useState<File | null>(null);
  const [iconPreviewUrl, setIconPreviewUrl] = useState<string | null>(null);
  const [iconBuiltinId, setIconBuiltinId] = useState<string | null>(null);
  const [selected, setSelected] = useState<Record<string, PmMemberKind>>({});
  // null = 还没选 → 落到创建者本人（后端 `Workflow::owner()` 的默认值）。
  const [ownerChoice, setOwnerChoice] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const titleRef = useRef<HTMLInputElement>(null);

  // 打开即聚焦标题。
  useEffect(() => {
    titleRef.current?.focus();
  }, []);

  // 本地预览：object URL 生命周期跟着 File，换图 / 卸载都释放。
  useEffect(() => {
    if (!iconFile) {
      setIconPreviewUrl(null);
      return;
    }
    const url = URL.createObjectURL(iconFile);
    setIconPreviewUrl(url);
    return () => URL.revokeObjectURL(url);
  }, [iconFile]);

  // ESC 关闭（保存中不打断）。
  useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !saving) onClose();
    };
    window.addEventListener("keydown", handler);
    return () => window.removeEventListener("keydown", handler);
  }, [onClose, saving]);

  // 创建者不进阶成员列表 —— 后端建流时已把 `created_by` 写成成员，再邀请
  // 必然 409；群主下拉则不过滤（默认值就是创建者）。
  const memberCandidates = useMemo(
    () => humanCandidates.filter((c) => c.instance_id !== self?.user_id),
    [humanCandidates, self?.user_id],
  );

  const ownerId = ownerChoice ?? self?.user_id ?? "";
  const ownerOptions = useMemo(
    () =>
      humanCandidates.map((c) => ({
        value: c.instance_id,
        label: c.displayName ?? c.instance_id,
      })),
    [humanCandidates],
  );

  const selectedIds = useMemo(() => new Set(Object.keys(selected)), [selected]);
  const selectedRows = useMemo(
    () =>
      [...agentCandidates, ...humanCandidates].filter((c) =>
        selectedIds.has(c.instance_id),
      ),
    [agentCandidates, humanCandidates, selectedIds],
  );

  const toggleMember = useCallback((id: string, kind: PmMemberKind) => {
    setSelected((prev) => {
      const next = { ...prev };
      if (next[id]) delete next[id];
      else next[id] = kind;
      return next;
    });
  }, []);

  const handleCreate = useCallback(async () => {
    const trimmed = title.trim();
    if (!trimmed) {
      showToast({ type: "warning", message: t("pm.newWorkflowTitleRequired") });
      titleRef.current?.focus();
      return;
    }
    setSaving(true);
    const outcome = await createWorkflow({
      title: trimmed,
      description: description.trim(),
      iconFile,
      iconBuiltinId: iconFile ? null : iconBuiltinId,
      members: Object.entries(selected).map(([instance_id, kind]) => ({
        instance_id,
        kind,
      })),
      // 没选 / 选的就是自己 = 不转让（后端 owner 回退 created_by）
      ownerId: ownerId && ownerId !== self?.user_id ? ownerId : null,
    });
    setSaving(false);
    if (!outcome) {
      showToast({ type: "error", message: t("pm.workflowCreateFailed") });
      return;
    }
    onClose();
    showToast({ type: "success", message: t("pm.workflowCreated") });
    for (const w of outcome.warnings) {
      showToast({ type: "warning", message: t(WARNING_KEYS[w]) });
    }
  }, [
    title,
    description,
    iconFile,
    iconBuiltinId,
    selected,
    ownerId,
    self?.user_id,
    createWorkflow,
    onClose,
    t,
  ]);

  const renderCandidateRow = (c: ResolvedMember) => {
    const on = selectedIds.has(c.instance_id);
    return (
      <li key={c.instance_id}>
        <button
          type="button"
          onClick={() => toggleMember(c.instance_id, c.kind)}
          aria-pressed={on}
          className={cn(
            "flex w-full items-center gap-2 rounded px-1.5 py-1 text-left transition-colors",
            "hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15",
            on && "bg-accent-strong/10",
          )}
        >
          <MemberAvatar member={c} size={20} />
          <span className="min-w-0 flex-1 truncate text-11 text-text">
            {c.displayName ?? c.instance_id}
          </span>
          {on && <Check size={12} className="shrink-0 text-[var(--color-accent)]" />}
        </button>
      </li>
    );
  };

  const labelCls = "mb-1 block text-11 font-medium text-text-secondary";

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center">
      <div
        className={DIALOG_BACKDROP_CLASS}
        onClick={() => !saving && onClose()}
      />
      <div
        className={cn(
          DIALOG_SHEET_CLASS,
          DIALOG_STD_MAX_CLASS,
          "flex w-full max-w-md flex-col overflow-hidden",
        )}
        role="dialog"
        aria-modal="true"
        aria-labelledby="pm-new-workflow-title"
      >
        <header className="flex min-h-[var(--ui-dialog-zone-h)] shrink-0 items-center justify-between border-b border-border-divider px-4 py-2">
          <h3
            id="pm-new-workflow-title"
            className="text-sm font-semibold text-text"
          >
            {t("pm.newWorkflow")}
          </h3>
          <button
            type="button"
            onClick={onClose}
            disabled={saving}
            aria-label={t("common.close")}
            className="rounded p-1 text-text-tertiary hover:bg-[var(--color-accent)]/10 disabled:opacity-40 dark:hover:bg-[var(--color-accent)]/15"
          >
            <X size={14} />
          </button>
        </header>

        <OverlayScrollbar fill="flex" className="px-4 py-3">
          <div className="space-y-3">
            {/* ── 图标 + 名称（同一行：图标即头像，与项目对话框同形）── */}
            <div className="flex items-center gap-3">
              <ProjectIconPicker
                mode="draft"
                draft={{
                  scope: "workflow",
                  previewUrl: iconPreviewUrl,
                  onPickFile: (file) => {
                    setIconFile(file);
                    if (file) setIconBuiltinId(null);
                  },
                  builtinId: iconBuiltinId,
                  onPickBuiltin: (id) => {
                    setIconBuiltinId(id);
                    if (id) setIconFile(null);
                  },
                }}
                size={48}
                disabled={saving}
              />
              <div className="min-w-0 flex-1">
                <label htmlFor="pm-new-workflow-name" className={labelCls}>
                  {t("pm.workflowName")}
                </label>
                <StyledInput
                  ref={titleRef}
                  id="pm-new-workflow-name"
                  value={title}
                  onChange={(e) => setTitle(e.target.value)}
                  onKeyDown={(e) => {
                    // Enter 只在标题框里触发创建；描述框要能换行
                    if (e.key === "Enter") void handleCreate();
                  }}
                  placeholder={t("pm.newWorkflowPlaceholder")}
                  disabled={saving}
                />
              </div>
            </div>

            {/* ── 描述 ───────────────────────────────────────────── */}
            <div>
              <label htmlFor="pm-new-workflow-desc" className={labelCls}>
                {t("pm.projectRemark")}
              </label>
              <StyledTextarea
                id="pm-new-workflow-desc"
                rows={2}
                value={description}
                onChange={(e) => setDescription(e.target.value)}
                placeholder={t("pm.newWorkflowDescPlaceholder")}
                disabled={saving}
              />
            </div>

            {/* ── 成员 ───────────────────────────────────────────── */}
            <div>
              <div className={labelCls}>
                {t("pm.members")}
                {selectedRows.length > 0 ? ` · ${selectedRows.length}` : ""}
              </div>
              {selectedRows.length > 0 && (
                <div className="mb-1.5 flex flex-wrap gap-1">
                  {selectedRows.map((c) => (
                    <button
                      key={c.instance_id}
                      type="button"
                      onClick={() => toggleMember(c.instance_id, c.kind)}
                      className="flex items-center gap-1 rounded-full border border-border-outer py-0.5 pl-0.5 pr-1.5 text-10 text-text-secondary hover:bg-[var(--color-accent)]/10"
                      title={t("pm.removeMember")}
                    >
                      <MemberAvatar member={c} size={16} />
                      {c.displayName ?? c.instance_id}
                      <X size={10} className="text-text-tertiary" />
                    </button>
                  ))}
                </div>
              )}
              {agentCandidates.length === 0 && memberCandidates.length === 0 ? (
                <p className="text-11 italic text-text-tertiary">{t("pm.noMembers")}</p>
              ) : (
                <OverlayScrollbar
                  maxHeight="10rem"
                  className="space-y-1 p-1"
                  containerClassName="rounded-md border border-border-outer"
                >
                  {agentCandidates.length > 0 && (
                    <>
                      <div className="text-10 text-text-tertiary">
                        {t("pm.agentMembers")}
                      </div>
                      <ul className="space-y-0.5">
                        {agentCandidates.map(renderCandidateRow)}
                      </ul>
                    </>
                  )}
                  {memberCandidates.length > 0 && (
                    <>
                      <div className="text-10 text-text-tertiary">
                        {t("pm.userMembers")}
                      </div>
                      <ul className="space-y-0.5">
                        {memberCandidates.map(renderCandidateRow)}
                      </ul>
                    </>
                  )}
                </OverlayScrollbar>
              )}
            </div>

            {/* ── 群主 ───────────────────────────────────────────── */}
            {/* 只有解析出人类账号才谈得上转让；local 模式下 owner 恒为创建者。 */}
            {ownerOptions.length > 0 && (
              <div>
                <label htmlFor="pm-new-workflow-owner" className={labelCls}>
                  {t("pm.owner")}
                </label>
                <Dropdown
                  id="pm-new-workflow-owner"
                  value={ownerId}
                  onChange={setOwnerChoice}
                  disabled={saving}
                  options={ownerOptions}
                />
                <p className="mt-1 text-10 text-text-tertiary">
                  {t("pm.newWorkflowOwnerHint")}
                </p>
              </div>
            )}
          </div>
        </OverlayScrollbar>

        <footer className="flex shrink-0 items-center justify-end gap-2 border-t border-border-divider px-4 py-2.5">
          <button
            type="button"
            onClick={onClose}
            disabled={saving}
            className="rounded-md px-3 py-1.5 text-xs font-medium text-text-secondary hover:bg-[var(--color-accent)]/10 disabled:opacity-50 dark:hover:bg-[var(--color-accent)]/15"
          >
            {t("common.cancel")}
          </button>
          <button
            type="button"
            onClick={() => void handleCreate()}
            disabled={saving}
            className="rounded-md bg-btn-solid px-3 py-1.5 text-xs font-medium text-white hover:bg-btn-solid-hover hover:ring-2 hover:ring-inset hover:ring-[var(--color-accent)]/70 disabled:opacity-50"
          >
            {saving ? t("common.saving") : t("common.create")}
          </button>
        </footer>
      </div>
    </div>
  );
}
