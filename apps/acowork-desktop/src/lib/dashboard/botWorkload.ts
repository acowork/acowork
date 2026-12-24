/**
 * Dashboard「Bot workload」卡的数据层 —— 服务端聚合 + 分页，一页一个请求。
 *
 * 数据链路：每只 Runtime 每 60s 通过 MQTT 上报自己的用量快照
 * （`acowork/agents/{id}/workload`），Gateway 订阅并缓存，
 * `GET /api/dashboard/bot-workload?page=N` 只在缓存上排序切片。浏览器**不再**
 * 按 bot 逐个拉 token / 工时 —— 300 只 bot 曾经是一次打开 600 个请求。
 *
 * 口径：
 * - 只有上报过、且调用方看得见的 bot 才在排行里（没上报的不是 0，是不在）；
 * - 排序、页数、合计都由服务端算好，翻页不会改变合计。
 */
import { getGatewayUrl } from "../config";
import { with503Retry } from "../httpRetry";
import { log } from "../logger";

/** 一页 20 行 —— 与卡片图例一屏的量，也是服务端的默认值。 */
export const BOT_WORKLOAD_PAGE_SIZE = 20;

/** 排行里的一只 bot。 */
export interface BotWorkloadRow {
  instanceId: string;
  /** 全期累计 token（input + output）。 */
  tokens: number;
  /** 本自然周工作时长（ms）。 */
  workedMs: number;
}

/** 加了本地名字的一行 —— 服务端只给 id，名字本来就在 agent store 里。 */
export interface BotLegendRow extends BotWorkloadRow {
  name: string;
}

/** 服务端算好的一页。 */
export interface BotWorkloadPage {
  page: number;
  pageSize: number;
  pageCount: number;
  /** 参与排行的 bot 总数（所有页）。 */
  total: number;
  /** 全部 bot 的累计 token 合计（饼图「其他」那一片要的总量）。 */
  totalTokens: number;
  totalWorkedMs: number;
  rows: BotWorkloadRow[];
}

/**
 * 给排行行配上本地名字。服务端只给 instance_id（名字是 agent store 的事）。
 * 查不到名字的（刚卸载 / 还没同步到）退回 id —— 绝不把这一行藏起来：数字
 * 是真的，只是名字暂时不知道。
 */
export function legendRows(
  rows: ReadonlyArray<BotWorkloadRow>,
  names: Readonly<Record<string, string>>,
): BotLegendRow[] {
  return rows.map((row) => ({
    ...row,
    name: names[row.instanceId] ?? row.instanceId,
  }));
}

interface WireRow {
  instance_id: string;
  tokens: number;
  worked_ms: number;
}

interface WirePage {
  page: number;
  page_size: number;
  page_count: number;
  total: number;
  total_tokens: number;
  total_worked_ms: number;
  rows?: WireRow[];
}

/** 拉一页排行；失败返回 `null`（卡片画「—」+ 重试，不弹错）。 */
export async function fetchBotWorkload(
  page: number,
  pageSize: number = BOT_WORKLOAD_PAGE_SIZE,
): Promise<BotWorkloadPage | null> {
  try {
    const query = `page=${page}&page_size=${pageSize}`;
    const resp = await with503Retry(
      () => fetch(`${getGatewayUrl()}/api/dashboard/bot-workload?${query}`),
      { tag: `fetchBotWorkload(${page})`, logger: log },
    );
    if (!resp.ok) return null;
    const raw = (await resp.json()) as WirePage;
    return {
      page: raw.page,
      pageSize: raw.page_size,
      pageCount: raw.page_count,
      total: raw.total,
      totalTokens: raw.total_tokens,
      totalWorkedMs: raw.total_worked_ms,
      rows: (raw.rows ?? []).map((r) => ({
        instanceId: r.instance_id,
        tokens: r.tokens,
        workedMs: r.worked_ms,
      })),
    };
  } catch (e) {
    log.warn(`fetchBotWorkload failed: ${String(e)}`);
    return null;
  }
}
