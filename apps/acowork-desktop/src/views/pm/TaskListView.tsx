/**
 * TaskListView — PM 列表视图（一行一个任务的传统 PM 表格）。
 *
 * 数据来自**服务端一页**（`listProjectTaskPage`）：过滤 / 排序 / 分组 / 分页
 * 全在接口上（`GET /projects/{pid}/tasks?q=&statuses=&sort=&order=&group_by=&
 * limit=&offset=&with_subtasks=true`），前端只把拿到的那一页铺成树表 —— 不再
 * 「先取全量、前端自己筛/排/切」。单元格复用 `PriorityBadge` / `TaskTypeIcon`
 * / `MemberAvatar`；行序即服务端序（`flattenPmListRows` 只补深度与折叠）。
 *
 * 视图状态归属（决策 2 / 4）：
 *   - 进项目 metadata：当前视图（`pmView`）、显示列（`pmListColumns`）、
 *     每页行数（`pmListPageSize`）；
 *   - 内存态：排序 / 筛选 / 分组 / 折叠 / 多选 / 列宽 / 页码。列宽刻意不持久化
 *     —— 每次鼠标拖动都写同步元数据是噪音；后续要落盘时加
 *     `metadata.pmListWidths`，写入必须走 `pm-view-settings` 的合并语义。
 *
 * 列宽策略：`table-layout: fixed` 下所有列都写死 px 时，浏览器把富余宽度
 * 平摊给每一列，宽屏读起来很稀。所以 `title` 列**不写宽度**（auto 吸收
 * 剩余），其余列用注册表默认宽；用户拖过 `title` 之后才给它显式 px。
 *
 * 离线（`healthy === false`）：读与本地视图状态照常可用（列表是纯读视图，
 * 离线时看数据反而更有用），**写**入口全部禁用 —— 状态胶囊、批量操作、
 * 行内新建，与看板的只读语义一致。
 *
 * 分页（`metadata.pmListPageSize`，默认 50 行/页，页脚可改 20/50/100/200）：
 * 分页单元是**根任务子树**而不是单行 —— 服务端 `with_subtasks` 数根任务、每个
 * 根连带整棵子树回来（按行硬切会把父任务留在上一页、子任务跑到下一页，缩进
 * 结构当场失真）。代价是一页的实际行数可能多于预算（子树随行），所以页脚报的是
 * 服务端给的 `total` 与行号区间，而不是"每页 N 条"。
 * 筛选 / 排序 / 分组一变就回第一页（行序已经重排，停在第 3 页看到的是不相干
 * 的一批）。
 *
 * 已知限制（v1，交付差异清单同步列出）：
 *   - 无虚拟滚动：每页最多 `pageSize` 行，长列表靠翻页而不是窗口化渲染；
 *   - 无拖拽：改状态走状态胶囊，改父子关系仍只有看板。
 */

import { useCallback, useEffect, useMemo, useState } from "react";
import { usePmBoardStore } from "../../stores/pm/boardStore";
import { usePmHealthStore } from "../../stores/pm/healthStore";
import { useAgentStore } from "../../stores/agentStore";
import { useUserProfileStore } from "../../stores/userProfileStore";
import { useTranslation } from "../../i18n/useTranslation";
import { showToast } from "../../components/common/ToastProvider";
import { OverlayScrollbar } from "../../components/common/OverlayScrollbar";
import {
  NESTED_PANEL_CN,
  SURFACE_CONTENT_CN,
  SURFACE_PANEL_CN,
} from "../../components/common/capsule";
import { TaskFieldPicker } from "./TaskFieldPicker";
import { PmPopover, PmPopoverItem, PmPopoverSection } from "./pmPopover";
import { PmColumnResizer } from "./PmColumnResizer";
import { TaskListToolbar, type ToolbarPopoverSpec } from "./TaskListToolbar";
import { TaskListBulkBar, type BulkField } from "./TaskListBulkBar";
import { TaskListPager } from "./TaskListPager";
import {
  TaskListEmptyRow,
  TaskListGroupHeaderRow,
  TaskListRow,
  TaskListSkeletonRows,
} from "./TaskListRows";
import {
  resolveActorLabel,
  resolveMembers,
  MemberAvatar,
  usePmDirectoryUsers,
  useSelfAccount,
} from "./pmMembers";
import { STATUS_TRANSITIONS } from "./TaskStatusMove";
import { PriorityBadge } from "./PriorityBadge";
import { TaskTypeIcon } from "./TaskTypeIcon";
import {
  CHECK_COL_WIDTH,
  ROW_HEIGHT,
  STATUS_DOT_CLASS,
  STATUS_LABEL_KEY,
  STATUS_PILL_CLASS,
  TH_BASE_CN,
  estimateTableWidth,
} from "./taskListLabels";
import { cn } from "../../lib/utils";
import {
  createTask,
  deleteTask,
  listProjectTaskPage,
  updateTask,
} from "../../lib/pm-api";
import { ConfirmDialog } from "../../components/common/ConfirmDialog";
import {
  DEFAULT_PM_LIST_COLUMNS,
  EMPTY_PM_LIST_FILTERS,
  UNASSIGNED,
  flattenPmListRows,
  groupPmListRows,
  hasActivePmListFilters,
  nextPmListSort,
  NO_PM_LIST_SORT,
  pmListColumn,
  TYPE_ORDER,
  type PmColumnWidths,
  type PmListPage,
  type PmListGroupBy,
  type PmListColumnKey,
  type PmListFilters,
  type PmListSort,
} from "../../lib/pm-list-columns";
import type { TaskOrigin } from "../../lib/pm-my-todo";
import { isAwaitingApprovalToStart } from "../../lib/pm-types";
import type {
  PmProjectMember,
  PmTaskResponse,
  Priority,
  TaskStatus,
  TaskType,
} from "../../lib/pm-types";

interface TaskListViewProps {
  /**
   * 任务所属容器的 id —— 只用于**行内新建**（`POST /projects/{id}/tasks`）。
   *
   * 以前这个 prop 是整个 `PmProject`，但本组件真正用到的只有 id 和成员名单；
   * 拆开之后「我的待办」（跨容器、没有项目实体）也能复用这份列表，而不是照着
   * 画第二套表格。
   */
  projectId: string;
  /** 成员名单（负责人头像 / 筛选项解析），调用方算好传进来。 */
  roster: PmProjectMember[];
  /** 行尾「新建任务」行。跨容器面板没有可建的地方时传 false。 */
  canCreate?: boolean;
  /**
   * 容器归属解析（`origin` 列 / 跨容器列表用）。项目自己的列表不传 —— 那里的
   * 容器就是它自己，逐行重复同一个项目名没有信息量。
   */
  originOf?: (task: PmTaskResponse) => TaskOrigin | null;
  /** 显示列（`metadata.pmListColumns`，数组顺序即列顺序）。 */
  columns: PmListColumnKey[];
  /** 列配置变更（字段弹层的增删 / 上下移 / 重置）。 */
  onColumnsChange: (next: PmListColumnKey[]) => void;
  /** 每页行数预算（`metadata.pmListPageSize`）。 */
  pageSize: number;
  /** 页脚改每页行数（写 metadata，与列配置同一条路径）。 */
  onPageSizeChange: (size: number) => void;
  onOpenTask: (taskId: string) => void;
}

/**
 * 打开的弹层 = 描述 + 锚点。
 *
 * 锚点存在 state 里（不是 ref）：ref 不参与渲染，`setPopover` 之后渲染时
 * 读 ref 会拿到"上一次点击的元素"，弹层会贴错位置。
 */
/** 弹层意图（不含锚点）—— 判别式联合，`Omit<>` 会把判别式抹平，所以单独命名。 */
type OpenPopoverSpec =
  | ToolbarPopoverSpec
  | { kind: "columnMenu"; column: PmListColumnKey }
  | { kind: "statusMenu"; taskId: string }
  /** 行内改优先级（点行里的优先级格）。 */
  | { kind: "priorityMenu"; taskId: string }
  /** 行内改负责人（点行里的负责人格）。 */
  | { kind: "assigneeMenu"; taskId: string }
  | { kind: "bulk"; field: BulkField };

type OpenPopover = OpenPopoverSpec & { anchor: HTMLElement };

/**
 * 列表列键 → 服务端 `TaskSort` 键（`sort=` / `group_by=` 用的是后者）。
 * 只有 `type` 拼写不同 —— 服务端叫 `task_type` —— 所以映射表只记这一个例外。
 */
const SERVER_SORT_KEY: Partial<Record<PmListColumnKey, string>> = { type: "task_type" };

export function TaskListView({
  projectId,
  roster,
  canCreate = true,
  originOf,
  columns,
  onColumnsChange,
  pageSize,
  onPageSizeChange,
  onOpenTask,
}: TaskListViewProps) {
  const { t } = useTranslation();
  const moveTask = usePmBoardStore((s) => s.moveTask);
  const reviewTask = usePmBoardStore((s) => s.reviewTask);
  const upsertTask = usePmBoardStore((s) => s.upsertTask);
  const removeTask = usePmBoardStore((s) => s.removeTask);
  const healthy = usePmHealthStore((s) => s.healthy);
  const offline = healthy === false;

  // ── 视图状态（内存态，见文件头） ────────────────────────────────
  const [filters, setFilters] = useState<PmListFilters>(EMPTY_PM_LIST_FILTERS);
  const [sort, setSort] = useState<PmListSort>(NO_PM_LIST_SORT);
  const [groupBy, setGroupBy] = useState<PmListGroupBy>("none");
  const [collapsed, setCollapsed] = useState<ReadonlySet<string>>(() => new Set());
  const [selected, setSelected] = useState<ReadonlySet<string>>(() => new Set());
  const [widths, setWidths] = useState<PmColumnWidths>({});
  const [pageIndex, setPageIndex] = useState(0);
  /** 本页的行（服务端过滤 / 排序 / 分组之后）与本页根任务总数。 */
  const [pageRows, setPageRows] = useState<PmTaskResponse[]>([]);
  const [total, setTotal] = useState(0);
  const [pageLoading, setPageLoading] = useState(true);
  /** 写操作（新建 / 改字段 / 批量）之后 +1，触发重取本页。 */
  const [reloadToken, setReloadToken] = useState(0);
  const [open, setOpen] = useState<OpenPopover | null>(null);
  const [creating, setCreating] = useState(false);
  const [createTitle, setCreateTitle] = useState("");
  const [savingRow, setSavingRow] = useState(false);
  /** 批量删除的确认弹窗（选中行数写进文案）。 */
  const [confirmBulkDelete, setConfirmBulkDelete] = useState(false);
  const [deletingRows, setDeletingRows] = useState(false);

  // 切项目：视图状态归零。显示列跟着项目走（metadata），不在这里重置。
  // 页码也要归零 —— 否则换项目后的第一次请求带的是上一个项目的 `offset`。
  useEffect(() => {
    setFilters(EMPTY_PM_LIST_FILTERS);
    setSort(NO_PM_LIST_SORT);
    setGroupBy("none");
    setPageIndex(0);
    setCollapsed(new Set());
    setSelected(new Set());
    setWidths({});
    setOpen(null);
    setCreating(false);
    setCreateTitle("");
  }, [projectId]);

  /**
   * 结果集变了就回到第一页：筛选、排序、分组都会重排行，停在第 3 页的用户
   * 看到的会是一批不相干的任务。页码越界由取回那一页的 `total` clamp 住
   * （见下面的 fetch effect），这里管的是"语义上该回第一页"。
   */
  useEffect(() => {
    setPageIndex(0);
  }, [filters, sort, groupBy]);

  /**
   * 取本页。过滤 / 排序 / 分组 / 分页全部交给服务端（`api::tasks::refine`
   * + `paginate`），前端只渲染返回的行。
   *
   * 顺序也由服务端定：`group_by` 让同组的行连续（切页不会把一组劈成两半），
   * `with_subtasks` 让根任务连带整棵子树（列表是树表，缩进不能断）。
   */
  useEffect(() => {
    let cancelled = false;
    setPageLoading(true);
    listProjectTaskPage(projectId, {
      limit: pageSize,
      offset: pageIndex * pageSize,
      q: filters.query,
      statuses: filters.status,
      priorities: filters.priority,
      taskTypes: filters.type,
      assignees: filters.assignee.map((a) => (a === UNASSIGNED ? "unassigned" : a)),
      sort: sort.key ? (SERVER_SORT_KEY[sort.key] ?? sort.key) : undefined,
      order: sort.dir === 0 ? undefined : sort.dir === 1 ? "asc" : "desc",
      groupBy: groupBy === "none" ? undefined : (SERVER_SORT_KEY[groupBy] ?? groupBy),
    })
      .then((res) => {
        if (cancelled) return;
        setPageRows(res.items);
        setTotal(res.total);
        // 删到空页 / 每页行数调大：页码越界就退回最后一页，不是白屏。
        const last = Math.max(0, Math.ceil(res.total / Math.max(1, pageSize)) - 1);
        if (pageIndex > last) setPageIndex(last);
      })
      .catch((e: unknown) => {
        if (cancelled) return;
        setPageRows([]);
        setTotal(0);
        showToast({
          type: "error",
          message: `加载任务列表失败: ${e instanceof Error ? e.message : String(e)}`,
        });
      })
      .finally(() => {
        if (!cancelled) setPageLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [projectId, pageSize, pageIndex, filters, sort, groupBy, reloadToken]);

  // ── 身份解析（负责人 / 创建人 / 筛选选项） ──────────────────────
  const agents = useAgentStore((s) => s.agents);
  const self = useSelfAccount();
  const localProfile = useUserProfileStore((s) => s.profile);
  const directory = usePmDirectoryUsers();
  // `memberById` 与 `assigneeOptions` 依赖 roster 的引用稳定性 —— 由调用方 memo。
  const memberById = useMemo(
    () =>
      new Map(
        resolveMembers(roster, agents, self, localProfile, directory).map((m) => [
          m.instance_id,
          m,
        ]),
      ),
    [roster, agents, self, localProfile, directory],
  );

  /** actor id → 显示名；解析不出来时退回裸 id（与 `useActorLabel` 同规则）。 */
  const labelOf = useCallback(
    (id: string | null): string => {
      if (!id) return "";
      const local = resolveActorLabel(agents, self, id);
      if (local && local !== id) return local;
      const user = directory.find((candidate) => candidate.user_id === id);
      return user ? user.display_name || user.username : (local ?? id);
    },
    [agents, self, directory],
  );

  const assigneeOptions = useMemo(
    () =>
      roster
        .map((m) => ({
          value: m.instance_id,
          label: memberById.get(m.instance_id)?.displayName ?? m.instance_id,
        }))
        .sort((a, b) => a.label.localeCompare(b.label)),
    [roster, memberById],
  );

  // ── 派生链：索引 → 树 → 分组（筛选 / 排序 / 切页都在服务端） ──────
  // 本视图的行源 = 服务端这一页（`byId` / `childStats` / 批量删除的子树判断
  // 全都只看本页 —— 那才是用户看得见、点得到的那些行）。
  const tasks = pageRows;
  const { byId, childStats } = useMemo(() => {
    const byId = new Map<string, PmTaskResponse>();
    for (const task of tasks) byId.set(task.id, task);
    const childStats = new Map<string, { total: number; done: number }>();
    for (const task of tasks) {
      if (!task.parent_id || !byId.has(task.parent_id)) continue;
      const cur = childStats.get(task.parent_id) ?? { total: 0, done: 0 };
      cur.total += 1;
      if (task.status === "done") cur.done += 1;
      childStats.set(task.parent_id, cur);
    }
    return { byId, childStats };
  }, [tasks]);

  /**
   * 服务端已经排好序、也把子树按先序摆了回来，这里只补深度、折叠与环保护。
   */
  const rows = useMemo(() => flattenPmListRows(tasks, collapsed), [tasks, collapsed]);
  const groups = useMemo(() => groupPmListRows(rows, groupBy), [rows, groupBy]);
  /**
   * 服务端分页 —— 页数由响应的 `total` 算，本页行数就是服务端给的行。
   *
   * 分组标题行的计数只能报**本页**该组的行数：服务端只回一页，全量分组计数
   * 不在这一页里（跨页的组会在下一页重新出标题行）。
   */
  const page = useMemo<PmListPage>(() => {
    const size = Math.max(1, pageSize);
    const start = pageIndex * size;
    return {
      groups,
      pageIndex,
      pageCount: Math.max(1, Math.ceil(total / size)),
      rowCount: rows.length,
      startRow: total ? start + 1 : 0,
      endRow: total ? Math.min(start + size, total) : 0,
      totalRows: total,
      unitCount: total,
    };
  }, [groups, pageIndex, pageSize, rows.length, total]);
  const groupTotals = useMemo(
    () => new Map(groups.map((g) => [g.id, g.rows.length] as const)),
    [groups],
  );
  const visibleColumns = useMemo(
    () =>
      columns
        .map((key) => pmListColumn(key))
        .filter((c) => Boolean(c))
        .map((c) => c!),
    [columns],
  );

  // ── 交互 ────────────────────────────────────────────────────────
  const openAt = useCallback(
    (spec: OpenPopoverSpec) =>
      (e: React.MouseEvent<HTMLElement>) => {
        e.stopPropagation();
        setOpen({ ...spec, anchor: e.currentTarget });
      },
    [],
  );
  const close = useCallback(() => setOpen(null), []);

  const toggleCollapsed = useCallback((taskId: string) => {
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (next.has(taskId)) next.delete(taskId);
      else next.add(taskId);
      return next;
    });
  }, []);

  const toggleSelected = useCallback((taskId: string) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(taskId)) next.delete(taskId);
      else next.add(taskId);
      return next;
    });
  }, []);

  /**
   * 全选 = **筛选结果的全部**，跨页，不是"本页"。
   *
   * 分页之后这两种语义都会有人按，取前者是因为批量操作的对象本来就是"我筛出来
   * 的那一批"（勾完翻页也还在选中态）；页脚的选中数（`pm.list.bulkSelected`）
   * 说的就是这批的数量。
   */
  const toggleSelectAll = useCallback(() => {
    setSelected((prev) => {
      const all = rows.map((r) => r.task.id);
      const everySelected = all.length > 0 && all.every((id) => prev.has(id));
      return everySelected ? new Set<string>() : new Set(all);
    });
  }, [rows]);

  const handleSort = useCallback(
    (key: PmListColumnKey) => setSort((prev) => nextPmListSort(prev, key)),
    [],
  );

  const hideColumn = useCallback(
    (key: PmListColumnKey) => {
      if (key === "title") return; // 任务列不可隐藏
      onColumnsChange(columns.filter((k) => k !== key));
    },
    [columns, onColumnsChange],
  );

  /**
   * 内联改状态：只列服务端会接受的流转（`STATUS_TRANSITIONS` 是
   * `validate_transition` 的镜像）；Agent 新建待批准的任务改走「批准」。
   */
  const applyStatus = useCallback(
    async (task: PmTaskResponse, to: TaskStatus | "__approve__") => {
      close();
      if (to === "__approve__") {
        await reviewTask(task.id, true);
      } else {
        await moveTask(task.id, to);
      }
      // 状态变了就可能换列 / 换组 / 不再命中筛选：重取本页（服务端说了算）。
      setReloadToken((n) => n + 1);
    },
    [close, moveTask, reviewTask],
  );

  /**
   * 行内改优先级 / 负责人。
   *
   * 与 `applyStatus` 同一套语义：单行就地改，走 PATCH。
   *
   * `PATCH /tasks/:tid` 返回的是 `PmTask`（不含派生字段 `is_blocked` /
   * `depth` / `parent_id`），整体替换会拆掉父子树，所以这里必须是
   * `{ ...prev, ...updated }` —— 与批量路径同一个坑。
   */
  const applyField = useCallback(
    async (task: PmTaskResponse, patch: { priority?: Priority; assignee?: string | null }) => {
      close();
      try {
        const updated = await updateTask(task.id, patch);
        upsertTask({ ...task, ...updated });
        setReloadToken((n) => n + 1);
      } catch (e) {
        showToast({
          type: "error",
          message: t("pm.list.updateRowFailed", {
            error: e instanceof Error ? e.message : String(e),
          }),
        });
      }
    },
    [close, t, upsertTask],
  );

  /**
   * 批量删除选中的行。
   *
   * 两处必须小心：
   *
   * 1. **服务端级联**：P1 阶段的 `delete_task` 无视 `cascade` 标志，总是连同
   *    子树一起删（`core/acowork-pm/src/store/tree.rs:1319`）。所以删一条父
   *    任务，它的所有子孙也一起没了 —— 本地 store 必须把整棵子树摘掉，
   *    否则列表会留下一批服务端已经不存在的行。
   * 2. **逐条记账**：一批 N 条就是 N 个独立请求，任何一条失败都不能改变
   *    其余条的结局，所以逐条记账、最后只报真实数字；失败的保留选中态，
   *    原地重试即可。
   */
  const applyBulkDelete = useCallback(async () => {
    setConfirmBulkDelete(false);
    const ids = [...selected];
    if (!ids.length || deletingRows) return;
    setDeletingRows(true);
    let deleted = 0;
    const failed: string[] = [];
    for (const id of ids) {
      try {
        await deleteTask(id);
        deleted += 1;
        // 本地摘掉这一行和它的子树（服务端已经级联删了）。
        const subtree = tasks.filter((task) => isDescendantOf(task, id, byId));
        for (const task of subtree) removeTask(task.id);
      } catch {
        failed.push(id);
      }
    }
    setDeletingRows(false);
    setReloadToken((n) => n + 1);
    if (!failed.length) {
      setSelected(new Set());
      showToast({ type: "success", message: t("pm.list.bulkDeleted", { count: deleted }) });
      return;
    }
    setSelected(new Set(failed));
    showToast({
      type: "warning",
      message: t("pm.list.bulkDeletePartial", { deleted, failed: failed.length }),
    });
  }, [selected, tasks, byId, removeTask, t, deletingRows]);

  /**
   * 批量批准开工（ADR-125 修订 2026-12 的创建审批闸门）。只放行选区里真正
   * 待批准的卡（pending + review_status=pending）；逐条走 `reviewTask`
   * （服务端创建审批分支：只翻 review_status，不动状态），失败保留选中态。
   */
  const applyBulkApprove = useCallback(async () => {
    const ids = [...selected].filter((id) => {
      const t0 = byId.get(id);
      return t0 && isAwaitingApprovalToStart(t0);
    });
    let applied = 0;
    const failed: string[] = [];
    for (const id of ids) {
      if (await reviewTask(id, true)) applied += 1;
      else failed.push(id);
    }
    setReloadToken((n) => n + 1);
    if (!failed.length) {
      setSelected(new Set());
      showToast({ type: "success", message: t("pm.list.bulkApproved", { count: applied }) });
      return;
    }
    setSelected(new Set(failed));
    showToast({
      type: "warning",
      message: t("pm.list.bulkPartial", { applied, failed: failed.length }),
    });
  }, [selected, byId, reviewTask, t]);

  /**
   * 批量改字段。
   *
   * 状态走 `moveTask`（与看板同一套乐观 + 回滚）；优先级 / 负责人 PATCH 后
   * 把服务端那一行**合并**回原行 —— `PATCH /tasks/:tid` 返回的是 `Task`，
   * 不含派生字段（`is_blocked` / `depth` / `parent_id`），整体替换会拆掉
   * 父子树，所以这里必须是 `{ ...prev, ...updated }`。
   *
   * 失败语义：一批 N 条就是 N 个独立请求，任何一条都不能改变其余条的结局，
   * 所以这里逐条记账（`applied` / `failed`），最后只报真实数字。之前的写法
   * 有两个洞 —— 状态分支丢掉 `moveTask` 的布尔返回值（它失败时已回滚并自己
   * 弹错误，但循环照跑，结尾仍报"已更新 N 个任务"），异常分支直接 `return`
   * （前面已经改掉的行留在库里，用户看到的是一次"失败"而无从知道改了几条）。
   * 失败的那批保留选中态，原地重试即可，不必重新筛。
   */
  const applyBulk = useCallback(
    async (patch: {
      status?: TaskStatus;
      priority?: Priority;
      assignee?: string | null;
    }) => {
      close();
      const ids = [...selected];
      if (!ids.length) return;
      let applied = 0;
      const failed: string[] = [];
      for (const id of ids) {
        if (patch.status) {
          // 必须接住返回值：`moveTask` 失败时回滚本地并返回 false。
          if (await moveTask(id, patch.status)) applied += 1;
          else failed.push(id);
          continue;
        }
        const prev = byId.get(id);
        // 行已经被别处删掉：既没改成，也不该留在选中态里（否则批量条上挂着
        // 一个不存在 id 的"已选 1 项"）。它不计入 applied，也不计入 failed。
        if (!prev) continue;
        try {
          const updated = await updateTask(id, {
            priority: patch.priority,
            assignee: patch.assignee,
          });
          upsertTask({ ...prev, ...updated });
          applied += 1;
        } catch {
          failed.push(id);
        }
      }
      setReloadToken((n) => n + 1);
      if (!failed.length) {
        setSelected(new Set());
        showToast({ type: "success", message: t("pm.list.bulkDone", { count: applied }) });
        return;
      }
      setSelected(new Set(failed));
      showToast({
        type: "warning",
        message: t("pm.list.bulkPartial", { applied, failed: failed.length }),
      });
    },
    [selected, byId, close, moveTask, t, upsertTask],
  );

  /**
   * 行内新建：回车直接建（默认 type=task / priority=normal），失败保留输入。
   *
   * 刻意**不**走 `reload()`：`reload` 会先把 `boardStore.loading` 置真，
   * `ProjectsView` 随即把整块面板换成骨架，本组件被卸载 —— 排序 / 筛选 /
   * 分组 / 折叠 / 多选 / 列宽全丢。所以这里用 `upsertTask`，与批量改字段
   * 同一条写路径。`POST /tasks` 返回 `PmTask`（无派生字段），而行内新建
   * 固定是"无父、无依赖的根任务"，`depth / parent_id / is_blocked /
   * blocked_by` 取的是精确值而非猜测。
   */
  const createFromRow = useCallback(async () => {
    const title = createTitle.trim();
    if (!title || savingRow) return;
    setSavingRow(true);
    try {
      const created = await createTask(projectId, {
        title,
        type: "task",
        priority: "normal",
      });
      upsertTask({
        ...created,
        depth: 0,
        parent_id: null,
        is_blocked: false,
        blocked_by: [],
      });
      setCreateTitle("");
      // 默认序（服务端返回序）下新任务排在最后 → 翻到最后一页，否则用户建完
      // 看不见自己刚建的东西。有排序或筛选时不猜位置（它可能根本不在结果集里），
      // 保持当前页。页数由 `total`（已有的根任务数）算，新任务 +1。
      if (!hasActivePmListFilters(filters) && sort.key === null) {
        setPageIndex(Math.max(0, Math.ceil((total + 1) / Math.max(1, pageSize)) - 1));
      }
      setReloadToken((n) => n + 1);
      showToast({ type: "success", message: t("pm.taskCreated") });
    } catch (e) {
      showToast({
        type: "error",
        message: t("pm.list.createRowFailed", {
          error: e instanceof Error ? e.message : String(e),
        }),
      });
    } finally {
      setSavingRow(false);
    }
  }, [createTitle, filters, pageSize, projectId, savingRow, sort.key, t, total, upsertTask]);

  const filtersActive = hasActivePmListFilters(filters);
  const allSelected = rows.length > 0 && rows.every((r) => selected.has(r.task.id));
  const colCount = visibleColumns.length + 1;

  const groupLabelOf = useCallback(
    (id: string): string => {
      if (groupBy === "status") return t(STATUS_LABEL_KEY[id as TaskStatus]);
      if (groupBy === "priority") return t(`pm.priority.${id}`);
      if (groupBy === "type") return t(`pm.taskType.${id}`);
      if (id === UNASSIGNED) return t("pm.task.unassigned");
      return labelOf(id);
    },
    [groupBy, labelOf, t],
  );

  return (
    // 整块列表 = 一枚大胶囊，与看板的列同一个外壳（`NESTED_PANEL_CN`，14px 圆角，
    // 与看板列 / 卡片同一档）：头部是工具栏、尾部是页码、中间是行。留白（p-3）
    // 由 `ProjectBoard` 给，看板的 p-3 在 `KanbanBoard` 里，两者在窗口里的位置
    // 一致。不能用 `CAPSULE_PANE_CN`：那是顶层窗体外壳，clean-style 与 pill 模式
    // 都会把它的圆角归零，列表胶囊是浮在页面里的嵌套面板，圆角必须留住。
    // `relative` 留在这一层：批量操作条是胶囊内的绝对定位浮条。
    //
    // 表面三层，与看板一一对应（`capsule.ts` 的 SURFACE_* 阶梯）：
    //   页面 `page-bg` → 胶囊 = 看板的"列" `SURFACE_PANEL_CN`（工具条 / 页脚 /
    //   表头露出这层）→ 表格 = 看板的"卡片" `SURFACE_CONTENT_CN`（见下面
    //   `<table>`，行 / 空态 / 新建行 / 骨架行全在表格盒内，一处上色就够）。
    <div className={cn(NESTED_PANEL_CN, "relative h-full", SURFACE_PANEL_CN)}>
      <TaskListToolbar
        filters={filters}
        filtersActive={filtersActive}
        groupBy={groupBy}
        columnCount={visibleColumns.length}
        onOpen={(spec) => openAt(spec)}
        onQueryChange={(query) => setFilters((prev) => ({ ...prev, query }))}
        onClearFilters={() => setFilters(EMPTY_PM_LIST_FILTERS)}
      />

      {/* 表格的滚动视口。这里必须是 app 唯一的那根滚动条（`OverlayScrollbar`），
          不能是裸 `overflow-auto`：`overlayScrollCoverage.test.ts` 会扫全仓，
          裸滚动容器在主题化表面里会露出系统滚动条（Chromium 121+ 之后
          `::-webkit-scrollbar` 那套皮肤在标准属性非 auto 时整族失效）。
          `showXThumb` + `overflow-x-auto`：列多时要横向滚动，而视口默认是
          `overflow-x-hidden`，横向那根只能显式要。

          `px-3` 左右各留 12px：表头 / 表体的底色块在胶囊里内缩一圈，两侧露出
          胶囊自己的底色，胶囊才是一整枚（否则色块顶到边框上、把圆角切开，看着
          像两个并排的方块）。12px 与工具栏 / 页脚的 `px-3` 同一条竖线。 */}
      <OverlayScrollbar fill="flex" showXThumb className="overflow-x-auto px-3">
        <table
          /* `text-xs`（12px）而不是 `text-11`（11px）：列表的任务标题要和
             看板卡片（`TaskCard` 的 `text-xs`）是同一个字号，否则同一个任务在
             两种视图里大小不同、像两套 UI。12px 与全局 `--ui-text-size`
             （列表 / 工具栏这一档）也一致。行高 34px 放得下 12px 单行文本。 */
          /* 表格整盒 = 看板卡片的底色（`SURFACE_CONTENT_CN`）：数据行 / 空态 /
             新建行 / 骨架行都是它的子节点，一处上色；行自己不上底色，`tr` 的
             hover 与选中高亮才能透出来。表头单独用下一档（见 `TH_BASE_CN`）。 */
          className={cn("w-full border-separate border-spacing-0 text-xs", SURFACE_CONTENT_CN)}
          style={{
            tableLayout: "fixed",
            minWidth: estimateTableWidth(visibleColumns, widths),
          }}
        >
          <colgroup>
            <col style={{ width: CHECK_COL_WIDTH }} />
            {visibleColumns.map((c) => (
              <col
                key={c.key}
                style={{
                  // `title` 不写宽度 → fixed 布局下吸收剩余；拖过之后才落 px。
                  width:
                    c.key === "title" && widths[c.key] === undefined
                      ? undefined
                      : (widths[c.key] ?? c.width ?? undefined),
                }}
              />
            ))}
          </colgroup>

          <thead>
            {/* 表头与数据行同高（`ROW_HEIGHT`）：表头不定高时它的行高由内容决定，
                而数据行是固定 34px，两者一高一矮，表头那枚全选框看上去就贴在
                上边框线上、和下面的复选框不在同一条水平线上。 */}
            <tr style={{ height: ROW_HEIGHT }}>
              {/* 复选框列用 `pl-3 pr-0`（不是 `px-3`）：`table-layout: fixed` 下
                  列宽是给定的，padding 不计入其中 —— 左右各 12px 会把内容盒
                  压到 2px，14px 的复选框就溢到标题列上去了。列宽 26px
                  = 12px 左边距 + 14px 复选框，12px 与上方工具栏 / 页脚的
                  `px-3` 对齐，列表第一列就不再贴边。 */}
              <th className={cn(TH_BASE_CN, "pl-3 pr-0")} aria-label={t("pm.list.selectAll")}>
                <input
                  type="checkbox"
                  aria-label={t("pm.list.selectAll")}
                  checked={allSelected}
                  onChange={toggleSelectAll}
                  /* 不加 `ml-*`：数据行的复选框同样贴着列首内边距，
                     表头多一个外边距就会和下面那列复选框错开一条缝。 */
                  className="h-3.5 w-3.5 cursor-pointer accent-[var(--color-accent)]"
                />
              </th>
              {visibleColumns.map((c, i) => (
                <th
                  key={c.key}
                  data-column={c.key}
                  aria-sort={
                    sort.key === c.key && sort.dir !== 0
                      ? sort.dir === 1
                        ? "ascending"
                        : "descending"
                      : "none"
                  }
                  /* 末列 `pr-3`：表格右边界不再有「＋」占位列兜着，由最后一列
                     自己收住 12px，与左侧复选框列的 `pl-3` / 工具栏 `px-3` 对称。 */
                  className={cn(
                    TH_BASE_CN,
                    "group/th",
                    c.align === "right" && "text-right",
                    i === visibleColumns.length - 1 && "pr-3",
                  )}
                  title={t("pm.list.sortHint")}
                >
                  {/* 排序挂在内容层，**不是** `<th>` 上：列宽手柄也是 `<th>` 的
                      直接子元素，浏览器把 `click` 派发在 mousedown / mouseup
                      两个目标的共同祖先上 —— 手柄拖几百像素在同列内松手，共同
                      祖先就是这个 `<th>`，`mousedown` 的 `preventDefault()` 又
                      抑制不了 `click`，于是每次调列宽都顺带改一次排序。 */}
                  <span
                    className={cn(
                      "flex cursor-pointer select-none items-center gap-1",
                      c.align === "right" ? "justify-end" : "justify-start",
                      sort.key === c.key && "text-text",
                    )}
                    onClick={() => handleSort(c.key)}
                  >
                    <span className="min-w-0 truncate">{t(c.labelKey)}</span>
                    {sort.key === c.key && sort.dir !== 0 && (
                      <span className="shrink-0 text-9" aria-hidden>
                        {sort.dir === 1 ? "▲" : "▼"}
                      </span>
                    )}
                    <button
                      type="button"
                      aria-label={t("pm.list.columnMenu")}
                      onClick={openAt({ kind: "columnMenu", column: c.key })}
                      className="shrink-0 rounded px-0.5 text-9 opacity-0 hover:bg-[var(--color-accent)]/10 focus:opacity-100 group-hover/th:opacity-100 dark:hover:bg-[var(--color-accent)]/15"
                    >
                      ⋮
                    </button>
                  </span>
                  <PmColumnResizer
                    columnKey={c.key}
                    onWidth={(px) => setWidths((prev) => ({ ...prev, [c.key]: px }))}
                  />
                </th>
              ))}
              {/* 表头里不再挂「＋」字段入口：它和工具栏右端的「字段」打开同一个
                  `TaskFieldPicker`，而列表的列是固定注册字段、没有"就地新建字段"
                  这回事，那个 ＋ 只是同一弹层的第二个门。表格的右边界由最后一个
                  可见列自己的 `pr-3` 收住（pl-3 的复选框列对称），与页脚右端对齐。 */}
            </tr>
          </thead>

          <tbody>
            {pageLoading && tasks.length === 0 ? (
              <TaskListSkeletonRows colCount={colCount} />
            ) : rows.length === 0 ? (
              <TaskListEmptyRow
                colCount={colCount}
                // 项目本来就没有任务，和「筛选后没有命中」是两件事：后者必须
                // 给出清除筛选的出口，否则用户会以为数据丢了。
                // "项目本来就没任务" 与 "筛选没命中" 是两件事：有筛选时
                // 永远算后者（服务端一个都没回 = 筛没了），否则会给出
                // "这个项目还没有任务"的假结论。
                isEmptyProject={!filtersActive && total === 0}
                emptyProjectLabel={t("pm.list.empty")}
                noMatchLabel={t("pm.list.noMatch")}
                clearFiltersLabel={t("pm.list.clearFilters")}
                onClearFilters={
                  filtersActive ? () => setFilters(EMPTY_PM_LIST_FILTERS) : undefined
                }
              />
            ) : (
              page.groups.map((group) => (
                <TaskListFragment
                  key={`${groupBy}-${group.id}`}
                  groupLabel={groupBy === "none" ? null : groupLabelOf(group.id)}
                  groupCount={groupTotals.get(group.id) ?? group.rows.length}
                  colCount={colCount}
                >
                  {group.rows.map((row) => {
                    const task = row.task;
                    return (
                      <TaskListRow
                        key={task.id}
                        row={row}
                        columns={visibleColumns}
                        selected={selected.has(task.id)}
                        collapsed={collapsed.has(task.id)}
                        hasChildren={(childStats.get(task.id)?.total ?? 0) > 0}
                        childStats={childStats.get(task.id)}
                        parentTitle={
                          task.parent_id ? (byId.get(task.parent_id)?.title ?? "") : ""
                        }
                        member={task.assignee ? memberById.get(task.assignee) : undefined}
                        assigneeLabel={labelOf(task.assignee)}
                        creatorLabel={labelOf(task.created_by)}
                        origin={originOf?.(task) ?? null}
                        offline={offline}
                        onOpenTask={onOpenTask}
                        onToggleSelect={toggleSelected}
                        onToggleCollapse={toggleCollapsed}
                        onOpenStatus={openAt({ kind: "statusMenu", taskId: task.id })}
                        onOpenPriority={openAt({ kind: "priorityMenu", taskId: task.id })}
                        onOpenAssignee={openAt({ kind: "assigneeMenu", taskId: task.id })}
                      />
                    );
                  })}
                </TaskListFragment>
              ))
            )}

            {canCreate && (
            <tr>
              <td colSpan={colCount} className="border-b border-border-divider px-3 py-0.5">
                {creating ? (
                  <input
                    autoFocus
                    value={createTitle}
                    disabled={offline || savingRow}
                    placeholder={t("pm.list.newRowPlaceholder")}
                    onChange={(e) => setCreateTitle(e.target.value)}
                    onBlur={() => {
                      if (!createTitle.trim()) setCreating(false);
                    }}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") void createFromRow();
                      if (e.key === "Escape") {
                        setCreateTitle("");
                        setCreating(false);
                      }
                    }}
                    className="w-full rounded border border-input-border bg-input-bg px-2 py-1 text-11 text-text outline-none focus:border-[var(--color-accent)]"
                  />
                ) : (
                  <button
                    type="button"
                    disabled={offline}
                    onClick={() => setCreating(true)}
                    title={offline ? t("pm.offlineReadonlyHint") : t("pm.list.newRowHint")}
                    className="flex items-center gap-1 py-1 text-11 text-text-tertiary hover:text-[var(--color-accent)] disabled:cursor-not-allowed disabled:opacity-40"
                  >
                    <span aria-hidden>＋</span>
                    {t("pm.newTask")}
                  </button>
                )}
              </td>
            </tr>
            )}
          </tbody>
        </table>
      </OverlayScrollbar>

      {/* 页脚文字用 `text-xs`（12px）：与工具栏、表格同一档。
          `px-3` 的 12px 边距也就是列表左右两侧的留白基准。 */}
      <footer className="flex shrink-0 flex-wrap items-center justify-between gap-x-3 gap-y-1 border-t border-border-divider px-3 py-1 text-xs text-text-tertiary">
        <span>{t("pm.list.shownCount", { shown: rows.length, total })}</span>
        {/* 分页：装箱按子树来，所以页脚报的是累计行号 + 页码，不是"每页 N 条"。 */}
        {rows.length > 0 && (
          <TaskListPager
            page={page}
            pageSize={pageSize}
            onPageSizeChange={onPageSizeChange}
            onPrev={() => setPageIndex((i) => Math.max(0, i - 1))}
            onNext={() => setPageIndex((i) => Math.min(page.pageCount - 1, i + 1))}
          />
        )}
        <span>
          {t("pm.list.columnCount", { count: visibleColumns.length })}
          {groupBy !== "none" && ` · ${t("pm.list.groupBy")} ${t(`pm.list.group.${groupBy}`)}`}
        </span>
      </footer>

      {/* 弹层：同一时刻最多一个，锚点就是触发它的元素。 */}
      {open?.kind === "fields" && (
        <TaskFieldPicker
          anchor={open.anchor}
          columns={columns}
          onColumnsChange={onColumnsChange}
          onReset={() => onColumnsChange(DEFAULT_PM_LIST_COLUMNS.slice())}
          onClose={close}
        />
      )}

      {open?.kind === "columnMenu" &&
        (() => {
          const col = pmListColumn(open.column);
          if (!col) return null;
          return (
            <PmPopover anchor={open.anchor} onClose={close} width={180}>
              <PmPopoverSection>{t(col.labelKey)}</PmPopoverSection>
              <PmPopoverItem
                checked={sort.key === col.key && sort.dir === 1}
                onClick={() => {
                  setSort({ key: col.key, dir: 1 });
                  close();
                }}
              >
                {t("pm.list.sortAsc")}
              </PmPopoverItem>
              <PmPopoverItem
                checked={sort.key === col.key && sort.dir === -1}
                onClick={() => {
                  setSort({ key: col.key, dir: -1 });
                  close();
                }}
              >
                {t("pm.list.sortDesc")}
              </PmPopoverItem>
              <PmPopoverItem
                onClick={() => {
                  hideColumn(col.key);
                  close();
                }}
                disabled={col.required}
                title={col.required ? t("pm.list.fields.titleLocked") : undefined}
              >
                {t("pm.list.hideColumn")}
              </PmPopoverItem>
            </PmPopover>
          );
        })()}

      {open?.kind === "statusMenu" &&
        (() => {
          const task = byId.get(open.taskId);
          if (!task) return null;
          // 审批闸门与看板同一套：Agent 新建、人类未批准的任务不能直接进
          // in_progress（服务端 ensure_creation_approved 会 409），改列「批准」。
          const gated = isAwaitingApprovalToStart(task);
          const targets = STATUS_TRANSITIONS[task.status].filter(
            (s) => !(gated && s === "in_progress"),
          );
          return (
            <PmPopover anchor={open.anchor} onClose={close} width={180}>
              <PmPopoverSection>{t("pm.task.status")}</PmPopoverSection>
              {gated && (
                <PmPopoverItem onClick={() => void applyStatus(task, "__approve__")}>
                  {t("pm.task.approve")}
                </PmPopoverItem>
              )}
              {targets.length === 0 && !gated && (
                <p className="px-3 py-1.5 text-10 text-text-tertiary">
                  {t("pm.list.statusNoTransition")}
                </p>
              )}
              {targets.map((s) => (
                <PmPopoverItem key={s} onClick={() => void applyStatus(task, s)}>
                  <span
                    className={cn(
                      "inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-white",
                      STATUS_PILL_CLASS[s],
                    )}
                  >
                    <span
                      className={cn("h-1.5 w-1.5 shrink-0 rounded-full", STATUS_DOT_CLASS)}
                      aria-hidden
                    />
                    {t(STATUS_LABEL_KEY[s])}
                  </span>
                </PmPopoverItem>
              ))}
            </PmPopover>
          );
        })()}

      {open?.kind === "priorityMenu" &&
        (() => {
          const task = byId.get(open.taskId);
          if (!task) return null;
          return (
            <PmPopover anchor={open.anchor} onClose={close} width={170}>
              <PmPopoverSection>{t("pm.list.col.priority")}</PmPopoverSection>
              {(["urgent", "high", "normal", "low"] as Priority[]).map((p) => (
                <PmPopoverItem
                  key={p}
                  checked={task.priority === p}
                  onClick={() => void applyField(task, { priority: p })}
                >
                  <PriorityBadge priority={p} className="px-1.5 py-0.5 text-xs" />
                </PmPopoverItem>
              ))}
            </PmPopover>
          );
        })()}

      {open?.kind === "assigneeMenu" &&
        (() => {
          const task = byId.get(open.taskId);
          if (!task) return null;
          return (
            <PmPopover anchor={open.anchor} onClose={close} width={210}>
              <PmPopoverSection>{t("pm.list.col.assignee")}</PmPopoverSection>
              <OverlayScrollbar maxHeight={256}>
                {assigneeOptions.map((o) => {
                  const member = memberById.get(o.value);
                  return (
                    <PmPopoverItem
                      key={o.value}
                      checked={task.assignee === o.value}
                      prefix={
                        member ? (
                          <MemberAvatar member={member} size={16} className="shrink-0" />
                        ) : undefined
                      }
                      onClick={() => void applyField(task, { assignee: o.value })}
                    >
                      {o.label}
                    </PmPopoverItem>
                  );
                })}
                <PmPopoverItem
                  checked={task.assignee === null}
                  onClick={() => void applyField(task, { assignee: null })}
                >
                  <span className="text-text-tertiary">{t("pm.task.unassigned")}</span>
                </PmPopoverItem>
              </OverlayScrollbar>
            </PmPopover>
          );
        })()}

      {open?.kind === "group" && (
        <PmPopover anchor={open.anchor} onClose={close} width={170}>
          <PmPopoverSection>{t("pm.list.groupBy")}</PmPopoverSection>
          {(["none", "status", "priority", "assignee", "type"] as PmListGroupBy[]).map(
            (option) => (
              <PmPopoverItem
                key={option}
                checked={groupBy === option}
                onClick={() => {
                  setGroupBy(option);
                  close();
                }}
              >
                {option === "none" ? t("pm.list.group.none") : t(`pm.list.group.${option}`)}
              </PmPopoverItem>
            ),
          )}
        </PmPopover>
      )}

      {(open?.kind === "filter" || open?.kind === "bulk") &&
        (() => {
          const field = open.field;
          const isBulk = open.kind === "bulk";
          const options: Array<{ value: string; label: string }> =
            field === "status"
              ? (Object.keys(STATUS_LABEL_KEY) as TaskStatus[]).map((s) => ({
                  value: s,
                  label: t(STATUS_LABEL_KEY[s]),
                }))
              : field === "priority"
                ? (["urgent", "high", "normal", "low"] as Priority[]).map((p) => ({
                    value: p,
                    label: t(`pm.priority.${p}`),
                  }))
                : field === "type"
                  ? TYPE_ORDER.map((ty) => ({
                      value: ty,
                      label: t(`pm.taskType.${ty}`),
                    }))
                  : [...assigneeOptions, { value: UNASSIGNED, label: t("pm.task.unassigned") }];
          const active = new Set<string>(filters[field] as string[]);
          return (
            <PmPopover anchor={open.anchor} onClose={close} width={210}>
              <PmPopoverSection>{t(`pm.list.col.${field}`)}</PmPopoverSection>
              {/* 长列表（状态/优先级/负责人可选项很多时）要有界滚动，且必须走
                  那根公共滚动条 —— 裸 `max-h-* overflow-y-auto` 会被
                  `overlayScrollCoverage` 判成未绑定容器。 */}
              <OverlayScrollbar maxHeight={256}>
                {options.map((o) => {
                  // 与列表行内的 value 同一套视觉：状态胶囊 / 优先级徽章 / 头像。
                  const member = field === "assignee" ? memberById.get(o.value) : undefined;
                  return (
                    <PmPopoverItem
                      key={o.value}
                      checked={!isBulk && active.has(o.value)}
                      prefix={
                        member ? (
                          <MemberAvatar member={member} size={16} className="shrink-0" />
                        ) : undefined
                      }
                      onClick={() => {
                        if (isBulk) {
                          if (field === "status") void applyBulk({ status: o.value as TaskStatus });
                          else if (field === "priority")
                            void applyBulk({ priority: o.value as Priority });
                          else
                            void applyBulk({
                              assignee: o.value === UNASSIGNED ? null : o.value,
                            });
                          return;
                        }
                        setFilters((prev) => {
                          const cur = prev[field] as string[];
                          const next = cur.includes(o.value)
                            ? cur.filter((v) => v !== o.value)
                            : [...cur, o.value];
                          return { ...prev, [field]: next } as PmListFilters;
                        });
                      }}
                    >
                      {field === "status" ? (
                        <span
                          className={cn(
                            "inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-white",
                            STATUS_PILL_CLASS[o.value as TaskStatus],
                          )}
                        >
                          <span
                            className={cn(
                              "h-1.5 w-1.5 shrink-0 rounded-full",
                              STATUS_DOT_CLASS,
                            )}
                            aria-hidden
                          />
                          {o.label}
                        </span>
                      ) : field === "priority" ? (
                        <PriorityBadge priority={o.value as Priority} className="px-1.5 py-0.5 text-xs" />
                      ) : field === "type" ? (
                        <span className="inline-flex items-center gap-1.5">
                          <span aria-hidden>
                            <TaskTypeIcon type={o.value as TaskType} />
                          </span>
                          <span>{o.label}</span>
                        </span>
                      ) : member ? (
                        o.label
                      ) : (
                        <span className="text-text-tertiary">{o.label}</span>
                      )}
                    </PmPopoverItem>
                  );
                })}
              </OverlayScrollbar>
            </PmPopover>
          );
        })()}

      {selected.size > 0 && !offline && (
        <TaskListBulkBar
          count={selected.size}
          approveCount={[...selected].filter((id) => {
            const t0 = byId.get(id);
            return t0 && isAwaitingApprovalToStart(t0);
          }).length}
          onApprove={() => void applyBulkApprove()}
          onOpen={(field) => openAt({ kind: "bulk", field })}
          onDelete={() => setConfirmBulkDelete(true)}
          onClear={() => setSelected(new Set())}
        />
      )}

      {/* 批量删除的确认 —— 不可逆操作必须有确认，且文案要说清数量与级联。 */}
      <ConfirmDialog
        open={confirmBulkDelete}
        title={t("pm.list.bulkDeleteTitle")}
        message={`${t("pm.list.bulkDeleteDesc", { count: selected.size })}`}
        confirmLabel={t("common.delete")}
        destructive
        onConfirm={() => void applyBulkDelete()}
        onCancel={() => setConfirmBulkDelete(false)}
      />
    </div>
  );
}

/**
 * `task` 是否在 `rootId` 的子树里（含 `task` 自己）。
 *
 * 服务端删除是级联的（父任务一删，子孙全没），本地摘行必须用同一套
 * 范围，否则会留下一批服务端已经不存在的行。
 *
 * 用 `parent_id` 链往上走，不用 `depth`：服务端返回的 `depth` 只在树形
 * 完整时可靠，链式判定对任何输入都成立。
 */
function isDescendantOf(
  task: PmTaskResponse,
  rootId: string,
  byId: Map<string, PmTaskResponse>,
): boolean {
  let cursor: PmTaskResponse | undefined = task;
  // 父链是有向无环的（服务端拒绝成环），但加一个上限兜底 —— 万一数据
  // 里有环，这里不会把整棵树扫死。
  for (let hops = 0; cursor && hops < 64; hops += 1) {
    if (cursor.id === rootId) return true;
    cursor = cursor.parent_id ? byId.get(cursor.parent_id) : undefined;
  }
  return false;
}

/**
 * 一个分组（或平铺时的一整段）在 `<tbody>` 里的片段。
 *
 * `<tbody>` 不能用 `<div>` 包（浏览器会把它从表格里提出来），所以这里必须
 * 是 `Fragment`；分组标题是横跨全部列的一行 `<tr>`。
 */
function TaskListFragment({
  groupLabel,
  groupCount,
  colCount,
  children,
}: {
  groupLabel: string | null;
  groupCount: number;
  colCount: number;
  children: React.ReactNode;
}) {
  return (
    <>
      {groupLabel !== null && (
        <TaskListGroupHeaderRow label={groupLabel} count={groupCount} colCount={colCount} />
      )}
      {children}
    </>
  );
}
