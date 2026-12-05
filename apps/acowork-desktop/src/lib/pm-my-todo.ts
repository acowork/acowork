/**
 * 「这张卡属于哪个容器」的纯派生。
 *
 * 项目任务（`project_id`）和工作流节点任务（`workflow_id`，二者是同一个 Task
 * 实体，服务端一起返回）混排时，每张卡都得自己说明"这是哪个项目 / 哪条工作
 * 流的活"。派生放在这里而不是视图里：视图只负责画，测试直接钉这个函数。
 *
 * 「我是谁」不在这里 —— 那是审批清单等处的公共口径，见 `lib/pm-actor.ts`。
 */

/** 任务的容器类别：有 `workflow_id` 就是工作流节点任务，否则算项目任务。 */
export function todoTaskKind(task: {
  workflow_id?: string | null;
}): "project" | "workflow" {
  return task.workflow_id ? "workflow" : "project";
}

export interface TaskOrigin {
  kind: "project" | "workflow";
  label: string;
}

/**
 * 任务容器的显示名：工作流节点任务认 `workflow_id`，其余认 `project_id`。
 * 查不到（列表还没加载完 / 容器已删）返回 null —— 卡片宁可不画徽章，也不画
 * 一个 UUID。
 */
export function taskOrigin(
  task: { project_id?: string | null; workflow_id?: string | null },
  projects: ReadonlyArray<{ id: string; title: string }>,
  workflows: ReadonlyArray<{ id: string; title: string }>,
): TaskOrigin | null {
  if (task.workflow_id) {
    const w = workflows.find((x) => x.id === task.workflow_id);
    return w ? { kind: "workflow", label: w.title } : null;
  }
  const p = projects.find((x) => x.id === task.project_id);
  return p ? { kind: "project", label: p.title } : null;
}