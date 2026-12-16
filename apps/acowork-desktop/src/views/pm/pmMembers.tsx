/**
 * pmMembers — 项目成员身份解析（ADR-076 §决策 11）。
 *
 * `ProjectMember.instance_id` 承载两种身份：`kind: "agent"` → agent 实例
 * UUID（ADR-073），`kind: "user"` → user_id（ADR-076）。两者只差一个字段值，
 * 显示信息来自完全不同的源：Agent 走 `agentStore`，人类走当前登录账号。
 *
 * User names come from the authenticated account directory, joined by `user_id`.
 * The directory endpoint omits the caller, so the signed-in account remains a
 * separate first-party resolution source. Local mode keeps its profile fallback.
 */

import { useEffect, useMemo } from "react";
import { useAuthStore } from "../../stores/authStore";
import { useAgentStore } from "../../stores/agentStore";
import { useUserProfileStore } from "../../stores/userProfileStore";
import { AgentAvatar } from "../../components/common/AgentAvatar";
import { UserAvatar } from "../../components/common/UserAvatar";
import type { PmProject, PmProjectMember } from "../../lib/pm-types";
import type { DirectoryUser, UserAccount } from "../../lib/types";
import { usePmUserDirectoryStore } from "../../stores/pmUserDirectoryStore";

/**
 * `authStore.account` (multi-user mode) is matched first, then the shared directory
 * resolves other enabled accounts. `userProfileStore.profile` remains the fallback
 * for local-mode sentinel actors.
 */

/**
 * 成员身份最小投影：Agent 与 User 两条路解析完都落成这一个形状，
 * 调用方不再分支。
 */
export interface ResolvedMember {
  instance_id: string;
  /** `PmProjectMember.kind`，缺省 = `agent`（兼容旧 project.json）。 */
  kind: "agent" | "user";
  /** 可展示的名字；解析不出来（Agent 已卸载 / 账号不在）时为 `null`。 */
  displayName: string | null;
  /** 自定义头像文件路径（相对路径，需经 avatar-file 端点取字节）。 */
  avatarUrl: string | null;
  /** 内置头像图标 ID（`BUILTIN_ICONS` 的 key）。 */
  builtinAvatarId: string | null;
  /** `true` = 解析不出任何名字，只有裸 UUID（Agent 已卸载等）。 */
  unresolved: boolean;
}

/** 供纯函数测试注入的 agent 形状（agentStore 的 `agents[id].meta` 子集）。 */
export interface AgentMetaLike {
  instance_id: string;
  agent_id?: string;
  display_name?: string;
  name?: string;
  avatar?: string;
  builtin_avatar?: string;
}

/** 供纯函数测试注入的账号形状。 */
export interface AccountLike {
  user_id: string;
  username: string;
  display_name: string;
  avatar?: string | null;
  builtin_avatar?: string | null;
}

type AgentMap = Record<string, { meta?: AgentMetaLike } | undefined>;

/** 解析 User 成员的纯函数 —— 从调用方已订阅的源里取，避免内部 hook。 */
function resolveUserMemberPure(
  member: PmProjectMember,
  self: AccountLike | null,
  localProfile: { displayName: string; backendAvatarUrl?: string | null; backendBuiltinAvatarId?: string | null } | null,
  directory: ReadonlyArray<DirectoryUser>,
): { displayName: string | null; avatarUrl: string | null; builtinAvatarId: string | null; unresolved: boolean } {
  if (self && self.user_id === member.instance_id) {
    return {
      displayName: self.display_name || self.username,
      avatarUrl: self.avatar ?? null,
      builtinAvatarId: self.builtin_avatar ?? null,
      unresolved: false,
    };
  }
  const user = directory.find((candidate) => candidate.user_id === member.instance_id);
  if (user) {
    return {
      displayName: user.display_name || user.username,
      avatarUrl: user.avatar ?? null,
      builtinAvatarId: user.builtin_avatar ?? null,
      unresolved: false,
    };
  }
  // Local mode uses stable sentinel actors and has no account directory.
  if (member.instance_id === "human" || member.instance_id === "unknown") {
    if (!localProfile) return { displayName: null, avatarUrl: null, builtinAvatarId: null, unresolved: true };
    return {
      displayName: localProfile.displayName || null,
      avatarUrl: localProfile.backendAvatarUrl ?? null,
      builtinAvatarId: localProfile.backendBuiltinAvatarId ?? null,
      unresolved: false,
    };
  }
  return { displayName: null, avatarUrl: null, builtinAvatarId: null, unresolved: true };
}

/**
 * 解析单个成员。
 *
 * - `kind: "user"` → 多用户走账号精确匹配；本地走 userProfileStore；
 *   都对不上（跨用户 ID）→ unresolved（见文件头 ponytail 注释）。
 * - `agent` → `agents[instance_id].meta`，与 ADR-073 的 agent 路径完全一致。
 */
export function resolveMember(
  member: PmProjectMember,
  agents: AgentMap,
  self: AccountLike | null,
  localProfile?: { displayName: string; backendAvatarUrl?: string | null; backendBuiltinAvatarId?: string | null } | null,
  directory: ReadonlyArray<DirectoryUser> = [],
): ResolvedMember {
  const base = {
    instance_id: member.instance_id,
    kind: member.kind ?? "agent",
    avatarUrl: null,
    builtinAvatarId: null,
  };
  if (member.kind === "user") {
    const u = resolveUserMemberPure(member, self, localProfile ?? null, directory);
    return { ...base, displayName: u.displayName, avatarUrl: u.avatarUrl, builtinAvatarId: u.builtinAvatarId, unresolved: u.unresolved };
  }
  const meta = agents[member.instance_id]?.meta;
  if (!meta) return { ...base, displayName: null, unresolved: true };
  return {
    ...base,
    displayName: meta.display_name || meta.name || meta.agent_id || null,
    avatarUrl: meta.avatar ?? null,
    builtinAvatarId: meta.builtin_avatar ?? null,
    unresolved: false,
  };
}

/** 解析整份成员列表。 */
export function resolveMembers(
  members: ReadonlyArray<PmProjectMember>,
  agents: AgentMap,
  self: AccountLike | null,
  localProfile?: { displayName: string; backendAvatarUrl?: string | null; backendBuiltinAvatarId?: string | null } | null,
  directory: ReadonlyArray<DirectoryUser> = [],
): ResolvedMember[] {
  return members.map((m) => resolveMember(m, agents, self, localProfile, directory));
}

/**
 * 成员身份 → 指派下拉选项。值 = `instance_id`，与 `task.assignee` 同一
 * 身份体系；label = 解析出的名字。无法解析的成员**仍然列出**（label = 裸
 * UUID）——否则一个已卸载的 Agent 成员会静默消失，看板上打开它名下未完成
 * 的任务时反而发现无法保持原指派。
 */
export function memberOptions(
  members: ReadonlyArray<PmProjectMember>,
  agents: AgentMap,
  self: AccountLike | null,
  localProfile?: { displayName: string; backendAvatarUrl?: string | null; backendBuiltinAvatarId?: string | null } | null,
  directory: ReadonlyArray<DirectoryUser> = [],
): Array<{ value: string; label: string }> {
  return resolveMembers(members, agents, self, localProfile, directory).map((m) => ({
    value: m.instance_id,
    label: m.displayName ?? m.instance_id,
  }));
}

/**
 * 审批人下拉选项：只列**人类**成员。
 *
 * 验收是一道人工闸（ADR-125 D6）。agent 成员出现在这里只会让人选到一个
 * 服务端必然拒绝的值（`reviewer_not_human`）—— 过滤是给人省一次报错，
 * 不是授权：真正的闸在 store 写路径，REST 与 MCP 共用。
 *
 * 「默认（跟随项目 owner）」不是这里的选项，它是**空值**：默认值不物化，
 * 转让后要自动跟着走（见 `crate::reviewer`）。
 */
export function reviewerOptions(
  members: ReadonlyArray<PmProjectMember>,
  agents: AgentMap,
  self: AccountLike | null,
  localProfile?: { displayName: string; backendAvatarUrl?: string | null; backendBuiltinAvatarId?: string | null } | null,
  directory: ReadonlyArray<DirectoryUser> = [],
): Array<{ value: string; label: string }> {
  return resolveMembers(members, agents, self, localProfile, directory)
    .filter((m) => m.kind === "user")
    .map((m) => ({ value: m.instance_id, label: m.displayName ?? m.instance_id }));
}

/**
 * 成员头像：Agent 与人类走不同组件（字节分别来自 agent avatar-file 与
 * user avatar-file 端点），解析不出名字时退回问号占位。
 *
 * 头像栈（ProjectHeader）刻意**不**过滤未解析成员 —— 过滤会让画出来的
 * 头像数和旁边的成员计数对不上；这里渲染问号，计数就对齐了。
 */
export function MemberAvatar({
  member,
  size,
  className,
}: {
  member: ResolvedMember;
  size: number;
  className?: string;
}) {
  if (member.unresolved) {
    return (
      <div
        className={`flex shrink-0 items-center justify-center rounded-full bg-surface-hover text-10 text-text-tertiary ${className ?? ""}`}
        style={{ width: size, height: size }}
      >
        ?
      </div>
    );
  }
  return member.kind === "user" ? (
    <UserAvatar
      displayName={member.displayName ?? undefined}
      avatarUrl={member.avatarUrl}
      builtinAvatarId={member.builtinAvatarId}
      size={size}
      className={className}
    />
  ) : (
    <AgentAvatar
      agentId={member.instance_id}
      displayName={member.displayName ?? undefined}
      avatarUrl={member.avatarUrl}
      builtinAvatarId={member.builtinAvatarId}
      size={size}
      className={className}
    />
  );
}

/**
 * 可邀请候选全集 —— 与 `ResolvedMember` 同一投影，只是来源是「全量」而不是
 * 「已在册」。两个宿主共用这一份数据来源与显示解析：
 * - `MemberManagerSection` 的邀请列表（自己过滤掉已在册的 ∪ owner）
 * - `ProjectCreateDialog` 的成员多选与群主下拉
 *
 * Agent 候选来自 agentStore，人类候选来自登录账号 + 账号目录 —— 目录端点
 * **排除调用者**，所以自己单独补进来；local 模式没有目录，人类候选为空。
 * 挂载时顺带拉起两个数据源：候选列表不能依赖「当前成员非空」才去加载。
 *
 * 「排除谁」刻意留给调用方 —— 那是每个表面自己的规则（成员管理排除在册
 * 成员，新建对话框排除创建者，群主下拉谁都不排除），不是候选的来源规则。
 */
export function useInviteCandidates(): {
  agents: ResolvedMember[];
  humans: ResolvedMember[];
} {
  const agents = useAgentStore((s) => s.agents);
  const fetchAgents = useAgentStore((s) => s.fetchAgents);
  const self = useSelfAccount();
  const directoryUsers = usePmDirectoryUsers();

  useEffect(() => {
    if (Object.keys(agents).length === 0) void fetchAgents();
  }, [agents, fetchAgents]);

  return useMemo(() => {
    const byName = (a: ResolvedMember, b: ResolvedMember) =>
      (a.displayName ?? "").localeCompare(b.displayName ?? "");
    const agentRows: ResolvedMember[] = Object.values(agents).map((a) => ({
      instance_id: a.meta.instance_id,
      kind: "agent" as const,
      displayName: a.meta.name || a.meta.agent_id || null,
      avatarUrl: a.meta.avatar ?? null,
      builtinAvatarId: a.meta.builtin_avatar ?? null,
      unresolved: false,
    }));

    const humanRows: ResolvedMember[] = [];
    if (self) {
      humanRows.push({
        instance_id: self.user_id,
        kind: "user",
        displayName: self.display_name || self.username,
        avatarUrl: self.avatar ?? null,
        builtinAvatarId: self.builtin_avatar ?? null,
        unresolved: false,
      });
    }
    for (const u of directoryUsers) {
      if (humanRows.some((r) => r.instance_id === u.user_id)) continue;
      humanRows.push({
        instance_id: u.user_id,
        kind: "user",
        displayName: u.display_name || u.username,
        avatarUrl: u.avatar ?? null,
        builtinAvatarId: u.builtin_avatar ?? null,
        unresolved: false,
      });
    }
    return { agents: agentRows.sort(byName), humans: humanRows.sort(byName) };
  }, [agents, self, directoryUsers]);
}

/**
 * 任务上的 actor id → 显示名。
 *
 * `task.assignee` / `task.created_by` 是裸字符串，没有 `kind` 可判（REST
 * 契约里 assignee 只有值域没有身份类型），所以按域试查：先 agentStore，再
 * 登录账号，都没有就退回裸 id —— 也就是修复前的行为。
 *
 * ponytail: agent instance_id 与 user_id 都是 UUID v4，理论可碰撞，撞上时
 * agentStore 优先（agent 显示优先于人类）。要让 actor 侧也无歧义，得让
 * REST 在 task 上也透出 `kind`（跟成员一样）——那是契约变更，等真有需求
 * （跨用户项目 / 给他人指派）再说。
 */
export function resolveActorLabel(
  agents: AgentMap,
  self: AccountLike | null,
  id: string | null,
): string | null {
  if (!id) return null;
  const meta = agents[id]?.meta;
  if (meta) return meta.display_name || meta.name || meta.agent_id || id;
  if (self && self.user_id === id) return self.display_name || self.username;
  return id;
}

/**
 * `resolveActorLabel` 的 hook 版（订阅 agentStore + 登录账号 + user directory）。
 * 不同用户的 task actor id 也使用同一份目录数据源解析。
 */
export function useActorLabel(id: string | null): string | null {
  const agents = useAgentStore((s) => s.agents);
  const self = useSelfAccount();
  const directory = usePmDirectoryUsers();
  return useMemo(() => {
    const localLabel = resolveActorLabel(agents, self, id);
    if (!id || localLabel !== id) return localLabel;
    const user = directory.find((candidate) => candidate.user_id === id);
    return user ? user.display_name || user.username : localLabel;
  }, [agents, self, directory, id]);
}

/**
 * 当前登录账号 —— React 订阅（`UserAccount | null`；local 模式恒 null）。
 *
 * 账号是异步解析的（`authStore.init()` 里的 `fetchMe`），首次渲染可能还是
 * null；订阅 store 让账号到位后自动重渲染，不用每个调用方自己轮询。
 */
export function useSelfAccount(): UserAccount | null {
  return useAuthStore((s) => s.account);
}

export function usePmDirectoryUsers(): ReadonlyArray<DirectoryUser> {
  const self = useSelfAccount();
  const accessToken = useAuthStore((s) => s.accessToken);
  const status = useAuthStore((s) => s.status);
  const ownerUserId = usePmUserDirectoryStore((s) => s.ownerUserId);
  const storedUsers = usePmUserDirectoryStore((s) => s.users);
  const loadDirectory = usePmUserDirectoryStore((s) => s.loadDirectory);
  const resetDirectory = usePmUserDirectoryStore((s) => s.reset);

  useEffect(() => {
    if (status === "logged_in" && self && accessToken) {
      void loadDirectory(self.user_id, accessToken);
    } else {
      resetDirectory();
    }
  }, [status, self?.user_id, accessToken, loadDirectory, resetDirectory]);

  // Never briefly expose another account's cached directory after an account switch.
  return ownerUserId === self?.user_id ? storedUsers : [];
}

/**
 * A chat session's `participants` in the member shape `useResolvedMembers`
 * takes. `identity === "human"` → the account directory; anything else
 * (including legacy untyped rows, which default to the agent side) → the
 * agent store. Three surfaces draw a session's faces (the group avatar grid,
 * the chat header capsule, the sidebar's DM circle) and all three need this
 * mapping — a second copy is how one of them ends up resolving humans as
 * agents.
 */
export function sessionMembers(
  participants: ReadonlyArray<{ id: string; identity?: string }> | undefined,
): PmProjectMember[] {
  return (participants ?? []).map((p) => ({
    instance_id: p.id,
    kind: p.identity === "human" ? "user" : "agent",
    added_at: "",
  }));
}

/**
 * 成员解析 hook：成员列表 + agentStore + 登录账号 + user directory + 本地 profile。
 */
export function useResolvedMembers(
  members: ReadonlyArray<PmProjectMember> | undefined,
): ResolvedMember[] {
  const agents = useAgentStore((s) => s.agents);
  const self = useSelfAccount();
  const localProfile = useUserProfileStore((s) => s.profile);
  const directory = usePmDirectoryUsers();
  return useMemo(
    () => resolveMembers(members ?? [], agents, self, localProfile, directory),
    [members, agents, self, localProfile, directory],
  );
}

/**
 * The project's owner id — `owner_id ?? created_by`, the backend's
 * `Project::owner()`. A transferred ownership is reflected here too
 * (`created_by` stays the immutable creator). Empty string for a missing
 * project, so callers can compare against an id without a null check.
 */
export function projectOwnerId(
  project: Pick<PmProject, "created_by" | "owner_id"> | null | undefined,
): string {
  if (!project) return "";
  return project.owner_id ?? project.created_by;
}

/**
 * Who may govern a resource: its owner, or a platform admin (ADR-098).
 *
 * `ownerId` is the resource's owner from whichever side owns that relation —
 * the `user_group` founder on the chat session row, the project's
 * `owner_id ?? created_by` for a project channel. It mirrors the backend gates
 * (`chat_sessions::can_govern_group`, PM's `require_governance`), so a surface
 * never offers an affordance the server would refuse with a 403.
 *
 * ADR-114: the account system is always present, so there is no
 * "single anonymous human governs everything" exemption. An unresolved
 * account simply does not govern — the backend gates on a real actor.
 */
export function canGovern(
  ownerId: string | null | undefined,
  self: UserAccount | null,
): boolean {
  if (!self) return false;
  return self.role === "admin" || (!!ownerId && ownerId === self.user_id);
}

/**
 * Ownership shape shared by projects and workflows (`owner_id ?? created_by`).
 * Same fields the backend's `require_governance` reads on either container.
 */
export type PmGovernable = Pick<PmProject, "created_by" | "owner_id">;

/** `canGovern` for a PM project / workflow (and the project channel a project owns). */
export function canGovernContainer(
  container: PmGovernable | null | undefined,
  self: UserAccount | null,
): boolean {
  return canGovern(projectOwnerId(container), self);
}

/** `canGovernContainer` alias for the project face. */
export function canGovernProject(
  project: PmGovernable | null | undefined,
  self: UserAccount | null,
): boolean {
  return canGovernContainer(project, self);
}

/** `canGovernContainer` alias for the workflow face. */
export function canGovernWorkflow(
  workflow: PmGovernable | null | undefined,
  self: UserAccount | null,
): boolean {
  return canGovernContainer(workflow, self);
}

/**
 * The group's full member set for display — the project owner PLUS the
 * recorded members, deduplicated. This mirrors the backend's participant
 * convergence (`acowork-pm` `group_participants`): a `project_group` chat's
 * members are the owner and whoever the store recorded, so the chat header
 * counts the owner. A REST-created project keeps the owner out of `members`
 * (only the MCP face seeds the creator there), so listing `project.members`
 * alone undercounts the group by one against the header. Folding the owner in
 * keeps every surface — chat header, members panel, manager dialog — in
 * agreement on who is in the group.
 *
 * The owner is a permanent member: it is shown for context but is not
 * removable through the manager dialog (see `MemberManagerDialog`). Shared
 * here so the panel and the dialog read from one definition.
 *
 * The resolved owner id is `owner_id ?? created_by` — the backend's
 * `Project::owner()` — so a transferred ownership is reflected here too
 * (`created_by` stays the immutable creator). This mirrors the backend
 * `group_participants`, which folds `owner()` (not `created_by`) in.
 */
/** Member roster container — project or workflow (same member shape). */
export type PmMemberContainer = PmGovernable &
  Pick<PmProject, "created_at" | "members"> & { id: string };

/**
 * 多个容器的成员并集（按 `instance_id` 去重，先出现的先留）。
 *
 * 用途：「我的待办」是跨容器视图 —— 一张卡可能属于 A 项目、下一张属于 B
 * 项目，列表视图要用**一份**名单解析负责人头像，所以名单也得是并集。
 * 不能只取当前选中的容器：那样一半的负责人会掉回裸 id。
 */
export function unionMembers(
  containers: ReadonlyArray<PmMemberContainer | null | undefined>,
): PmProjectMember[] {
  const seen = new Set<string>();
  const out: PmProjectMember[] = [];
  for (const container of containers) {
    for (const member of withOwner(container)) {
      if (seen.has(member.instance_id)) continue;
      seen.add(member.instance_id);
      out.push(member);
    }
  }
  return out;
}

export function withOwner(
  container: PmMemberContainer | null | undefined,
): PmProjectMember[] {
  if (!container) return [];
  const ownerId = projectOwnerId(container);
  if (container.members.some((m) => m.instance_id === ownerId)) {
    return container.members;
  }
  return [
    { instance_id: ownerId, kind: "user", added_at: container.created_at },
    ...container.members,
  ];
}
