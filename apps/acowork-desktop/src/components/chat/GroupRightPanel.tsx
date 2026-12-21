/**
 * GroupRightPanel — 群聊右侧槽位（项目群 / 自建群 / 私聊）。
 *
 * 一个槽位、按群类型给不同的一组 tab，控件是 agent 右面板同款胶囊
 * （`CapsuleSegmented`，Workspace | Doc library | Tasks 那一颗）：
 *
 * - 项目群：setup | docs | tasks —— setup 是群信息页
 *   （成员 / 提示词 / 响应者，见 `GroupMembersPanel`），tasks 只显示本项目
 *   的任务（`GroupTasksPanel`）；
 * - 工作流群：setup | docs | workflows —— 容器 id 是 `w-…`，没有「本项目的
 *   任务」这回事，最后一格换成这个流程正在执行的那一轮节点
 *   （`GroupWorkflowPanel`）；
 * - 自建群（`user_group`）：setup | docs —— 没有项目就没有任务面；
 * - 私聊（`user_user`）：只有 docs —— 两个人之间没有群信息可管。
 *
 * 槽位几何（宽度 / 拖拽把手 / 折叠）在这里，三页正文各自仍是原来的组件：
 * 成员页和任务页都支持 `overlay`（填满宿主给的区域、不再画自己的把手），
 * 文档页就是 agent 右面板那一份 `DocTreeSidebar`。
 */
import { useState } from "react";
import { BookOpen, ListChecks, Workflow } from "lucide-react";
import { paneGutterClass, paneResizeHandleClass, paneResizeHitClass } from "../layout/layoutGeometry";
import { useActiveGroupProjectId, isWorkflowGroupId, useProjectGroupStore } from "../../stores/projectGroupStore";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { CAPSULE_PANE_CN } from "../common/capsule";
import { CapsuleSegmented } from "../common/CapsuleSegmented";
import { OutlineSettingsIcon } from "../common/SettingsIcon";
import { usePendingReviewCount } from "../layout/usePendingReviewCount";
import { GroupMembersPanel } from "./GroupMembersPanel";
import { GroupTasksPanel } from "./GroupTasksPanel";
import { GroupWorkflowPanel } from "./GroupWorkflowPanel";
import { DocTreeSidebar } from "../../views/doc/DocTreeSidebar";

type GroupTab = "setup" | "docs" | "tasks" | "workflows";

interface GroupRightPanelProps {
  width: number;
  onResizeStart?: (e: React.MouseEvent) => void;
}

export function GroupRightPanel({ width, onResizeStart }: GroupRightPanelProps) {
  const { t } = useTranslation();
  const kind = useProjectGroupStore((s) => {
    if (!s.activeGroupId) return null;
    const g =
      s.groups.find((x) => x.session_id === s.activeGroupId) ??
      s.dms.find((x) => x.session_id === s.activeGroupId);
    return g?.kind ?? null;
  });
  const projectId = useActiveGroupProjectId();
  // 任务状态红点：本项目里等人裁决的任务数，与 bot 那份同一个口径、同一个
  // hook。红点只在 Tasks 不是当前页时才有意义（当面已经画着那些卡片）。
  const pendingReview = usePendingReviewCount(null, projectId);
  const [picked, setPicked] = useState<GroupTab | null>(null);

  // 私聊只有 docs；自建群多一个 setup；项目群再加 tasks；工作流群（容器 id
  // 是 `w-…`）看的是这个流程正在跑的那一轮节点，不是项目任务，所以最后一格
  // 换成 workflows —— 那里没有「按项目罗列的任务」这回事。
  const tabs: GroupTab[] =
    kind === "user_user"
      ? ["docs"]
      : kind === "user_group"
        ? ["setup", "docs"]
        : isWorkflowGroupId(projectId)
          ? ["setup", "docs", "workflows"]
          : ["setup", "docs", "tasks"];
  // 没点过 tab 时落在「这个群此刻在发生什么」那一页：项目群看任务、工作流群
  // 看正在跑的那一轮、自建群 / 私聊看文档。setup（群信息）是低频页，不该是
  // 打开任何群的默认面。点过就听用户的。
  const homeTab: GroupTab =
    kind === "user_user" || kind === "user_group"
      ? "docs"
      : isWorkflowGroupId(projectId)
        ? "workflows"
        : "tasks";
  const tab: GroupTab = picked && tabs.includes(picked) ? picked : homeTab;

  return (
    <div className={cn("relative flex shrink-0 flex-col", paneGutterClass)} style={{ width }}>
      {onResizeStart && (
        <div className={paneResizeHandleClass} onMouseDown={onResizeStart}>
          <div className={paneResizeHitClass} />
        </div>
      )}

      <div className={cn(CAPSULE_PANE_CN, "flex-1 bg-right-panel")}>
        {/* `@container`: same squeeze as the workspace source strip — the pane
            floors at `MIN_RIGHT_WIDTH` (200px) but three pills need ~300px.
            Below 320px the labels drop to icons (title on hover). */}
        {tabs.length > 1 && (
          <div className="flex shrink-0 justify-center px-1.5 pt-1.5 @container">
            <CapsuleSegmented
              items={[
                { id: "setup" as const, label: t("rightPanel.setup"), Icon: OutlineSettingsIcon },
                { id: "docs" as const, label: t("workspace.explorer.sourceDocs"), Icon: BookOpen },
                { id: "tasks" as const, label: t("rightPanel.tasks"), Icon: ListChecks },
                { id: "workflows" as const, label: t("pm.workflows"), Icon: Workflow },
              ]
                .filter((item) => tabs.includes(item.id))
                .map(({ id, label, Icon }) => ({
                  key: id,
                  title: label,
                  label: (
                    <span className="inline-flex min-w-0 items-center gap-1">
                      <span className="hidden truncate @min-[320px]:inline-block">{label}</span>
                      {id === "tasks" && tab !== "tasks" && pendingReview > 0 && (
                        <span
                          aria-hidden
                          data-testid="group-tasks-review-dot"
                          className="h-1.5 w-1.5 shrink-0 rounded-full bg-[var(--color-destructive)]"
                        />
                      )}
                    </span>
                  ),
                  icon: <Icon className="h-3.5 w-3.5 shrink-0" aria-hidden />,
                  testId: `group-tab-${id}`,
                }))}
              value={tab}
              onChange={setPicked}
              ariaLabel={t("workspace.explorer.sourceLabel")}
              semantics="tab"
              size="md"
            />
          </div>
        )}

        <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
          {tab === "setup" && <GroupMembersPanel width={width} overlay />}
          {tab === "docs" && <DocTreeSidebar openInEditorPanel fillHeight />}
          {tab === "tasks" && <GroupTasksPanel width={width} overlay />}
          {tab === "workflows" && <GroupWorkflowPanel width={width} overlay />}
        </div>
      </div>
    </div>
  );
}
