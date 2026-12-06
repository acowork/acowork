/**
 * 工作台的「bot 现在干了多久」—— 一个常驻的状态时钟。
 *
 * ## 为什么不是组件自己记时间
 *
 * 会话状态是**全局**的：MQTT `session_state` → `chatStore.agentStates`，与哪个
 * 视图在屏幕上无关。如果时长从 dashboard 挂载那刻开始记，一个人先在聊天里用
 * 了 40 分钟再来看工作台，就会看到「刚刚开始」。所以记账口必须是常驻的
 * zustand 订阅（与 `agentInboxStore` 同一个套路），而不是一个 `useEffect`。
 *
 * ## 口径
 *
 * 设计评审 §7.1：working = 会话状态不在 `idle`（`isProcessing`），只算
 * **bot 级**（任一 session 在 processing 即算在干活），idle 段不计。
 * 起点只有两种：观察到的 idle → working 转换（记为当时时刻），或"我已经在
 * 干活了但我不知道什么时候开始的"（记为 `null`，卡片只显示"在干活"，不编
 * 时间）。
 *
 * ## 边界
 *
 * 这是**实时**口径：它只在进程活着时积累，重启即清零 —— 历史工作时长需要
 * Runtime 侧落盘（设计评审 §7.4-A，P2），不在这里假装。
 */

import { create } from "zustand";
import { isProcessing } from "../lib/types";
import { useChatStore } from "./chatStore";

/** 时长文案的刷新节奏：分钟级数字，半分钟一刷足够。 */
const TICK_MS = 30_000;

interface WorkingClockState {
  /**
   * agent instance id → 本次开始干活的时刻（ms）。
   * **键存在 = 正在干活**；值 `null` = 在干活但起点未知（启动前就在干）。
   */
  workingSince: Record<string, number | null>;
  /** 用于时长文案定期重算，与 `workingSince` 无关。 */
  now: number;
}

export const useWorkingClockStore = create<WorkingClockState>(() => ({
  workingSince: seedFromCurrentState(),
  now: Date.now(),
}));

/** 订阅时可能已经有 bot 在干活（本模块晚于聊天装载）→ 起点记为未知。 */
function seedFromCurrentState(): Record<string, number | null> {
  const out: Record<string, number | null> = {};
  const state = useChatStore.getState();
  for (const agentId of workingAgents(state.agentStates)) out[agentId] = null;
  return out;
}

function workingAgents(
  agentStates: Record<string, { sessionStates?: Record<string, { sessionStatus?: unknown }> }>,
): string[] {
  const out: string[] = [];
  for (const [agentId, agent] of Object.entries(agentStates ?? {})) {
    const sessions = agent?.sessionStates ?? {};
    for (const session of Object.values(sessions)) {
      if (isProcessing(session?.sessionStatus as never)) {
        out.push(agentId);
        break;
      }
    }
  }
  return out;
}

let ticker: ReturnType<typeof setInterval> | null = null;

function syncTicker(anyWorking: boolean): void {
  if (anyWorking && ticker === null) {
    ticker = setInterval(() => {
      useWorkingClockStore.setState({ now: Date.now() });
    }, TICK_MS);
    // Node/测试环境里 interval 不该把进程钉住。
    (ticker as unknown as { unref?: () => void }).unref?.();
  } else if (!anyWorking && ticker !== null) {
    clearInterval(ticker);
    ticker = null;
  }
}

useChatStore.subscribe((state, prev) => {
  const before = new Set(workingAgents(prev.agentStates));
  const after = workingAgents(state.agentStates);
  const current = useWorkingClockStore.getState().workingSince;

  let changed = false;
  const next: Record<string, number | null> = { ...current };
  const now = Date.now();
  for (const agentId of after) {
    if (before.has(agentId) || agentId in next) continue;
    next[agentId] = now;
    changed = true;
  }
  const stillWorking = new Set(after);
  for (const agentId of Object.keys(next)) {
    if (!stillWorking.has(agentId)) {
      delete next[agentId];
      changed = true;
    }
  }
  if (!changed) {
    syncTicker(after.length > 0);
    return;
  }
  useWorkingClockStore.setState({ workingSince: next, now });
  syncTicker(after.length > 0);
});

/** 测试与"换账号 / 断开重连"场景用：把时钟清空重来。 */
export function resetWorkingClock(): void {
  useWorkingClockStore.setState({ workingSince: {}, now: Date.now() });
  syncTicker(false);
}