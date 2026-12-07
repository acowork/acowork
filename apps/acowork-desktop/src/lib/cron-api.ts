/**
 * Cron（定时任务）REST 客户端 — 对齐 `core/acowork-gateway/src/http/cron_api.rs`。
 *
 * 路径：`{gw}/api/agents/{instance_id}/cron[/{cron_id}]`。键是**实例身份**
 * （ADR-073），所以调用方传 `selectedAgentId`，不是包 id。
 *
 * 服务端回答的是「输入 + 投影」：`next_run_at` 是读时算出来的，`last_run_at`
 * / `run_count` 是调度器自己记的账。UI 只做展示，不在前端重算 cron ——
 * 两套匹配逻辑必然漂移，而漂移的表现是「界面说 9:00，实际 17:00 才跑」。
 */

import { getGatewayUrl } from "./config";

export interface CronEntry {
  id: string;
  agent_id: string;
  schedule: string;
  action: string;
  params: Record<string, unknown>;
  enabled: boolean;
  /** RFC3339；null = 不会再触发（暂停 / 用完 max_runs / 已过期）。 */
  next_run_at: string | null;
  /** RFC3339，上次真正触发的时间。 */
  last_run_at: string | null;
  run_count: number;
  max_runs: number | null;
  /** Unix 毫秒。 */
  expires_at: number | null;
}

export interface CreateCronInput {
  schedule: string;
  action: string;
  params?: Record<string, unknown>;
  enabled?: boolean;
  max_runs?: number | null;
  /** `"local"` = Gateway 宿主的本地时区（Desktop 一律用它）。 */
  timezone?: string;
}

export interface UpdateCronInput {
  schedule?: string;
  action?: string;
  params?: Record<string, unknown>;
  enabled?: boolean;
}

export class CronApiError extends Error {
  readonly status: number;

  constructor(status: number, message: string) {
    super(message);
    this.name = "CronApiError";
    this.status = status;
  }
}

async function request<T>(
  agentId: string,
  path: string,
  init?: RequestInit,
): Promise<T> {
  const res = await fetch(
    `${getGatewayUrl()}/api/agents/${encodeURIComponent(agentId)}/cron${path}`,
    {
      ...init,
      headers: {
        ...(init?.body ? { "Content-Type": "application/json" } : {}),
        ...(init?.headers as Record<string, string> | undefined),
      },
    },
  );
  if (!res.ok) {
    let message = `HTTP ${res.status}`;
    try {
      const body = (await res.json()) as { error?: string };
      message = body.error ?? message;
    } catch {
      // 非 JSON（例如网关整体不可用时的空 502），保留状态码文案
    }
    throw new CronApiError(res.status, message);
  }
  return (await res.json()) as T;
}

export async function listCrons(agentId: string): Promise<CronEntry[]> {
  const body = await request<{ agent_id: string; entries: CronEntry[] }>(
    agentId,
    "",
  );
  return body.entries ?? [];
}

/**
 * 新建一条定时任务。
 *
 * `timezone: "local"` 是默认值而非可选项：用户写 `0 9 * * *` 指的是他自己的
 * 9 点。把它留空会让服务端按 UTC 解释 —— 在东八区就是"每天 17:00 跑"，
 * 而界面上写着 9:00。
 */
export function createCron(agentId: string, input: CreateCronInput) {
  return request<CronEntry>(agentId, "", {
    method: "POST",
    body: JSON.stringify({ timezone: "local", ...input }),
  });
}

export function updateCron(
  agentId: string,
  cronId: string,
  input: UpdateCronInput,
) {
  return request<CronEntry>(agentId, `/${encodeURIComponent(cronId)}`, {
    method: "PATCH",
    body: JSON.stringify(input),
  });
}

export async function deleteCron(agentId: string, cronId: string): Promise<void> {
  await request<{ message: string }>(agentId, `/${encodeURIComponent(cronId)}`, {
    method: "DELETE",
  });
}

/** 5 段 cron 的常见档位 —— 表单里当预设用，用户仍可手写任意表达式。 */
export const CRON_PRESETS: { value: string; key: string }[] = [
  { value: "0 9 * * *", key: "daily9" },
  { value: "0 * * * *", key: "hourly" },
  { value: "*/15 * * * *", key: "quarterly" },
  { value: "0 9 * * 1-5", key: "weekdays9" },
  { value: "0 9 * * 1", key: "weeklyMon" },
];