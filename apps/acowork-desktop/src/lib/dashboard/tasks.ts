/**
 * 工作台的纯派生：任务行、按容器分组、bot 行。
 *
 * 这一层只吃已经拿到的数据，不发起任何请求 —— 所以每条规则都能用一个
 * 数组 + 期望输出钉住（见 `tasks.test.ts` / `bots.test.ts`）。
 */

import { taskOrigin } from "../pm-my-todo";
import type {
  BotRow,
  ContainerRow,
  InProgressGroups,
  MyOpenTasks,
  Source,
  TaskRow,
} from "./types";
import { loadingSource } from "./types";
import { failedSource, okSource } from "./types";

/** 任务是否"未完成" —— 完成口径就是 `done`（设计评审 §1：done 蕴含人工验收）。 */
export function isOpenTask(status: string): boolean {
  return status !== "done" && status !== "cancelled";
}

/** 容器清单里"这个名字是谁"的最小形状。 */
export interface ContainerNames {
  projects: ReadonlyArray<{ id: string; title: string }>;
  workflows: ReadonlyArray<{ id: string; title: string }>;
}

/** 未完成队列内部的先后：手上的活 → 待开工 → 被打回 → 已提交（等别人）。 */
const OPEN_TASK_ORDER: Record<string, number> = {
  in_progress: 0,
  pending: 1,
  rejected: 2,
  submitted: 3,
};

function openTaskRank(status: string): number {
  return OPEN_TASK_ORDER[status] ?? 9;
}

/** 任务 → 一行。容器名解析不出来就留 null，绝不回落到 UUID。 */
export function taskRowFrom(
  task: {
    id: string;
    title: string;
    status: string;
    project_id?: string | null;
    workflow_id?: string | null;
  },
  names: ContainerNames,
): TaskRow {
  const origin = taskOrigin(task, names.projects, names.workflows);
  return {
    id: task.id,
    title: task.title,
    status: task.status as TaskRow["status"],
    container: origin?.label ?? null,
    containerKind: origin?.kind ?? null,
  };
}

/**
 * Me 段左队列：指派给我 / 我创建且未完成的任务。
 *
 * 只取未完成：`done` 与 `cancelled` 都是"已经不用管了"。排序在同状态内按
 * `updated_at` 倒序 —— 刚动过的排在前面，这是"我接下来该干什么"最接近的
 * 近似。
 */
export function pickOpenTasks(
  tasks: ReadonlyArray<{
    id: string;
    title: string;
    status: string;
    project_id?: string | null;
    workflow_id?: string | null;
    updated_at?: string;
  }>,
  names: ContainerNames,
  limit = 5,
): MyOpenTasks {
  const open = tasks.filter((task) => isOpenTask(task.status));
  const sorted = [...open].sort((a, b) => {
    const rank = openTaskRank(a.status) - openTaskRank(b.status);
    if (rank !== 0) return rank;
    return (b.updated_at ?? "").localeCompare(a.updated_at ?? "");
  });
  return {
    rows: sorted.slice(0, limit).map((task) => taskRowFrom(task, names)),
    total: sorted.length,
  };
}

/**
 * Projects / Workflows 段：此刻在跑（`in_progress`）的任务，按容器分组。
 *
 * 一个容器一张小表 —— 卡片要回答的是"活现在压在哪儿"，不是"一共有多少
 * 项目"。所以只出现在跑任务非空的容器，按任务数倒序，同数按名字。
 */
export function groupInProgress(
  tasks: ReadonlyArray<{
    id: string;
    title: string;
    status: string;
    project_id?: string | null;
    workflow_id?: string | null;
  }>,
  names: ContainerNames,
): InProgressGroups {
  const projects = new Map<string, ContainerRow>();
  const workflows = new Map<string, ContainerRow>();
  let totalTasks = 0;

  for (const task of tasks) {
    if (task.status !== "in_progress") continue;
    totalTasks += 1;
    const row = taskRowFrom(task, names);
    const kind = task.workflow_id ? "workflow" : "project";
    const id = task.workflow_id ?? task.project_id;
    if (!id) continue;
    const bucket = kind === "workflow" ? workflows : projects;
    const existing = bucket.get(id);
    if (existing) {
      existing.tasks.push(row);
      continue;
    }
    bucket.set(id, {
      id,
      title: row.container,
      tasks: [row],
    });
  }

  return {
    projects: sortContainers(projects),
    workflows: sortContainers(workflows),
    totalTasks,
  };
}

function sortContainers(bucket: Map<string, ContainerRow>): ContainerRow[] {
  return [...bucket.values()].sort((a, b) => {
    if (b.tasks.length !== a.tasks.length) return b.tasks.length - a.tasks.length;
    return (a.title ?? a.id).localeCompare(b.title ?? b.id);
  });
}

/** bot 行要的最小 agent 形状（`AgentInfo` 的子集，测试不必造全量）。 */
export interface BotAgent {
  instance_id: string;
  name: string;
  avatar?: string | null;
  version?: string | null;
  builtin_avatar?: string | null;
}

/**
 * Bots 段的行：在干活且正在干活的排前面，然后按名字。
 *
 * `workingSince` 缺失（启动前就在干 / 重连后没看到转换）时保持 null —— 卡片
 * 只能说"在干活"，不能编一个起点。
 */
export function buildBotRows(input: {
  agents: ReadonlyArray<BotAgent>;
  /** 键存在 = 正在干活；值 null = 起点未知（见 `workingClockStore`）。 */
  workingSince: Record<string, number | null | undefined>;
  /** instance id → 全期累计 token。 */
  tokens: Record<string, Source<number> | undefined>;
  /** instance id → 本周工作时长（ms）。 */
  worked: Record<string, Source<number> | undefined>;
}): BotRow[] {
  const { agents, workingSince, tokens, worked } = input;
  return agents
    .map((agent) => {
      const working = Object.prototype.hasOwnProperty.call(workingSince, agent.instance_id);
      return {
        instanceId: agent.instance_id,
        name: agent.name,
        avatar: agent.avatar ?? null,
        version: agent.version ?? null,
        builtinAvatarId: agent.builtin_avatar ?? null,
        working,
        workingSince: working ? workingSince[agent.instance_id] ?? null : null,
        tokens: tokens[agent.instance_id] ?? loadingSource<number>(),
        workedMs: worked[agent.instance_id] ?? loadingSource<number>(),
      } satisfies BotRow;
    })
    .sort((a, b) => {
      if (a.working !== b.working) return a.working ? -1 : 1;
      return a.name.localeCompare(b.name);
    });
}

/**
 * 本周工作时长汇总：任一 bot 未知 → 整体未知。
 *
 * 三条口径纪律与 `sumTokens` 完全一致，但**不能合并**成一个泛型函数：`tokens`
 * 与 `workedMs` 是两个不同量纲的数，合起来只剩"两个 Record 求和"，加第三个
 * 数字时又得改签名；各自命名的一小段反而更耐改。
 */
export function sumWorked(rows: ReadonlyArray<BotRow>): Source<number> {
  let sum = 0;
  let loading = false;
  for (const row of rows) {
    if (row.workedMs.state === "unavailable") return failedSource<number>("partial");
    if (row.workedMs.state === "loading") loading = true;
    else sum += row.workedMs.data ?? 0;
  }
  if (loading) return loadingSource<number>();
  return okSource(sum);
}

/** token 汇总：任一 bot 未知 → 整体未知（不把 null 当 0 加）。 */
export function sumTokens(rows: ReadonlyArray<BotRow>): Source<number> {
  let sum = 0;
  let loading = false;
  for (const row of rows) {
    if (row.tokens.state === "unavailable") return failedSource<number>("partial");
    if (row.tokens.state === "loading") loading = true;
    else sum += row.tokens.data ?? 0;
  }
  if (loading) return loadingSource<number>();
  return okSource(sum);
}