/**
 * 工作台（Dashboard v2）的数据模型 —— 纯类型 + 纯构造函数，不认 HTTP、不认
 * store、不引 React。
 *
 * 三条不变式，五段卡片共用：
 *
 * 1. **每个来源一份 `Source<T>`**：取不到 ≠ 0。`state !== "ok"` 时 `data` 恒
 *    为 null，UI 只能画「—」+ 重试。把 `unavailable` 折成 0 会让"服务没起来"
 *    看起来像"今天什么都没发生"（设计评审 §3.5）——这也是 `data` 用 `null`
 *    而不是 `0` 的原因：`0` 与"未知"必须是两种类型，编译期就把它们分开。
 *
 * 2. **每个数字自带口径（`MetricScope`）**：`live`（此刻）/ `total`（全期
 *    累计）/ `today`（当天）/ `week`（本自然周，且窗口本身写在标签上：它是一
 *    个数自己声明的范围，不是顶栏替所有数字背的书）。工作台**没有**全局时间
 *    窗：bot token 是全期累计、文档是当天、工作时长是本周，混在一个窗口标签
 *    下就是撒谎（设计评审 §3.3）。
 *
 * 3. **纯派生**：分组、排序、截断都在这一层，组件只负责画，测试钉函数。
 */

import type { DocMeta, RequestStatus, UpdateRequest } from "../doc-types";
import type { TaskStatus } from "../pm-types";

// ────────────────────────────────────────────────────────────────────────────
// 来源状态
// ────────────────────────────────────────────────────────────────────────────

export type SourceState = "loading" | "ok" | "unavailable";

/** 一份来源数据 + 它自己的状态。五段各自独立，一段失败不影响其他段。 */
export interface Source<T> {
  state: SourceState;
  /** 仅 `state === "ok"` 时非 null。 */
  data: T | null;
  /** `state === "unavailable"` 时的失败原因（日志 / 提示用）。 */
  error?: string;
}

export function loadingSource<T>(): Source<T> {
  return { state: "loading", data: null };
}

export function okSource<T>(data: T): Source<T> {
  return { state: "ok", data };
}

export function failedSource<T>(error: unknown): Source<T> {
  return { state: "unavailable", data: null, error: errorText(error) };
}

/**
 * 开始重拉时把来源留在"有数据"的样子：刷新期间不要把已经画出来的数字换成
 * 「—」。只有第一次（还没有数据）才是 `loading`。
 */
export function refreshing<T>(previous: Source<T>): Source<T> {
  return previous.data !== null ? previous : loadingSource<T>();
}

function errorText(error: unknown): string {
  if (error instanceof Error) return error.message;
  return String(error);
}

/** 数字的口径 —— 卡片把它写在数字旁边，不靠全局窗口推断。 */
export type MetricScope = "live" | "total" | "today" | "week";

// ────────────────────────────────────────────────────────────────────────────
// 通用行模型
// ────────────────────────────────────────────────────────────────────────────

/** 一条任务行（Me / Projects / Workflows 三段共用）。 */
export interface TaskRow {
  id: string;
  title: string;
  status: TaskStatus;
  /** 容器显示名；查不到（列表未装载 / 容器已删）为 null —— 宁可不画，也不画 UUID。 */
  container: string | null;
  containerKind: "project" | "workflow" | null;
}

/**
 * 一个容器在窗口内的数字（`GET /stats/containers` 的一行）。
 *
 * 与 `tasks` 并列而不是合并：一个是"此刻有哪些卡在跑"，一个是"这个窗口内
 * 完成了多少"。同一个容器可能窗口内完成 5 个、此刻一个都没在跑。
 */
export interface ContainerWindowStat {
  done: number;
  submitted: number;
  rejected: number;
  /**
   * 此刻未结束的任务数。**不属于窗口口径**，所以历史卡不渲染它 —— 一张卡
   * 只讲一个时间尺度，"本周完成 N · 此刻在途 M"读起来像两个数可以相加。
   */
  open: number;
}

/** 一个容器（项目 / 工作流）+ 它此刻在跑的任务 + 窗口内的数字。 */
export interface ContainerRow {
  id: string;
  /** 容器显示名；名字还没装载出来时为 null（UI 画「…」而不是 UUID）。 */
  title: string | null;
  tasks: TaskRow[];
  /** 窗口内数字；统计拉不到 / 这个容器一条都没有时为 null（画「—」）。 */
  window: ContainerWindowStat | null;
}

// ────────────────────────────────────────────────────────────────────────────
// 各段的数据形状
// ────────────────────────────────────────────────────────────────────────────

/** Me 段左队列：指派给我且未完成的任务。 */
export interface MyOpenTasks {
  rows: TaskRow[];
  /** 完整条数（`rows` 可能被截断到 `limit`）。 */
  total: number;
}

/** Projects / Workflows 段：此刻在跑的任务，按容器分组。 */
export interface InProgressGroups {
  projects: ContainerRow[];
  workflows: ContainerRow[];
  /** 在跑任务总数（含没有容器归属的那些）。 */
  totalTasks: number;
}

/** Bots 段：一只 bot 的一行。 */
export interface BotRow {
  instanceId: string;
  name: string;
  avatar: string | null;
  /** 包版本 —— 头像 URL 的 cache-bust 参数（重装同 id 换图时才刷新）。 */
  version: string | null;
  /** manifest 声明的内置头像 id（没有自定义头像时的兜底）。 */
  builtinAvatarId: string | null;
  /** 此刻是否在干活（任一 session 处于 processing 相位）。 */
  working: boolean;
  /** 本次开始干活的时刻（ms）；null = 不知道起点（启动前就在干 / 刚重连）。 */
  workingSince: number | null;
  /** 全期累计 token。`unavailable` = 这个 bot 的统计拉不到，不是 0。 */
  tokens: Source<number>;
  /**
   * 本自然周（调用方本地时区）的实际工作毫秒数，来自 Runtime 的工作时长
   * 账本。`unavailable` = 拉不到，同样不是 0 —— 与 `working`/`workingSince`
   * 的区别是口径：那两个是"此刻在不在干"，这个是"这一周干了多久"。
   */
  workedMs: Source<number>;
}

/** Docs 段：今天改过的文档。 */
export interface DocRow {
  docId: string;
  path: string;
  name: string;
  /** RFC 3339 */
  updatedAt: string;
  ext: string | null;
}

/** Docs 段：待审阅的文档提交。 */
export interface DocRequestRow {
  requestId: string;
  docId: string;
  path: string;
  submittedBy: string;
  /** RFC 3339 */
  createdAt: string;
}

/** 从一条文档库条目投影出一行。 */
export function docRowFromMeta(meta: DocMeta, path: string): DocRow {
  return {
    docId: meta.doc_id,
    path,
    name: meta.name,
    updatedAt: meta.updated_at,
    ext: meta.ext ?? null,
  };
}

/** 从一条待审请求投影出一行。 */
export function docRequestRowFrom(request: UpdateRequest): DocRequestRow {
  return {
    requestId: request.request_id,
    docId: request.doc_id,
    path: request.path,
    submittedBy: request.submitted_by,
    createdAt: request.created_at,
  };
}

/** 只看 pending 的审阅请求（服务端也能过滤，这里再钉一次口径）。 */
export function isPendingRequest(status: RequestStatus): boolean {
  return status === "pending";
}