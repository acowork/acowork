/**
 * DocInfoCard — 左侧树选中项的「信息」卡片（库 / 目录 / 文件统一一处）。
 *
 * 为什么要有它：点中一个文档库或目录，右侧此前什么都不变（只有文档库会改
 * 落地页），「我点的是什么、能不能改名」只能靠侧栏那一行猜。这里把三种节点
 * 的同一件事收进一张卡片：
 *   - 文档库：图标 + 名称 + 描述（都可改），所有者、条目数、更新时间
 *   - 目录  ：名称（可改）、路径、条目数、更新时间
 *   - 文件  ：名称（可改）、大小、类型、版本、更新时间
 *
 * 数据全部来自已加载的树（`treeStore.nodes`）与选中项（`selectedNode`），
 * 不发新请求 —— 只有文件大小是服务端在列举时投影出来的（`DocMeta.
 * file_size_bytes`，见 acowork-doc 的 `DocumentService::list`）。
 *
 * 可编辑性按服务端 `check_manage` 的同一规则判定（创建者或 admin），用节点
 * 自带的 `creator` 与当前账号比对：一次权限 GET 都不需要，也不会出现「输入
 * 框可点、保存必然 403」这种两面派。真正的门仍在服务端。
 */

import { useEffect, useMemo, useState } from "react";
import { Pencil } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { formatFileSize } from "../../lib/fileSize";
import { useAuthStore } from "../../stores/authStore";
import { useDocTreeStore } from "../../stores/doc/treeStore";
import { DOC_ROOT_DIR_ID } from "../../lib/doc-types";
import type { DirMeta, DocMeta, DocTreeNode } from "../../lib/doc-types";
import { useResolvedMembers } from "../pm/pmMembers";
import { StyledInput, StyledTextarea } from "../../components/common/StyledInput";
import {
  SettingsBlock,
  SettingsSection,
} from "../../components/settings/SettingsSection";
import { LibraryIconPicker } from "./LibraryIconPicker";

/** 卡片作用对象：从已加载的树里查出来的节点 + 它所在的父目录。 */
type InfoTarget =
  | { kind: "library"; dir: DirMeta; parentId: string }
  | { kind: "dir"; dir: DirMeta; parentId: string }
  | { kind: "doc"; meta: DocMeta; parentId: string };

/** 节点在已加载的树里找自己：直接子项列表是唯一的索引（不额外发请求）。 */
function resolveTarget(
  selected: { kind: "dir" | "doc"; id: string } | null,
  nodes: Record<string, DocTreeNode>,
): InfoTarget | null {
  if (!selected) return null;
  for (const [parentId, node] of Object.entries(nodes)) {
    if (selected.kind === "dir") {
      const dir = node.dirs.find((d) => d.dir_id === selected.id);
      if (dir) {
        return parentId === DOC_ROOT_DIR_ID
          ? { kind: "library", dir, parentId }
          : { kind: "dir", dir, parentId };
      }
    } else {
      const meta = node.files.find((f) => f.doc_id === selected.id);
      if (meta) return { kind: "doc", meta, parentId };
    }
  }
  return null;
}

/**
 * 目录路径：`nodes[parentId].path` 是父目录相对库根的路径（根为空串），
 * 拼上自己的名字就是这一项的地址。父目录没加载时退回 `null`（渲染占位，
 * 不猜）。
 */
function targetPath(target: InfoTarget, nodes: Record<string, DocTreeNode>): string | null {
  const name = target.kind === "doc" ? target.meta.name : target.dir.name;
  if (target.kind === "library") return name;
  const parent = nodes[target.parentId];
  if (!parent) return null;
  return parent.path ? `${parent.path}/${name}` : name;
}

export function DocInfoCard() {
  const { t } = useTranslation();
  const selected = useDocTreeStore((s) => s.selectedNode);
  const nodes = useDocTreeStore((s) => s.nodes);
  const account = useAuthStore((s) => s.account);

  const target = useMemo(
    () => resolveTarget(selected as { kind: "dir" | "doc"; id: string } | null, nodes),
    [selected, nodes],
  );

  const [editing, setEditing] = useState<null | "name" | "description">(null);
  const [draft, setDraft] = useState("");
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);

  // 换节点 = 换主题：未提交的草稿和上一条错误都不该跟过去。
  const targetKey =
    target === null
      ? null
      : target.kind === "doc"
        ? `doc:${target.meta.doc_id}`
        : `dir:${target.dir.dir_id}`;
  useEffect(() => {
    setEditing(null);
    setDraft("");
    setSaveError(null);
  }, [targetKey]);

  // 库/目录没展开时它的直接子项列表不在缓存里，条目数会显示「—」。选中即
  // 拉一次（`loadDir` 自带缓存与防重入），让卡片的数字与侧栏展开后一致。
  const loadDir = useDocTreeStore((s) => s.loadDir);
  useEffect(() => {
    if (!target || target.kind === "doc") return;
    if (nodes[target.dir.dir_id]) return;
    void loadDir(target.dir.dir_id);
  }, [target, nodes, loadDir]);

  const children = useMemo(() => {
    if (!target || target.kind === "doc") return null;
    const node = nodes[target.dir.dir_id];
    return node ? { dirs: node.dirs.length, files: node.files.length } : null;
  }, [target, nodes]);

  // 所有者显示名：库才会有 owner（= 创建者），走 PM 那套 id → 人名的解析。
  const owner = target && target.kind === "library" ? (target.dir.creator ?? null) : null;
  const ownerMembers = useMemo(
    () => (owner ? [{ instance_id: owner, kind: "user" as const, added_at: "" }] : []),
    [owner],
  );
  const resolvedOwners = useResolvedMembers(ownerMembers);
  const ownerName = owner
    ? (resolvedOwners.find((o) => o.instance_id === owner)?.displayName ?? owner)
    : null;

  const creator =
    target === null
      ? null
      : target.kind === "doc"
        ? (target.meta.creator ?? null)
        : (target.dir.creator ?? null);
  // 与服务端 `check_manage` 同一条规则：admin 或创建者本人。creator 为空
  // （人类经 REST 建的共享节点）时只有 admin 能改。
  const canManage =
    !!account && (account.role === "admin" || (!!creator && creator === account.user_id));

  if (!selected) {
    return (
      <SettingsSection title={t("doc.info.title")}>
        <SettingsBlock>
          <p className="text-[length:var(--ui-text-size)] leading-relaxed text-text-tertiary">
            {t("doc.info.pickHint")}
          </p>
        </SettingsBlock>
      </SettingsSection>
    );
  }

  if (!target) {
    // 选中了但父目录列表里找不到：要么父目录还没加载完，要么节点刚被删掉。
    // 两种都不该报错，说明状态即可。
    return (
      <SettingsSection title={t("doc.info.title")}>
        <SettingsBlock>
          <p className="text-[length:var(--ui-text-size)] leading-relaxed text-text-tertiary">
            {t("doc.info.notLoaded")}
          </p>
        </SettingsBlock>
      </SettingsSection>
    );
  }

  const name = target.kind === "doc" ? target.meta.name : target.dir.name;

  const startEdit = (field: "name" | "description") => {
    if (!canManage) return;
    setDraft(
      field === "name" ? name : target.kind === "library" ? (target.dir.description ?? "") : "",
    );
    setSaveError(null);
    setEditing(field);
  };

  const save = async () => {
    if (!editing || saving) return;
    // 锁住这一次提交的字段：失焦保存与「点另一个铅笔」会前后脚发生，完成时
    // 不能把关掉编辑态的命令套到用户刚打开的那个字段上。
    const field = editing;
    const next = draft.trim();
    if (editing === "name" && (next === "" || next === name)) {
      setEditing(null);
      return;
    }
    const store = useDocTreeStore.getState();
    setSaving(true);
    setSaveError(null);
    let ok = false;
    if (editing === "name") {
      if (target.kind === "doc") {
        ok = await store.renameDoc(target.meta.doc_id, target.parentId, target.meta.version, next);
      } else if (target.kind === "library") {
        ok = await store.updateLibrary(target.dir.dir_id, { name: next });
      } else {
        ok = await store.renameDir(target.dir.dir_id, target.parentId, next);
      }
    } else {
      // 描述只有文档库有（`DirMeta.description` 只在顶层节点上）。
      ok =
        target.kind === "library"
          ? await store.updateLibrary(target.dir.dir_id, {
              description: next === "" ? null : next,
            })
          : false;
    }
    setSaving(false);
    if (ok) {
      setEditing((cur) => (cur === field ? null : cur));
      return;
    }
    // store 把原因写在 `error`（侧栏 toast 也用它），这里就地再摆一份：
    // 面板里的失败必须贴着操作显示，而不是等用户去看侧栏。
    setSaveError(useDocTreeStore.getState().error ?? t("doc.info.saveFailed"));
  };

  const onIconChange = (icon: string | null) => {
    if (!canManage || target.kind !== "library") return;
    void useDocTreeStore.getState().updateLibrary(target.dir.dir_id, { icon });
  };

  const facts: { k: string; v: React.ReactNode }[] = [];
  if (target.kind === "library") {
    facts.push({ k: t("doc.info.owner"), v: ownerName ?? t("doc.info.shared") });
    facts.push({
      k: t("doc.info.contents"),
      v: children
        ? t("doc.info.contentsValue", { docs: children.files, dirs: children.dirs })
        : t("doc.info.notLoadedShort"),
    });
    facts.push({ k: t("doc.info.updatedAt"), v: formatTime(target.dir.updated_at) });
  } else if (target.kind === "dir") {
    facts.push({
      k: t("doc.info.path"),
      v: targetPath(target, nodes) ?? t("doc.info.notLoadedShort"),
    });
    facts.push({
      k: t("doc.info.contents"),
      v: children
        ? t("doc.info.contentsValue", { docs: children.files, dirs: children.dirs })
        : t("doc.info.notLoadedShort"),
    });
    facts.push({ k: t("doc.info.updatedAt"), v: formatTime(target.dir.updated_at) });
  } else {
    const size = formatFileSize(target.meta.file_size_bytes);
    facts.push({ k: t("doc.info.size"), v: size ?? t("doc.info.unknown") });
    facts.push({
      k: t("doc.info.type"),
      v: target.meta.ext ? target.meta.ext.toUpperCase() : t("doc.info.markdown"),
    });
    facts.push({ k: t("doc.info.version"), v: `v${target.meta.version}` });
    facts.push({ k: t("doc.info.updatedAt"), v: formatTime(target.meta.updated_at) });
  }

  const description = target.kind === "library" ? (target.dir.description ?? "") : null;

  return (
    <SettingsSection title={t("doc.info.title")}>
      <SettingsBlock>
        <div className="space-y-3">
          <div className="flex items-start gap-2">
            {target.kind === "library" ? (
              <LibraryIconPicker
                value={target.dir.icon ?? null}
                onChange={onIconChange}
                libraryId={target.dir.dir_id}
                size={40}
                disabled={!canManage}
              />
            ) : null}

            <div className="min-w-0 flex-1">
              {editing === "name" ? (
                <InlineInput
                  value={draft}
                  onChange={setDraft}
                  onSubmit={() => void save()}
                  onCancel={() => setEditing(null)}
                  label={t("doc.info.editName")}
                  busy={saving}
                />
              ) : (
                <div className="flex items-start gap-1">
                  <span
                    className="min-w-0 flex-1 break-words text-[length:var(--ui-font-size)] font-medium text-text-primary"
                    title={name}
                  >
                    {name}
                  </span>
                  {canManage && (
                    <button
                      type="button"
                      onClick={() => startEdit("name")}
                      aria-label={t("doc.info.editName")}
                      title={t("doc.info.editName")}
                      className="shrink-0 rounded p-0.5 text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-secondary"
                    >
                      <Pencil className="h-3 w-3" aria-hidden />
                    </button>
                  )}
                </div>
              )}

              {description !== null && editing !== "description" && (
                <div className="mt-1 flex items-start gap-1">
                  <span
                    className={cn(
                      "min-w-0 flex-1 break-words text-[length:var(--ui-text-chrome)] leading-4",
                      description ? "text-text-tertiary" : "text-text-tertiary/70 italic",
                    )}
                  >
                    {description || t("doc.info.noDescription")}
                  </span>
                  {canManage && (
                    <button
                      type="button"
                      onClick={() => startEdit("description")}
                      aria-label={t("doc.info.editDescription")}
                      title={t("doc.info.editDescription")}
                      className="shrink-0 rounded p-0.5 text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-secondary"
                    >
                      <Pencil className="h-3 w-3" aria-hidden />
                    </button>
                  )}
                </div>
              )}
              {editing === "description" && (
                <div className="mt-1">
                  <InlineInput
                    value={draft}
                    onChange={setDraft}
                    onSubmit={() => void save()}
                    onCancel={() => setEditing(null)}
                    label={t("doc.info.editDescription")}
                    busy={saving}
                    multiline
                  />
                </div>
              )}
            </div>
          </div>

          <dl className="space-y-1 text-[length:var(--ui-text-chrome)] leading-4">
            {facts.map((f) => (
              <div key={f.k} className="flex gap-2">
                <dt className="shrink-0 text-text-tertiary">{f.k}</dt>
                <dd className="min-w-0 flex-1 truncate text-text-secondary" title={String(f.v)}>
                  {f.v}
                </dd>
              </div>
            ))}
          </dl>

          {!canManage && (
            <p className="text-[length:var(--ui-text-chrome)] leading-4 text-text-tertiary">
              {t("doc.info.readOnly")}
            </p>
          )}
          {saveError && (
            <p role="alert" className="text-[length:var(--ui-text-chrome)] leading-4 text-danger-text">
              {saveError}
            </p>
          )}
        </div>
      </SettingsBlock>
    </SettingsSection>
  );
}

/** 就地编辑输入框：Enter 保存、Esc 取消、失焦保存（与树里的重命名行同契约）。 */
function InlineInput({
  value,
  onChange,
  onSubmit,
  onCancel,
  label,
  busy,
  multiline = false,
}: {
  value: string;
  onChange: (v: string) => void;
  onSubmit: () => void;
  onCancel: () => void;
  label: string;
  busy: boolean;
  multiline?: boolean;
}) {
  const handlers = {
    autoFocus: true as const,
    value,
    disabled: busy,
    "aria-label": label,
    onKeyDown: (e: React.KeyboardEvent) => {
      // 多行描述里 Enter 要能换行，保存走 Cmd/Ctrl+Enter。
      if (e.key === "Enter" && (!multiline || e.metaKey || e.ctrlKey)) {
        e.preventDefault();
        onSubmit();
      } else if (e.key === "Escape") {
        e.preventDefault();
        onCancel();
      }
    },
    onBlur: onSubmit,
    className: "disabled:opacity-60",
  };
  if (multiline) {
    return (
      <StyledTextarea
        rows={3}
        {...handlers}
        onChange={(e) => onChange(e.target.value)}
      />
    );
  }
  return <StyledInput {...handlers} onChange={(e) => onChange(e.target.value)} />;
}

/** RFC 3339 → 本地 `YYYY-MM-DD HH:mm`；解析失败就原样显示，不吞数据。 */
function formatTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}
