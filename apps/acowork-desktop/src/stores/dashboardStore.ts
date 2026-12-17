/**
 * 工作台（Dashboard v2）的聚合层 —— 五段卡片唯一的取数口。
 *
 * ## 这一层负责什么
 *
 * 只负责**拿数据 + 记状态**：把 acowork-pm / acowork-doc / runtime 三个来源的
 * 碎片装进各自的 `Source<T>`，带上新鲜度窗口与单飞（同一份数据不并发拉两次）。
 * 它**不做**分组、排序、截断 —— 那些是 `lib/dashboard/*` 的纯函数，组件按当前
 * 容器名单现算，于是容器改名不需要重新取数。
 *
 * ## 为什么不合并成一个请求
 *
 * 三个服务各在各的进程里，没有跨服务视图，也没有任何一个服务能给出它
 * （设计文档 §1.3）。所以聚合点在桌面端，但**每个来源保留自己的状态**：
 * doc 服务挂了不该让 Me 段变成错误态，这正是 `Source<T>` 存在的理由。
 *
 * ## 新鲜度
 *
 * PM 侧没有 MQTT 门铃（只有 doc 有 `acowork/doc/tree/changed`），所以实时段靠
 * 短窗口复用而不是事件：审批 10s（沿用 `approvalStore` 自己的窗口），任务
 * 30s，文档 60s（要遍历目录树，最贵），统计 60s（服务端一次聚合），
 * token 5min（全期累计，变化慢）。
 */

import { create } from "zustand";
import { walkRecentDocs, type RecentDocsResult } from "../lib/dashboard/docsRecent";
import { sumTokenStats } from "../lib/dashboard/tokens";
import {
  failedSource,
  loadingSource,
  okSource,
  refreshing,
  type Source,
} from "../lib/dashboard/types";
import * as docApi from "../lib/doc-api";
import type { UpdateRequest } from "../lib/doc-types";
import { log } from "../lib/logger";
import * as pmApi from "../lib/pm-api";
import type {
  PmContainerGroup,
  PmContainerStats,
  PmStatsWindow,
  PmTaskResponse,
  PmTaskStats,
} from "../lib/pm-types";
import { fetchAgentTokenStats } from "../lib/tokenStats";
import { fetchAgentWorkingStats } from "../lib/workingStats";
import { mergeIfChanged } from "../lib/identityPatch";
import { PM_TASKS_REVIEWED } from "../lib/pm-events";
import { usePmApprovalStore } from "./pm/approvalStore";

/** 每一份来源的复用窗口（ms）。 */
const TTL = {
  approvals: 10_000,
  myTasks: 30_000,
  inProgress: 30_000,
  docRequests: 60_000,
  recentDocs: 60_000,
  tokens: 5 * 60_000,
  /** 本周工作时长：一次区间聚合，一分钟内的重复拉取没有信息量。 */
  worked: 60_000,
  /** 服务端聚合，一次 GROUP BY；窗口内的数变化不比任务列表快。 */
  stats: 60_000,
} as const;

type SourceKey = keyof typeof TTL;

interface LoadOptions {
  /** 忽略复用窗口与在途请求，强制重拉（卡片的「重试」按钮）。 */
  force?: boolean;
}

interface DashboardState {
  /** 待我审批（跨容器，按生效审批人过滤，口径在 `approvalStore`）。 */
  approvals: Source<PmTaskResponse[]>;
  /** 指派给我且未完成的任务（原始数据，分组/排序在视图层现算）。 */
  myTasks: Source<PmTaskResponse[]>;
  /** 此刻在跑的任务（跨容器，一份数据两个截面：项目 / 工作流）。 */
  inProgress: Source<PmTaskResponse[]>;
  /** agent instance id → 全期累计 token。 */
  tokens: Record<string, Source<number>>;
  /** agent instance id → 本自然周工作时长（ms，Runtime 账本）。 */
  worked: Record<string, Source<number>>;
  /** 待审阅的文档提交（doc 服务）。 */
  docRequests: Source<UpdateRequest[]>;
  /** 今天改过的文档（需要遍历目录树，见 `docsRecent.ts`）。 */
  recentDocs: Source<RecentDocsResult>;
  /**
   * 我这一侧的任务统计（服务端聚合）：窗口内的完成情况 + 此刻在途。
   *
   * 与 `myTasks` 并存不是重复：`myTasks` 是"逐条可点的清单"，`stats` 是
   * "窗口内的数"。前者能数出此刻未完成几个，数不出"上周完成了几个"——
   * 已完成的卡早就不在 `?assignee=` 的未完成集合里了。
   */
  stats: Source<PmTaskStats>;
  /** `stats` 当前对应的窗口 —— 卡片标题要照着它写。 */
  statsWindow: PmStatsWindow;
  /**
   * 每个项目 / 每个工作流的窗口内数字（服务端一次 `GROUP BY` 的横截面）。
   *
   * 与 `inProgress` 两回事：那是"此刻有哪些任务在跑"（逐条可点），这是
   * "这些容器在窗口内完成了多少"。前者答不了后者 —— 已完成的卡早就离开了
   * `status=in_progress`。
   */
  projectStats: Source<PmContainerStats>;
  workflowStats: Source<PmContainerStats>;

  loadApprovals: (actorId: string, options?: LoadOptions) => Promise<void>;
  loadMyTasks: (actorId: string, options?: LoadOptions) => Promise<void>;
  loadInProgress: (options?: LoadOptions) => Promise<void>;
  loadTokens: (instanceIds: string[], options?: LoadOptions) => Promise<void>;
  loadWorked: (instanceIds: string[], options?: LoadOptions) => Promise<void>;
  loadDocRequests: (options?: LoadOptions) => Promise<void>;
  loadRecentDocs: (options?: LoadOptions) => Promise<void>;
  loadStats: (
    actorId: string,
    window: PmStatsWindow,
    options?: LoadOptions,
  ) => Promise<void>;
  /** 容器横截面统计：Projects / Workflows 段的窗口内历史卡。 */
  loadContainerStats: (
    group: PmContainerGroup,
    window: PmStatsWindow,
    options?: LoadOptions,
  ) => Promise<void>;
  /** 审批通过 / 驳回（转给 `approvalStore` 的动作，那份数据由它维护）。 */
  review: (taskId: string, approved: boolean, comment?: string) => Promise<boolean>;
  /** 登出 / 换账号：所有来源回到"未取到"，不给下一个人看上一个的数字。 */
  reset: () => void;
}

/** 新鲜度与单飞放模块级：它们不是渲染状态，进 store 只会多几次重渲染。 */
const updatedAt: Partial<Record<SourceKey, number>> = {};
const tokenUpdatedAt: Record<string, number> = {};
const workedUpdatedAt: Record<string, number> = {};
/** `stats` 的缓存按 `actor:window` 分开：换窗口就是另一份数据。 */
const statsUpdatedAt: Record<string, number> = {};
/** 最近一次请求的 stats 键；一个过期请求回来时不能覆盖新窗口的数字。 */
let statsKeyInFlight = "";
/** 容器横截面同样按 `group:window` 键缓存并守卫：换窗口就是另一份数据。 */
const containerUpdatedAt: Record<string, number> = {};
const containerKeyInFlight: Record<PmContainerGroup, string> = {
  projects: "",
  workflows: "",
};
const inflight = new Map<string, Promise<void>>();
/**
 * 上一次取数用的 actor —— 审批之后要按同一个人重拉统计与待办。
 * 记在模块级：它是"谁在看"的身份，不是渲染状态。
 */
let lastActorId = "";

function isFresh(at: number | undefined, ttl: number, options?: LoadOptions): boolean {
  if (options?.force) return false;
  if (at === undefined) return false;
  return Date.now() - at < ttl;
}

function markFresh(key: SourceKey): void {
  updatedAt[key] = Date.now();
}

/**
 * 单飞：同一份来源的并发请求合并成一次。第二个调用者拿到的是同一个
 * Promise，于是"两个组件同时挂载"不会打出两倍请求。
 */
function single(key: string, run: () => Promise<void>): Promise<void> {
  const existing = inflight.get(key);
  if (existing) return existing;
  const promise = run().finally(() => inflight.delete(key));
  inflight.set(key, promise);
  return promise;
}

export const useDashboardStore = create<DashboardState>((set) => ({
  approvals: loadingSource<PmTaskResponse[]>(),
  myTasks: loadingSource<PmTaskResponse[]>(),
  inProgress: loadingSource<PmTaskResponse[]>(),
  tokens: {},
  worked: {},
  docRequests: loadingSource<UpdateRequest[]>(),
  recentDocs: loadingSource<RecentDocsResult>(),
  stats: loadingSource<PmTaskStats>(),
  statsWindow: "week",
  projectStats: loadingSource<PmContainerStats>(),
  workflowStats: loadingSource<PmContainerStats>(),

  /**
   * 审批清单的真实来源是 `approvalStore`（它有自己的缓存窗口与在途合并），
   * 这里只把它当前的状态投影成 `Source` —— 不复制它的网络逻辑，也不让卡片
   * 直接依赖那个 store。
   */
  loadApprovals: async (actorId, options) => {
    lastActorId = actorId;
    if (isFresh(updatedAt.approvals, TTL.approvals, options)) return;
    return single("approvals", async () => {
      set((state) => ({ approvals: refreshing(state.approvals) }));
      try {
        await usePmApprovalStore.getState().load(actorId, { silent: true });
        const after = usePmApprovalStore.getState();
        if (after.error) {
          set({ approvals: failedSource<PmTaskResponse[]>(after.error) });
          return;
        }
        markFresh("approvals");
        // A review may have already dropped rows from the dashboard projection
        // while this fetch was in flight. Prefer that shorter local list when
        // it is a subset of the incoming snapshot — never resurrect a card
        // the user just approved.
        set((state) => {
          const local = state.approvals.data;
          const incoming = after.approvals;
          const keepLocal =
            local !== null &&
            local.length < incoming.length &&
            local.every((t) => incoming.some((x) => x.id === t.id));
          return { approvals: okSource(keepLocal ? local : incoming) };
        });
      } catch (e) {
        log.warn("[dashboard] approvals:", e);
        set({ approvals: failedSource<PmTaskResponse[]>(e) });
      }
    });
  },

  loadMyTasks: async (actorId, options) => {
    lastActorId = actorId;
    if (isFresh(updatedAt.myTasks, TTL.myTasks, options)) return;
    return single("myTasks", async () => {
      set((state) => ({ myTasks: refreshing(state.myTasks) }));
      try {
        const tasks = await pmApi.listAssignedTasks(actorId);
        markFresh("myTasks");
        set({ myTasks: okSource(tasks) });
      } catch (e) {
        log.warn("[dashboard] myTasks:", e);
        set({ myTasks: failedSource<PmTaskResponse[]>(e) });
      }
    });
  },

  loadInProgress: async (options) => {
    if (isFresh(updatedAt.inProgress, TTL.inProgress, options)) return;
    return single("inProgress", async () => {
      set((state) => ({ inProgress: refreshing(state.inProgress) }));
      try {
        // Live containers = work in flight OR waiting on human review.
        // Submitted-only workflows used to vanish from「正在运行」because
        // this feed was in_progress-only.
        const [running, submitted] = await Promise.all([
          pmApi.listTasksByStatus("in_progress"),
          pmApi.listTasksByStatus("submitted"),
        ]);
        const seen = new Set<string>();
        const tasks: PmTaskResponse[] = [];
        for (const task of [...running, ...submitted]) {
          if (seen.has(task.id)) continue;
          seen.add(task.id);
          tasks.push(task);
        }
        markFresh("inProgress");
        set({ inProgress: okSource(tasks) });
      } catch (e) {
        log.warn("[dashboard] inProgress:", e);
        set({ inProgress: failedSource<PmTaskResponse[]>(e) });
      }
    });
  },

  /**
   * 每只 bot 各自有窗口：一只 bot 拉失败不该让其他 bot 的数字重新拉一遍，
   * 也不该把它们一起置为未知。
   */
  loadTokens: async (instanceIds, options) => {
    const ids = [...new Set(instanceIds.filter(Boolean))];
    const targets = ids.filter(
      (id) =>
        !inflight.has(`token:${id}`) &&
        !isFresh(tokenUpdatedAt[id], TTL.tokens, options),
    );
    if (targets.length === 0) return;
    await Promise.all(
      targets.map((id) =>
        single(`token:${id}`, async () => {
          const stats = await fetchAgentTokenStats(id).catch(() => null);
          const source = sumTokenStats(stats);
          if (source.state === "ok") tokenUpdatedAt[id] = Date.now();
          set((state) => ({ tokens: { ...state.tokens, [id]: source } }));
        }),
      ),
    );
  },

  /**
   * 本周工作时长，与 `loadTokens` 同一套"每只 bot 各自有窗口"的纪律：一只
   * 拉失败不该让其他 bot 重新拉，也不该把它们置为未知。
   */
  loadWorked: async (instanceIds, options) => {
    const ids = [...new Set(instanceIds.filter(Boolean))];
    const targets = ids.filter(
      (id) =>
        !inflight.has(`worked:${id}`) &&
        !isFresh(workedUpdatedAt[id], TTL.worked, options),
    );
    if (targets.length === 0) return;
    await Promise.all(
      targets.map((id) =>
        single(`worked:${id}`, async () => {
          const stats = await fetchAgentWorkingStats(id, "week").catch(() => null);
          // `null` = 拉不到（服务没起 / Runtime 没有账本），是"未知"而不是
          // "0 小时"；只有真的拿到数字才算取到。
          const source: Source<number> =
            stats === null ? failedSource<number>("working-stats unavailable") : okSource(stats.total_ms);
          if (source.state === "ok") workedUpdatedAt[id] = Date.now();
          set((state) => ({ worked: { ...state.worked, [id]: source } }));
        }),
      ),
    );
  },

  loadDocRequests: async (options) => {
    if (isFresh(updatedAt.docRequests, TTL.docRequests, options)) return;
    return single("docRequests", async () => {
      set((state) => ({ docRequests: refreshing(state.docRequests) }));
      try {
        const requests = await docApi.listRequests("pending");
        markFresh("docRequests");
        set({ docRequests: okSource(requests) });
      } catch (e) {
        log.warn("[dashboard] docRequests:", e);
        set({ docRequests: failedSource<UpdateRequest[]>(e) });
      }
    });
  },

  /**
   * 今天改过的文档：doc 服务没有跨库列表出口，只能按库根往下走一遍（见
   * `docsRecent.ts` 的口径与上限）。库根那一层失败 = 整个来源 unavailable；
   * 子树失败只让结果变少，不把卡片打成错误态。
   */
  loadRecentDocs: async (options) => {
    if (isFresh(updatedAt.recentDocs, TTL.recentDocs, options)) return;
    return single("recentDocs", async () => {
      set((state) => ({ recentDocs: refreshing(state.recentDocs) }));
      try {
        const libraries = await docApi.listLibraries();
        const roots = libraries.map((lib) => lib.dir_id);
        const result = await walkRecentDocs(docApi.getTree, roots, Date.now());
        markFresh("recentDocs");
        set({ recentDocs: okSource(result) });
      } catch (e) {
        log.warn("[dashboard] recentDocs:", e);
        set({ recentDocs: failedSource<RecentDocsResult>(e) });
      }
    });
  },

  /**
   * 我这一侧的统计。失败**不**折成 0：那会让人以为这周什么都没完成。
   *
   * 键里带窗口：切窗口 = 换一份数据，不能命中上一份的缓存；同时一个晚到的
   * 旧窗口响应不能覆盖新窗口的数字（`statsKeyInFlight` 守卫）。
   */
  loadStats: async (actorId, window, options) => {
    if (!actorId) return;
    const key = `${actorId}:${window}`;
    if (isFresh(statsUpdatedAt[key], TTL.stats, options)) return;
    return single(`stats:${key}`, async () => {
      statsKeyInFlight = key;
      set((state) => ({ stats: refreshing(state.stats), statsWindow: window }));
      try {
        const stats = await pmApi.taskStats({
          scope: "assignee",
          scopeId: actorId,
          window,
        });
        if (statsKeyInFlight !== key) return;
        statsUpdatedAt[key] = Date.now();
        set({ stats: okSource(stats), statsWindow: window });
      } catch (e) {
        if (statsKeyInFlight !== key) return;
        log.warn("[dashboard] stats:", e);
        set({ stats: failedSource<PmTaskStats>(e), statsWindow: window });
      }
    });
  },

  /**
   * 容器横截面。两个分组各自一份 `Source`：工作流统计挂了不该让项目卡变
   * 错误态（与五段各自独立是同一条纪律）。
   *
   * 晚到的旧窗口响应不能覆盖新窗口的数字（`containerKeyInFlight` 守卫）；
   * 失败**不**折成 0 —— 0 完成与"拉不到"是两件事。
   */
  loadContainerStats: async (group, window, options) => {
    const key = `${group}:${window}`;
    if (isFresh(containerUpdatedAt[key], TTL.stats, options)) return;
    return single(`containers:${key}`, async () => {
      containerKeyInFlight[group] = key;
      const slot = group === "projects" ? "projectStats" : "workflowStats";
      set((state) => ({ [slot]: refreshing(state[slot]) }));
      try {
        const stats = await pmApi.containerStats({ group, window });
        if (containerKeyInFlight[group] !== key) return;
        containerUpdatedAt[key] = Date.now();
        set({ [slot]: okSource(stats) });
      } catch (e) {
        if (containerKeyInFlight[group] !== key) return;
        log.warn(`[dashboard] containerStats(${group}):`, e);
        set({ [slot]: failedSource<PmContainerStats>(e) });
      }
    });
  },

  review: async (taskId, approved, comment) => {
    // 唯一的动作门：服务端接受后 `approvalStore.drop` 划掉这张卡（dashboard
    // 的审批卡与侧栏红点立刻跟上），「有人批完了」的门铃由 pm-api 广播，
    // dashboard 靠它重拉被这次审批挪动的其它卡。
    return usePmApprovalStore.getState().review(taskId, approved, comment);
  },

  reset: () => {
    for (const key of Object.keys(updatedAt) as SourceKey[]) delete updatedAt[key];
    // 换人了：上一次那个 actor 的统计不能留着刷给下一个人。
    lastActorId = "";
    for (const id of Object.keys(tokenUpdatedAt)) delete tokenUpdatedAt[id];
    for (const id of Object.keys(workedUpdatedAt)) delete workedUpdatedAt[id];
    for (const key of Object.keys(statsUpdatedAt)) delete statsUpdatedAt[key];
    for (const key of Object.keys(containerUpdatedAt)) delete containerUpdatedAt[key];
    containerKeyInFlight.projects = "";
    containerKeyInFlight.workflows = "";
    statsKeyInFlight = "";
    inflight.clear();
    set({
      approvals: loadingSource<PmTaskResponse[]>(),
      myTasks: loadingSource<PmTaskResponse[]>(),
      inProgress: loadingSource<PmTaskResponse[]>(),
      tokens: {},
      docRequests: loadingSource<UpdateRequest[]>(),
      recentDocs: loadingSource<RecentDocsResult>(),
      stats: loadingSource<PmTaskStats>(),
      statsWindow: "week",
    });
  },
}));

/**
 * dashboard 的「待我审批」是 `approvalStore` 的投影 —— 任何一扇审批门（看板
 * 卡片、任务弹窗、dashboard 自己的卡片）划掉一张卡，这里立刻跟上，不用等
 * 下一次取数或切换界面。
 */
usePmApprovalStore.subscribe((state, prev) => {
  if (state.approvals === prev.approvals) return;
  const current = useDashboardStore.getState().approvals;
  // 只在已经画过清单的时候投影：还没取过数（loading）或取数失败时，别用
  // 一份可能不完整的清单盖掉「—」与重试按钮。
  if (current.data === null) return;
  // 内容没变就不换身份（AGENTS：identity-preserving store updates）——
  // 否则每次重新取数都会让整张 dashboard 重画一遍。
  useDashboardStore.setState((s) => {
    const next = mergeIfChanged(s.approvals, { state: "ok", data: state.approvals });
    return next === s.approvals ? s : { approvals: next };
  });
});

/**
 * 「有人批完了」→ 重拉被这次审批挪动的卡片：完成 / 提交统计、我的待办、
 * 此刻在跑（工作流卡的「等你验收」红点）、容器本周的横截面。
 *
 * 门铃挂在 `pmApi.reviewTask` 上（见 `pm-api.ts`）—— 那是审批唯一的出口，
 * 以后再多一个审批入口也会被听见，不必在这里登记。
 *
 * 批量批准会连着响很多次门铃，所以刷新是合并的：一次突发只重拉一轮，
 * 而不是 N 张卡 × N 轮请求。
 */
const REVIEW_REFRESH_DELAY_MS = 250;
let reviewRefreshTimer: ReturnType<typeof setTimeout> | null = null;

function scheduleRefreshAfterReview(): void {
  if (reviewRefreshTimer !== null) clearTimeout(reviewRefreshTimer);
  reviewRefreshTimer = setTimeout(() => {
    reviewRefreshTimer = null;
    void refreshAfterReview();
  }, REVIEW_REFRESH_DELAY_MS);
}

async function refreshAfterReview(): Promise<void> {
  const store = useDashboardStore.getState();
  const actor = lastActorId;
  // 还没取过数（dashboard 没开过 / 已登出）：没有谁的数字要刷新。
  if (!actor) return;
  await Promise.all([
    store.loadStats(actor, store.statsWindow, { force: true }),
    store.loadMyTasks(actor, { force: true }),
    store.loadInProgress({ force: true }),
    // 容器横截面：审批把一张卡翻成 done，容器本周的完成数也跟着变。
    store.loadContainerStats("projects", store.statsWindow, { force: true }),
    store.loadContainerStats("workflows", store.statsWindow, { force: true }),
  ]);
}

window.addEventListener(PM_TASKS_REVIEWED, scheduleRefreshAfterReview);

