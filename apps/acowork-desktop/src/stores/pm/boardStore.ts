/**
 * usePmBoardStore — 看板任务数据 + 乐观更新。
 *
 * ⚠️ Selector 契约（强制）：
 * 任何 `usePmBoardStore((s) => ...)` 的 selector **必须返回稳定引用**
 * （store 字段或函数引用）。禁止在 selector 里 `new Map / new Set / filter / map`
 * 等创建新对象 —— zustand v5 + React 18 的 `useSyncExternalStore` 用
 * `Object.is` 比较 snapshot，新引用会触发 "getSnapshot should be cached"
 * 警告 + 无限重渲染 + "Maximum update depth exceeded"（KanbanBoard 曾踩过）。
 * 如需派生数据，请改成 `usePmBoardStore((s) => s.field)` + `useMemo`。
 *
 * 对齐 UX 设计 §6：
 * - 选中项目后加载 `TaskResponse[]`（含 parent_id/depth/is_blocked）
 * - 按列分组派生 + 看板树重建（parent_id → children）
 * - 状态拖动/审核/创建/编辑走乐观更新 + 失败回滚 + toast
 *
 * 看板列（对齐服务端 6 态，主看板展示 4 列）：
 *   pending / in_progress / submitted / done
 *   rejected / cancelled 单独收集（拒绝/取消辅助列，看板不主展示）
 */

import { create } from "zustand";
import * as pmApi from "../../lib/pm-api";
import { showToast } from "../../components/common/ToastProvider";
import { log } from "../../lib/logger";
import { todoTaskKind } from "../../lib/pm-my-todo";
import { usePmApprovalStore } from "./approvalStore";
import type { PmTaskResponse, TaskStatus } from "../../lib/pm-types";

/** 看板树节点：任务 + 其直接子任务列表 */
export interface PmBoardTree {
  task: PmTaskResponse;
  children: PmBoardTree[];
}

/**
 * 一份任务列表属于谁 —— store 里同一时刻只装一份 `tasks`，这就是它的归属：
 *
 * - `project`：项目看板 / 群聊右侧面板（`GET /projects/{pid}/tasks`）
 * - `assignee`：某个 agent 跨项目的活（`GET /tasks?assignee=`），即 bot 单聊
 *   右侧的任务面板
 *
 * 是一个 union 而不是两个可空字段：`projectId` + `assignee` 那种写法允许
 * 两个都设、两个都空、或者和 `tasks` 对不上，而每次读取都要自己重新推一遍
 * 「这份数据到底是谁的」。构造只走 [`projectScope`] / [`assigneeScope`]，
 * 比较只走 [`sameScope`]。
 *
 * 为什么两个作用域共用一个 store 而不是两份：卡片上的批准 / 状态流转 / 回滚
 * 都是对 `tasks` 的乐观更新（`TaskCard`、`KanbanColumn` 直接读 store），
 * 换一份数据源就得把整条渲染链改成注入式，而这三个视图本来也不会同时出现。
 */
export type PmBoardScope =
  | { readonly kind: "project"; readonly id: string }
  | { readonly kind: "assignee"; readonly id: string; readonly taskKind: AssigneeTaskKind };

/**
 * `assignee` 作用域里装哪一类任务：
 *
 * - `all`：两类都要 —— bot 单聊右侧的任务面板（"这个 bot 的活"不分容器）；
 * - `project` / `workflow`：只要其中一类 —— PM 左侧「我的待办」下的两个条目
 *   （项目任务 / 工作流任务）。
 *
 * 放在**作用域**里而不是渲染层的过滤谓词：`columnRoots` / `moveTask` /
 * `reload` / 分页全部按"store 里那份 `tasks`"工作，过滤发生在装数据那一步，
 * 这条链一行都不用改。代价是切换两个条目会各取一次（10s 缓存按作用域分开）。
 */
export type AssigneeTaskKind = "all" | "project" | "workflow";

export const projectScope = (id: string): PmBoardScope => ({ kind: "project", id });
export const assigneeScope = (
  id: string,
  taskKind: AssigneeTaskKind = "all",
): PmBoardScope => ({ kind: "assignee", id, taskKind });

/** 两个作用域是不是同一份数据（按值比，不按引用）。 */
export function sameScope(a: PmBoardScope | null, b: PmBoardScope | null): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  if (a.id !== b.id) return false;
  if (a.kind === "project") return b.kind === "project";
  return b.kind === "assignee" && a.taskKind === b.taskKind;
}

interface PmBoardState {
  /** `tasks` 当前属于谁；null = 空。 */
  scope: PmBoardScope | null;
  tasks: PmTaskResponse[];
  loading: boolean;
  error: string | null;
  updatedAt: number | null;

  loadTasks: (pid: string, opts?: { silent?: boolean }) => Promise<void>;
  /**
   * 只装某个 agent（`task.assignee`）的任务，跨项目聚合。
   * `taskKind` 决定装哪一类（见 [`AssigneeTaskKind`]）。
   */
  loadAssigned: (
    assignee: string,
    opts?: { silent?: boolean; taskKind?: AssigneeTaskKind },
  ) => Promise<void>;
  /** 按状态分组的扁平任务列表（主看板 4 列） */
  tasksByStatus: (status: TaskStatus) => PmTaskResponse[];
  /** 根任务（parent_id=null）按列分组 */
  rootTasksByStatus: (status: TaskStatus) => PmTaskResponse[];
  /** 列根集合：本列状态匹配 且（无父 或 父不在本列）——保证每个任务在列中只出现一次 */
  columnRoots: (status: TaskStatus) => PmTaskResponse[];
  /** 某任务的直接子任务（按 created_at 升序） */
  childrenOf: (taskId: string) => PmTaskResponse[];
  /** 构建整棵子树（递归） */
  buildTree: (taskId: string) => PmBoardTree | null;

  /** 状态拖动：乐观更新 + PATCH + 失败回滚。返回是否落定（失败为 false） */
  moveTask: (taskId: string, toStatus: TaskStatus) => Promise<boolean>;
  /** 审核（submitted → done/rejected）；comment 为拒绝理由（可选） */
  reviewTask: (taskId: string, approved: boolean, comment?: string) => Promise<boolean>;
  /** Reparent：乐观更新 parent + 失败回滚 */
  reparentTask: (taskId: string, newParent: string | null) => Promise<boolean>;
  /** 创建/编辑后 upsert 单条（服务端回写为准） */
  upsertTask: (task: PmTaskResponse) => void;
  /** 删除后移除 */
  removeTask: (taskId: string) => void;
  /** 全量重载（乐观失败后回滚用） */
  reload: () => Promise<void>;
  clear: () => void;
}

const CACHE_MS = 10_000;

export const usePmBoardStore = create<PmBoardState>((set, get) => {
  // 内存缓存：taskId → children（父→子，重建树用）
  let childrenCache = new Map<string, string[]>();

  function rebuildCache(tasks: PmTaskResponse[]) {
    const byId = new Map(tasks.map((t) => [t.id, t]));
    const cache = new Map<string, string[]>();
    for (const t of tasks) {
      if (t.parent_id && byId.has(t.parent_id)) {
        const list = cache.get(t.parent_id) ?? [];
        list.push(t.id);
        cache.set(t.parent_id, list);
      }
    }
    // 子任务按 created_at 升序
    for (const ids of cache.values()) {
      ids.sort((a, b) => {
        const ta = byId.get(a);
        const tb = byId.get(b);
        return (ta?.created_at ?? "").localeCompare(tb?.created_at ?? "");
      });
    }
    childrenCache = cache;
  }

  /**
   * 两个 `load*` 的唯一躯干：缓存 / 合并同作用域的在途请求 / 换作用域先清空 /
   * 迟到响应丢弃。作用域是唯一的比较依据（[`sameScope`]），所以「这份数据
   * 是谁的」只有一处判断。
   */
  async function load(
    scope: PmBoardScope,
    fetch: () => Promise<PmTaskResponse[]>,
    silent: boolean,
  ) {
    const same = sameScope(get().scope, scope);
    // 同一作用域的在途请求合并成一次；换作用域时绝不能被吞掉（否则面板会
    // 永远空着等一个不会来的响应）。
    if (get().loading && same) return;
    if (!silent && same && get().updatedAt) {
      if (Date.now() - get().updatedAt! < CACHE_MS) return;
    }
    set({
      loading: !silent,
      error: null,
      scope,
      // 换作用域先清空：否则上一个作用域的卡片会在新数据回来前那一帧被画出来。
      ...(same ? {} : { tasks: [], updatedAt: null }),
    });
    try {
      const tasks = await fetch();
      // 响应回来时作用域已经换了 —— 丢掉，否则这份列表会落到别的作用域上。
      if (!sameScope(get().scope, scope)) return;
      rebuildCache(tasks);
      set({ tasks, loading: false, error: null, updatedAt: Date.now() });
    } catch (e) {
      if (!sameScope(get().scope, scope)) return;
      set({ loading: false, error: e instanceof Error ? e.message : String(e) });
      log.warn(`[pm:board] load ${scope.kind}:${scope.id} failed:`, e);
    }
  }

  return {
    scope: null,
    tasks: [],
    loading: false,
    error: null,
    updatedAt: null,

    loadTasks: (pid, { silent = false } = {}) =>
      load(projectScope(pid), () => pmApi.listProjectTasks(pid), silent),

    loadAssigned: (assignee, { silent = false, taskKind = "all" } = {}) =>
      load(assigneeScope(assignee, taskKind), async () => {
        const tasks = await pmApi.listAssignedTasks(assignee);
        return taskKind === "all" ? tasks : tasks.filter((t) => todoTaskKind(t) === taskKind);
      }, silent),

    tasksByStatus: (status) => get().tasks.filter((t) => t.status === status),

    rootTasksByStatus: (status) =>
      get().tasks.filter((t) => t.status === status && t.parent_id === null),

    /** 列根集合：本列状态匹配 且（无父 或 父不在本列）——保证每个任务在列中只出现一次 */
    columnRoots: (status) => {
      const byId = new Map(get().tasks.map((t) => [t.id, t]));
      return get().tasks.filter((t) => {
        if (t.status !== status) return false;
        if (t.parent_id === null) return true;
        const parent = byId.get(t.parent_id);
        return !parent || parent.status !== status;
      });
    },

    childrenOf: (taskId) => {
      const ids = childrenCache.get(taskId) ?? [];
      const byId = new Map(get().tasks.map((t) => [t.id, t]));
      return ids.map((id) => byId.get(id)).filter((t): t is PmTaskResponse => !!t);
    },

    buildTree: (taskId) => {
      const byId = new Map(get().tasks.map((t) => [t.id, t]));
      const build = (id: string): PmBoardTree | null => {
        const task = byId.get(id);
        if (!task) return null;
        const childIds = childrenCache.get(id) ?? [];
        return {
          task,
          children: childIds
            .map((cid) => build(cid))
            .filter((t): t is PmBoardTree => !!t),
        };
      };
      return build(taskId);
    },

    moveTask: async (taskId, toStatus) => {
      const prev = get().tasks;
      // 乐观更新：本地改 status（并同步 childrenCache 无需变更，parent 不变）
      set({
        tasks: prev.map((t) =>
          t.id === taskId ? { ...t, status: toStatus } : t,
        ),
      });
      try {
        const updated = await pmApi.updateTask(taskId, { status: toStatus });
        const next = get().tasks.map((t) =>
          t.id === taskId ? { ...t, ...updated, status: updated.status } : t,
        );
        set({ tasks: next, updatedAt: Date.now() });
        return true;
      } catch (e) {
        // 回滚
        set({ tasks: prev, error: e instanceof Error ? e.message : String(e) });
        showToast({ type: "error", message: `状态变更失败: ${e instanceof Error ? e.message : e}` });
        return false;
      }
    },

    reviewTask: async (taskId, approved, comment) => {
      const prev = get().tasks;
      // 乐观更新。服务端有两种审核语义，status 走向不同：
      //  - submitted（Agent 交活待验收）：approve → done
      //  - pending + review_status=pending（Agent 新建待批准开工）：approve 只翻
      //    review_status，status 留在 pending 等 Agent 自己 claim —— 若这里也乐观
      //    写成 done，卡片会闪跳到"已完成"列再弹回待办列。
      // 两种情况 reject 都是 → rejected。
      const cur = prev.find((t) => t.id === taskId);
      const keepsStatus = cur?.status === "pending";
      set({
        tasks: prev.map((t) => {
          if (t.id !== taskId) return t;
          if (approved && keepsStatus) return { ...t, review_status: "approved" };
          return { ...t, status: (approved ? "done" : "rejected") as TaskStatus };
        }),
      });
      try {
        const updated = await pmApi.reviewTask(taskId, approved, comment);
        const next = get().tasks.map((t) =>
          t.id === taskId ? { ...t, ...updated, status: updated.status } : t,
        );
        set({ tasks: next, updatedAt: Date.now() });
        // 审批有三扇门（看板卡片 / 任务弹窗 / dashboard 卡片），它们看的
        // 是同一份「待我审批」清单。服务端一接受就从那份清单里划掉，dashboard
        // 的审批卡与侧栏红点立刻跟上 —— 否则看板批完了，dashboard 还挂着
        // 同一张卡，要等下一次取数才消失。
        usePmApprovalStore.getState().drop(taskId);
        showToast({ type: "success", message: approved ? "已批准" : "已拒绝" });
        return true;
      } catch (e) {
        set({ tasks: prev, error: e instanceof Error ? e.message : String(e) });
        showToast({ type: "error", message: `审核失败: ${e instanceof Error ? e.message : e}` });
        return false;
      }
    },

    reparentTask: async (taskId, newParent) => {
      const prev = get().tasks;
      // 乐观：更新 parent_id（若 newParent=null 则为根任务）
      set({
        tasks: prev.map((t) =>
          t.id === taskId ? { ...t, parent_id: newParent } : t,
        ),
      });
      try {
        await pmApi.reparentTask(taskId, newParent);
        // 深度/位置可能变化 → 全量刷新
        await get().reload();
        return true;
      } catch (e) {
        set({ tasks: prev, error: e instanceof Error ? e.message : String(e) });
        showToast({ type: "error", message: `移动失败: ${e instanceof Error ? e.message : e}` });
        return false;
      }
    },

    upsertTask: (task) => {
      set((s) => {
        const exists = s.tasks.some((t) => t.id === task.id);
        const tasks = exists
          ? s.tasks.map((t) => (t.id === task.id ? task : t))
          : [...s.tasks, task];
        rebuildCache(tasks);
        return { tasks, updatedAt: Date.now() };
      });
    },

    removeTask: (taskId) => {
      set((s) => {
        const tasks = s.tasks.filter((t) => t.id !== taskId);
        rebuildCache(tasks);
        return { tasks, updatedAt: Date.now() };
      });
    },

    reload: async () => {
      // 走作用域自己的加载口子；`silent` 让缓存条件不生效 = 立即重取。
      const { scope } = get();
      if (!scope) return;
      if (scope.kind === "project") await get().loadTasks(scope.id, { silent: true });
      else await get().loadAssigned(scope.id, { silent: true, taskKind: scope.taskKind });
    },

    clear: () => {
      childrenCache = new Map();
      set({ scope: null, tasks: [], updatedAt: null, error: null });
    },
  };
});
