/**
 * PM 的门铃名 —— 独立成文件，因为「审批已完成」是一条**跨层**的契约：
 * API 层（`pm-api.ts`）在服务端接受后广播它，store 层（`dashboardStore`）
 * 靠它知道该重读哪几份数据，组件层（`usePendingReviewCount`）靠它重读红点。
 *
 * 为什么不住在 `pm-api.ts` 里：那一层在测试里经常被整体 mock（`vi.mock`），
 * 而 store 在**模块加载时**就要挂监听 —— 拿一个可能被 mock 掉的导出当事件名，
 * 会让「mock 少写了一个常量」变成一整份模块加载失败。事件名是数据，不是
 * 行为，它自己住着，谁都能安全地引。
 */

/** 「有人批完了」—— 挂在 `pmApi.reviewTask` 上（那是审批唯一的出口）。 */
export const PM_TASKS_REVIEWED = "acowork:pm-tasks-reviewed";
