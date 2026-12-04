/**
 * DocPermissionsCard — 文档库节点（目录/文档）的权限编辑卡片（设计 §9）。
 *
 * 作用对象 = 左侧树最后选中的节点（`treeStore.selectedNode`）。数据走
 * doc 服务 `GET/PUT /api/permissions/{kind}/{id}`（Gateway 注入可信
 * `x-actor` / `x-auth-role`）。
 *
 * 权限模型（与服务端 acl.rs 对齐）：
 * - 显式 ACL 三态：null=继承父目录链（全链无=公开）；[]=私有（仅创建者
 *   与 admin）；非空=指定名单（`edit` 隐含 `view`）。名单主体有两种身份：
 *   账号（`u-…`）与 agent 实例 UUID（ADR-073，MCP 面 `actor` 的取值），
 *   服务端按不透明字符串比对，所以同一份 ACL 可以混排。
 * - manage 门：仅节点创建者或 admin 可修改；其他人只读（服务端 403
 *   required=manage 兜底，前端用 GET 返回的 can_manage 预判）。
 * - 文档库（根下一级目录）额外露出 Owner 下拉，与 `DocLibraryDialog`
 *   同款；转让走 `PATCH /api/doc/libraries/:id`，与 ACL PUT 分端点，
 *   共用底部 Save（任一脏即可点）。
 *
 * 仅在已登录且选中节点时挂载（ADR-114：账号体系常开）。
 */

import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { getGatewayUrl } from "../../lib/config";
import { fetchAccounts, fetchDirectory } from "../../lib/auth-api";
import type { DirectoryUser } from "../../lib/types";
import { useAuthStore } from "../../stores/authStore";
import { useDocTreeStore } from "../../stores/doc/treeStore";
import * as docApi from "../../lib/doc-api";
import type { PermissionKind } from "../../lib/doc-api";
import type { Ace, AclRole, PermissionsView } from "../../lib/doc-types";
import { DOC_ROOT_DIR_ID } from "../../lib/doc-types";
import { ErrorBox } from "../../components/common/ErrorBox";
import { Dropdown } from "../../components/common/Dropdown";
import { showToast } from "../../components/common/ToastProvider";
import { listRowHover } from "../../lib/ui-styles";
import { useInviteCandidates } from "../pm/pmMembers";

/** ACL 编辑器的三态草稿（与服务端 acl.set 的 None / [] / 名单对应） */
type AclMode = "inherit" | "private" | "custom";

interface DocPermissionsCardProps {
  kind: PermissionKind;
  id: string;
  name: string;
}

export function DocPermissionsCard({ kind, id, name }: DocPermissionsCardProps) {
  const { t } = useTranslation();
  const self = useAuthStore((s) => s.account);
  const isAdmin = self?.role === "admin";
  const nodes = useDocTreeStore((s) => s.nodes);
  // 候选主体两类（同一份 `useInviteCandidates` 投影）：`humans` 供库级
  // Owner 转让（owner 只能是账号），`agents` 是 ACL 可授权的 agent 实例
  // ——一份 ACL 里两者可以混排，principal 都是身份 id。
  const { humans, agents: agentMembers } = useInviteCandidates();
  const agentIds = useMemo(
    () => new Set(agentMembers.map((a) => a.instance_id)),
    [agentMembers],
  );

  // 文档库 = 根下一级目录；嵌套文件夹 / 文档没有库级 owner 转让 API。
  const isLibrary = useMemo(() => {
    if (kind !== "dir") return false;
    for (const [parentId, node] of Object.entries(nodes)) {
      if (node.dirs.some((d) => d.dir_id === id)) {
        return parentId === DOC_ROOT_DIR_ID;
      }
    }
    return false;
  }, [kind, id, nodes]);

  const [perms, setPerms] = useState<PermissionsView | null>(null);
  const [users, setUsers] = useState<DirectoryUser[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  // 草稿：模式 + principal→role 映射（Save 一次性提交，与 ADR-087
  // PermissionDialog 同一交互契约）。
  const [mode, setMode] = useState<AclMode>("inherit");
  const [roles, setRoles] = useState<Record<string, AclRole>>({});

  // 库级 Owner：与 DocLibraryDialog 同款 — creator 缺失的老库不能回落到
  // 自己，否则每次保存都会撞 manage 门。只在用户真的动过下拉时才发 owner。
  const [ownerChoice, setOwnerChoice] = useState<string | null>(null);
  const [ownerTouched, setOwnerTouched] = useState(false);

  const load = useCallback(async () => {
    setLoading(true);
    setLoadError(null);
    try {
      const p = await docApi.getPermissions(kind, id);
      setPerms(p);
      setMode(p.explicit === null ? "inherit" : p.explicit.length === 0 ? "private" : "custom");
      setRoles(
        Object.fromEntries((p.explicit ?? []).map((ace) => [ace.principal, ace.role])),
      );
      setOwnerChoice(p.creator ?? null);
      setOwnerTouched(false);
    } catch (e) {
      setPerms(null);
      setLoadError(e instanceof Error ? e.message : String(e));
      return;
    } finally {
      setLoading(false);
    }
    // 授权对象候选名单（best-effort，模式与 ADR-087 PermissionDialog 一致）：
    // admin 走全量 `/api/users`（含停用账号，名单里可能出现），普通用户走
    // `/api/users/directory` 联系人目录；目录按设计排除调用者自己，把
    // `me` 幂等补上，名单里的自己才不会显示成裸 UUID。
    const token = useAuthStore.getState().accessToken;
    if (!token) {
      setUsers([]);
      return;
    }
    try {
      const rows = isAdmin
        ? (await fetchAccounts(getGatewayUrl(), token)).map((a) => ({
            user_id: a.user_id,
            username: a.username,
            display_name: a.display_name,
            avatar: a.avatar ?? null,
            builtin_avatar: a.builtin_avatar ?? null,
          }))
        : await fetchDirectory(getGatewayUrl(), token);
      const me = useAuthStore.getState().account;
      if (me && !rows.some((u) => u.user_id === me.user_id)) {
        rows.push({
          user_id: me.user_id,
          username: me.username,
          display_name: me.display_name,
          avatar: me.avatar ?? null,
          builtin_avatar: me.builtin_avatar ?? null,
        });
      }
      setUsers(rows);
    } catch {
      setUsers([]);
    }
  }, [kind, id, isAdmin]);

  useEffect(() => {
    void load();
  }, [load]);

  const nameOf = useCallback(
    (principal: string): string => {
      if (self && self.user_id === principal) return self.display_name || self.username;
      // agent 实例只出现在 agentStore 里，账号目录查不到它 —— 顺序反了
      // 就退化成裸 UUID（MCP 建出来的文档 creator 常常就是一个 agent）。
      const a = agentMembers.find((m) => m.instance_id === principal);
      if (a) return a.displayName ?? principal;
      const u = users.find((c) => c.user_id === principal);
      return u ? u.display_name || u.username : principal;
    },
    [self, users, agentMembers],
  );

  // 名单 = 目录用户 ∪ 可见 agent 实例 ∪ ACL 里已存在的 principal（孤儿保留
  // 显示 id，编辑中被删的用户/被卸载的 agent 不能静默消失，同
  // PermissionDialog 的 orphanGuests）。
  const listed = useMemo(() => {
    const ids = new Set<string>(users.map((u) => u.user_id));
    for (const a of agentMembers) ids.add(a.instance_id);
    for (const p of Object.keys(roles)) ids.add(p);
    if (perms?.creator) ids.add(perms.creator);
    return Array.from(ids);
  }, [users, agentMembers, roles, perms?.creator]);

  // Custom 草稿永远带上节点 creator（edit）：UI 上 creator 是灰勾不可撤，
  // 保存时也必须写进 ACL。否则名单里只勾了别人时，继承该 ACL、又没有
  // creator 戳记的老子树会对库 owner 自己隐藏（服务端另有
  // acl_source_creator 兜底，前端仍把 owner 写进名单，生效摘要才诚实）。
  const draftAces: Ace[] = useMemo(() => {
    if (mode !== "custom") return [];
    const byPrincipal = new Map(
      Object.entries(roles)
        .filter(([principal]) => principal.trim() !== "")
        .map(([principal, role]) => [principal, role] as const),
    );
    if (perms?.creator) {
      byPrincipal.set(perms.creator, byPrincipal.get(perms.creator) ?? "edit");
    }
    return Array.from(byPrincipal, ([principal, role]) => ({ principal, role }));
  }, [mode, roles, perms?.creator]);

  const dirty = useMemo(() => {
    if (!perms) return false;
    const wantMode: AclMode =
      perms.explicit === null ? "inherit" : perms.explicit.length === 0 ? "private" : "custom";
    if (wantMode !== mode) return true;
    if (mode !== "custom") return false;
    const base = perms.explicit ?? [];
    const draft = draftAces;
    if (base.length !== draft.length) return true;
    if (base.some((ace) => draft.find((d) => d.principal === ace.principal)?.role !== ace.role)) {
      return true;
    }
    // 老 Custom 名单漏了 creator：一打开就脏，引导点 Save 把 owner 补进去。
    return !!perms.creator && !base.some((ace) => ace.principal === perms.creator);
  }, [perms, mode, draftAces]);

  // 编辑态「未设置」是真空值：老库 creator 缺失时不能回落到自己。
  const ownerId = ownerChoice ?? "";
  const ownerPlaceholder = useMemo(
    () => ({
      value: "",
      label: t("doc.library.ownerUnset"),
      selectable: false,
    }),
    [t],
  );
  const ownerOptions = useMemo(
    () =>
      humans.map((c) => ({
        value: c.instance_id,
        label: c.displayName ?? c.instance_id,
      })),
    [humans],
  );
  const ownerDirty =
    isLibrary &&
    ownerTouched &&
    !!ownerId &&
    ownerId !== (perms?.creator ?? null);

  const canManage = perms?.can_manage === true;
  const canSave = dirty || ownerDirty;

  const handleSave = useCallback(async () => {
    if (!perms || !canSave || saving) return;
    setSaving(true);
    setSaveError(null);
    try {
      // Owner 转让与 ACL 分端点；先转让再写 ACL，失败时停住不继续。
      if (ownerDirty) {
        const ok = await useDocTreeStore.getState().updateLibrary(id, { owner: ownerId });
        if (!ok) {
          setSaveError(t("doc.library.saveFailed"));
          return;
        }
      }
      if (dirty) {
        const acl: Ace[] | null =
          mode === "inherit" ? null : mode === "private" ? [] : draftAces;
        await docApi.setPermissions(kind, id, acl);
      }
      showToast({ type: "success", message: t("doc.permissions.saved") });
      // 树里的 creator/acl 徽章缓存要跟着新状态走
      void useDocTreeStore.getState().refreshVisible();
      await load();
    } catch (e) {
      // DocApiError.message 已是本地化拒绝文案（ADR-087 D5.3）
      setSaveError(e instanceof Error ? e.message : String(e));
    } finally {
      setSaving(false);
    }
  }, [
    perms,
    canSave,
    saving,
    ownerDirty,
    ownerId,
    dirty,
    mode,
    draftAces,
    kind,
    id,
    load,
    t,
  ]);

  const selectMode = (m: AclMode) => {
    setMode(m);
    // 切到 Custom 时把 creator 锁进草稿（edit），避免名单空着只勾客人。
    if (m === "custom" && perms?.creator) {
      setRoles((prev) =>
        prev[perms.creator!] ? prev : { ...prev, [perms.creator!]: "edit" },
      );
    }
  };

  const togglePrincipal = (principal: string) => {
    // Creator / owner 不可从 Custom 名单拿掉（与灰勾禁用一致）。
    if (perms?.creator === principal) return;
    setRoles((prev) => {
      const next = { ...prev };
      if (next[principal]) delete next[principal];
      else next[principal] = "view";
      return next;
    });
  };

  const setRole = (principal: string, role: AclRole) => {
    setRoles((prev) => ({ ...prev, [principal]: role }));
  };

  // 生效态一句话摘要（继承模式下说明实际来源）
  let effectiveSummary: string;
  if (!perms) {
    effectiveSummary = "";
  } else if (perms.effective === null) {
    effectiveSummary = t("doc.permissions.effectivePublic");
  } else if (perms.explicit === null) {
    effectiveSummary = t("doc.permissions.effectiveFromParent", {
      count: perms.effective.length,
    });
  } else if (perms.effective.length === 0) {
    effectiveSummary = t("doc.permissions.privateEffective");
  } else {
    effectiveSummary = t("doc.permissions.effectiveNamed", {
      names: perms.effective.map((ace) => `${nameOf(ace.principal)}（${t(`doc.permissions.role_${ace.role}`)}）`).join("、"),
    });
  }

  return (
    <div className="text-xs">
      {loading && !perms && (
        <div className="flex items-center justify-center py-6">
          <div className="h-4 w-4 animate-spin rounded-full border-2 border-border-strong border-t-zinc-600 dark:border-t-zinc-300" />
        </div>
      )}

      {loadError && (
        <ErrorBox message={`${t("doc.permissions.loadFailed")}: ${loadError}`} onClose={() => setLoadError(null)} />
      )}

      {perms && !loading && (
        <div className="space-y-3">
          {/* 节点 + 创建者 + 当前生效态 */}
          <div className="space-y-1">
            <div className="flex items-center justify-between gap-2">
              <span className="truncate font-medium text-text" title={name}>
                {name}
              </span>
              <span className="shrink-0 text-10 text-text-tertiary">
                {t(`doc.permissions.kind_${kind}`)}
              </span>
            </div>
            <div className="text-10 text-text-tertiary">
              {t("doc.permissions.creator")}: {nameOf(perms.creator ?? "") || "—"}
            </div>
            <div className="text-10 text-text-tertiary">{effectiveSummary}</div>
          </div>

          {/* 库级 Owner — 与 DocLibraryDialog 同款下拉；仅根下一级目录。 */}
          {isLibrary && ownerOptions.length > 0 && (
            <div>
              <label htmlFor="doc-permissions-owner" className="mb-1 block text-10 font-medium text-text-secondary">
                {t("doc.library.owner")}
              </label>
              <Dropdown
                id="doc-permissions-owner"
                value={ownerId}
                disabled={!canManage || saving}
                options={ownerOptions}
                placeholder={ownerPlaceholder}
                onChange={(v) => {
                  setOwnerChoice(v);
                  setOwnerTouched(true);
                }}
              />
              <p className="mt-1 text-10 text-text-tertiary">
                {t("doc.library.ownerHint")}
              </p>
            </div>
          )}

          {/* 三态选择；不可管理时只呈现当前值 */}
          <div className="flex gap-1" role="radiogroup" aria-label={t("doc.permissions.title")}>
            {(["inherit", "private", "custom"] as const).map((m) => (
              <button
                key={m}
                type="button"
                role="radio"
                aria-checked={mode === m}
                disabled={!canManage}
                onClick={() => selectMode(m)}
                className={cn(
                  "flex-1 rounded-md px-2 py-1 text-11 font-medium transition-colors",
                  mode === m
                    ? "bg-accent-strong text-white"
                    : "bg-surface text-text-secondary hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15",
                  !canManage && "cursor-not-allowed opacity-60 hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15",
                )}
              >
                {t(`doc.permissions.mode_${m}`)}
              </button>
            ))}
          </div>

          {mode === "custom" && (
            <div className="dialog-radius rounded-md border border-border-divider">
              {listed.length === 0 ? (
                <div className="px-3 py-2 text-text-tertiary">{t("doc.permissions.noUsers")}</div>
              ) : (
                <div className="max-h-44 overflow-y-auto px-2 py-1.5">
                  {listed.map((principal) => {
                    const isSelf = self?.user_id === principal;
                    const isCreator = perms.creator === principal;
                    // Creator 在 Custom 下永远视为已授权（灰勾），role 默认 edit。
                    const granted = isCreator || !!roles[principal];
                    const role: AclRole = isCreator
                      ? (roles[principal] ?? "edit")
                      : roles[principal] ?? "view";
                    return (
                      <div
                        key={principal}
                        className={cn(
                          "flex items-center gap-2 rounded px-1.5 py-1",
                          canManage && !isCreator ? listRowHover : "opacity-60",
                        )}
                      >
                        <input
                          type="checkbox"
                          className="accent-[var(--color-accent)]"
                          checked={granted}
                          disabled={!canManage || isCreator}
                          onChange={() => togglePrincipal(principal)}
                          aria-label={nameOf(principal)}
                        />
                        <span className="min-w-0 truncate" title={nameOf(principal)}>
                          {nameOf(principal)}
                        </span>
                        {agentIds.has(principal) && (
                          <span className="shrink-0 text-10 text-text-tertiary">
                            {t("doc.permissions.agentTag")}
                          </span>
                        )}
                        {isSelf && (
                          <span className="shrink-0 text-10 text-text-tertiary">{t("common.me")}</span>
                        )}
                        {isCreator && (
                          <span className="shrink-0 text-10 text-text-tertiary">
                            {t("doc.permissions.creatorTag")}
                          </span>
                        )}
                        {granted && mode === "custom" && canManage && !isCreator && (
                          <span className="ml-auto flex shrink-0 gap-0.5">
                            {(["view", "edit"] as const).map((r) => (
                              <button
                                key={r}
                                type="button"
                                onClick={() => setRole(principal, r)}
                                className={cn(
                                  "rounded px-1.5 py-0.5 text-10 font-medium",
                                  role === r
                                    ? "bg-accent-strong text-white"
                                    : "bg-surface text-text-secondary hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15",
                                )}
                              >
                                {t(`doc.permissions.role_${r}`)}
                              </button>
                            ))}
                          </span>
                        )}
                        {isCreator && granted && (
                          <span className="ml-auto shrink-0 rounded px-1.5 py-0.5 text-10 font-medium bg-accent-strong text-white">
                            {t("doc.permissions.role_edit")}
                          </span>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          )}

          {!canManage ? (
            <div className="dialog-radius rounded-md border border-border-divider bg-nav-item-hover px-3 py-2 text-10 text-text-tertiary">
              {t("doc.permissions.readOnlyHint")}
            </div>
          ) : (
            <button
              type="button"
              disabled={!canSave || saving}
              onClick={() => void handleSave()}
              className="w-full rounded-md bg-accent-strong px-3 py-1.5 text-xs font-medium text-white transition-opacity hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-50"
            >
              {saving ? t("doc.permissions.saving") : t("doc.permissions.save")}
            </button>
          )}

          {saveError && (
            <ErrorBox message={`${t("doc.permissions.saveFailed")}: ${saveError}`} onClose={() => setSaveError(null)} />
          )}
        </div>
      )}
    </div>
  );
}
