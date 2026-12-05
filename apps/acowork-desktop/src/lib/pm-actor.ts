/**
 * 「我是谁」——PM 侧一切以当前人类身份为准的判定，都从这一个函数取值。
 *
 * local 模式下没有账号体系，PM 把操作者记为 `human` 哨兵（与
 * `lib/pm-api.ts` 的 `HUMAN_ACTOR` 同一个值）；多用户模式下就是当前账号的
 * `user_id` —— 它同时是 `task.assignee` 里用户的 instance id，也是容器的
 * owner（`owner_id ?? created_by`，服务端算），所以「指派给我的」与
 * 「该我审批的」用的是同一个身份。
 *
 * 单独成文件而不是塞进 `pm-my-todo.ts`：待办面板（我的待办 → 项目任务 /
 * 工作流任务）已经收进 dashboard，身份判定却同时被 dashboard 的「待我
 * 审批」卡片和别处引用 —— 留在一个按视图命名的文件里，下一个调用者就得先
 * 读懂那个视图的历史。
 */

export const LOCAL_ACTOR = "human";

/** 当前人类在 PM 里的身份 id。 */
export function myActorId(selfUserId: string | null | undefined): string {
  return selfUserId ?? LOCAL_ACTOR;
}
