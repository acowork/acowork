/**
 * MyTasksPane — 「我的待办」右侧面板：指派给我的任务。
 *
 * 两个条目共用这一份：`kind="project"`（项目任务）/ `kind="workflow"`
 * （工作流节点任务）。分类是**作用域**的一部分（`assigneeScope(id, kind)`），
 * 不是渲染层的过滤谓词 —— 所以 `columnRoots` / 拖动 / 分页 / 审核全部原样
 * 复用。
 *
 * 布局与项目面板一致（这是刻意的）：头部同样是「图标 + 标题 + 副标题 + 状态
 * 计数 + 卡片/列表切换」，主体同样在看板与列表之间切。差别只有两处：
 * - 头部是**我**（名字 + 职位），不是容器 —— 待办没有容器；
 * - 没有「新建任务」：跨容器新建说不清建到哪个项目里，所以不摆那颗按钮，
 *   列表视图的行内新建行也一并关掉（`canCreate={false}`）。
 *
 * 视图偏好存 localStorage（`acowork-pm-todo-view:<kind>`）：项目面板存在
 * 项目 metadata 里，待办没有可写的容器，本地存一份就够，不新增服务端字段。
 *
 * 拖拽改的是任务自身的 status（`boardStore.moveTask` → PATCH /tasks/:id），
 * 与项目看板走同一条路径，所以工作流节点任务也照样能拖动；工作流 run 的推进
 * 本来就按节点任务状态派生，人工拖 = 人工推进该节点。
 */

import { useCallback, useEffect, useMemo, useState } from "react";
import { assigneeScope, sameScope, usePmBoardStore } from "../../stores/pm/boardStore";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import { useUserProfileStore } from "../../stores/userProfileStore";
import { DEFAULT_BOARD_PAGE_SIZE } from "../../lib/pm-board-settings";
import { DEFAULT_PM_LIST_PAGE_SIZE, type PmViewMode } from "../../lib/pm-view-settings";
import {
  DEFAULT_PM_LIST_COLUMNS,
  type PmListColumnKey,
} from "../../lib/pm-list-columns";
import { myTodoAssignee, taskOrigin } from "../../lib/pm-my-todo";
import { DefaultIcon } from "../../components/common/ProjectAvatar";
import { CAPSULE_PANE_CN } from "../../components/common/capsule";
import { cn } from "../../lib/utils";
import { useTranslation } from "../../i18n/useTranslation";
import { useSelfAccount, unionMembers } from "./pmMembers";
import { KanbanBoard } from "./KanbanBoard";
import { TaskListView } from "./TaskListView";
import { TaskStats, TaskViewSwitch } from "./TaskPaneChrome";

const VIEW_STORAGE_PREFIX = "acowork-pm-todo-view:";

/**
 * 待办列表的列：默认那 5 列 + `origin`。
 *
 * 待办是**跨容器**的，一张卡不说清属于哪个项目 / 哪条工作流就没法干活；项目
 * 自己的列表不需要这一列（容器就是它自己），所以 `origin` 在注册表里
 * `defaultVisible: false`，只有这里显式加进来。
 */
const TODO_LIST_COLUMNS: PmListColumnKey[] = [...DEFAULT_PM_LIST_COLUMNS, "origin"];

function readStoredView(kind: "project" | "workflow"): PmViewMode {
  try {
    return window.localStorage.getItem(VIEW_STORAGE_PREFIX + kind) === "list"
      ? "list"
      : "board";
  } catch {
    // 隐私模式 / 存储被禁：退回默认视图，不影响功能。
    return "board";
  }
}

export function MyTasksPane({
  kind,
  onOpenTask,
}: {
  kind: "project" | "workflow";
  onOpenTask: (taskId: string) => void;
}) {
  const { t } = useTranslation();
  const self = useSelfAccount();
  const localProfile = useUserProfileStore((s) => s.profile);
  const selfId = myTodoAssignee(self?.user_id);
  // 名字 / 职位：多用户模式取账号字段，local 模式只有本地资料（没职位）。
  const selfName = self?.display_name || localProfile?.displayName || "";
  const selfRole = self?.occupation || null;

  const loadAssigned = usePmBoardStore((s) => s.loadAssigned);
  const scope = usePmBoardStore((s) => s.scope);

  const projects = usePmProjectStore((s) => s.projects);
  const workflows = usePmWorkflowStore((s) => s.workflows);
  // 跨容器视图要一份并集名单：下一张卡可能属于另一个项目 / 工作流。
  const roster = useMemo(
    () => unionMembers(kind === "project" ? projects : workflows),
    [kind, projects, workflows],
  );

  // 列表视图的「归属」列：同一份 projects / workflows 索引，与卡片徽章同源。
  const originOf = useCallback(
    (task: { project_id?: string | null; workflow_id?: string | null }) =>
      taskOrigin(task, projects, workflows),
    [projects, workflows],
  );

  const [view, setView] = useState<PmViewMode>(() => readStoredView(kind));
  const changeView = useCallback(
    (next: PmViewMode) => {
      setView(next);
      try {
        window.localStorage.setItem(VIEW_STORAGE_PREFIX + kind, next);
      } catch {
        // 同上：存不住就只在本次会话生效。
      }
    },
    [kind],
  );

  useEffect(() => {
    void loadAssigned(selfId, { taskKind: kind });
  }, [selfId, kind, loadAssigned]);

  const label = kind === "workflow" ? t("pm.myTodoWorkflows") : t("pm.myTodoProjects");
  // 换作用域的那一帧不画任务：否则上一个看板的任务会先在这里闪一下
  // （与 `TasksColumnFlow` 的 `ready` 同一条约定）。
  const ready = sameScope(scope, assigneeScope(selfId, kind));

  return (
    <main className={cn(CAPSULE_PANE_CN, "min-w-0 flex-1 bg-page-bg")}>
      <header className="shrink-0 border-b border-border-divider px-4 py-3">
        <div className="flex items-start justify-between gap-3">
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-2">
              {/* 图标与项目 / 工作流自己的默认图标同一张 artwork，不是另画的
                  一套图标 —— 同一个东西在列表和面板里得长一个样。 */}
              <DefaultIcon scope={kind} size={22} className="shrink-0" />
              <h2 className="min-w-0 truncate text-base font-semibold text-text">
                {selfName || label}
              </h2>
            </div>
            {selfRole && (
              <p className="mt-1 line-clamp-1 text-xs text-text-tertiary">{selfRole}</p>
            )}
            <TaskStats />
          </div>
          <div className="flex shrink-0 items-center gap-1">
            <TaskViewSwitch view={view} onChange={changeView} />
          </div>
        </div>
      </header>

      {/* 列表视图自带胶囊外壳（与项目面板同一条安排：看板留白在 KanbanBoard
          里，列表的在 ProjectBoard / 这里的通栏上），两边贴到窗口边缘的间距
          才是同一个数。 */}
      <div className={cn("min-h-0 flex-1", view === "list" && "p-3")}>
        {!ready ? (
          <p role="status" className="p-4 text-xs text-text-tertiary">
            {t("pm.board.loading")}
          </p>
        ) : view === "list" ? (
          <TaskListView
            // 行内新建已关闭（`canCreate=false`），这里的 id 只是作用域身份。
            projectId={selfId}
            roster={roster}
            canCreate={false}
            originOf={originOf}
            columns={TODO_LIST_COLUMNS}
            // 待办没有容器 metadata 可写：列配置 / 每页行数按默认走，改不动。
            onColumnsChange={() => {}}
            pageSize={DEFAULT_PM_LIST_PAGE_SIZE}
            onPageSizeChange={() => {}}
            onOpenTask={onOpenTask}
          />
        ) : (
          <KanbanBoard
            // key 带上类别：两个条目各有各的页码（列的重建由这个 key 触发）。
            projectId={`${selfId}:${kind}`}
            scopeLabel={label}
            pageSize={DEFAULT_BOARD_PAGE_SIZE}
            onOpenTask={onOpenTask}
          />
        )}
      </div>
    </main>
  );
}