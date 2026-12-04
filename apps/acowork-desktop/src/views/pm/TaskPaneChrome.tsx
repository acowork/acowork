/**
 * TaskPaneChrome — 任务面板头部里与「容器是谁」无关的两块：**状态计数**与
 * **卡片 / 列表切换**。
 *
 * 两个宿主共用同一份，而不是照着画第二套：
 * - `ProjectHeader`（项目头部：标题 inline-edit + 描述 + 这两块）；
 * - `MyTasksPane`（「我的待办」头部：我的名字 + 职位 + 这两块，没有新建按钮）。
 *
 * 计数从 `usePmBoardStore.tasks` 现算：store 里同一时刻只有一份数据，谁拥有
 * 那份数组谁就能算 —— 与看板列头的数字同源，切面板不会数字对不上。
 */

import { usePmBoardStore } from "../../stores/pm/boardStore";
import {
  COUNT_BADGE_BASE_CN,
  COUNT_BADGE_NEUTRAL_CN,
} from "../../components/common/sidebarCountBadge";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import type { PmViewMode } from "../../lib/pm-view-settings";

/**
 * 两个视图选项。图标与 `docs/prototypes/pm-list-view.html` 的
 * `.viewswitch` 一致（13px 描线），文案/提示走 i18n。
 */
const VIEW_OPTIONS: {
  key: PmViewMode;
  labelKey: string;
  hintKey: string;
  icon: React.ReactNode;
}[] = [
  {
    key: "board",
    labelKey: "pm.view.board",
    hintKey: "pm.view.boardHint",
    icon: (
      <svg viewBox="0 0 16 16" className="h-3.5 w-3.5 shrink-0" fill="none" stroke="currentColor" strokeWidth="1.4" aria-hidden="true">
        <rect x="1.8" y="2.4" width="3.4" height="11.2" rx="1" />
        <rect x="6.3" y="2.4" width="3.4" height="8" rx="1" />
        <rect x="10.8" y="2.4" width="3.4" height="5.4" rx="1" />
      </svg>
    ),
  },
  {
    key: "list",
    labelKey: "pm.view.list",
    hintKey: "pm.view.listHint",
    icon: (
      <svg viewBox="0 0 16 16" className="h-3.5 w-3.5 shrink-0" fill="none" stroke="currentColor" strokeWidth="1.4" aria-hidden="true">
        <path d="M2 4h12M2 8h12M2 12h8" />
      </svg>
    ),
  },
];

/** 状态计数行：总数 / 进行中 / 待审核（有才显示）/ 已完成。 */
export function TaskStats() {
  const { t } = useTranslation();
  const tasks = usePmBoardStore((s) => s.tasks);

  const total = tasks.length;
  const inProgress = tasks.filter((t) => t.status === "in_progress").length;
  const submitted = tasks.filter((t) => t.status === "submitted").length;
  const done = tasks.filter((t) => t.status === "done").length;

  // 数字用实底胶囊，跟看板列头（卡片标题栏）的数字同一种形状：同一个数字
  // 在不同面板里不该长得像两种东西。
  return (
    <div className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 text-11 text-text-tertiary ">
      <span className="flex items-center gap-1">
        {t("pm.statTotal")}:
        <strong className={COUNT_BADGE_NEUTRAL_CN}>{total}</strong>
      </span>
      <span className="flex items-center gap-1">
        {t("pm.board.inProgress")}:
        <strong className={COUNT_BADGE_NEUTRAL_CN}>{inProgress}</strong>
      </span>
      {submitted > 0 && (
        <span className="flex items-center gap-1 text-warning">
          {t("pm.board.submitted")}:
          <strong
            className={cn(
              COUNT_BADGE_BASE_CN,
              "bg-warning-surface-hover text-warning-quiet",
            )}
          >
            {submitted}
          </strong>
        </span>
      )}
      <span className="flex items-center gap-1">
        {t("pm.board.done")}:
        <strong className={COUNT_BADGE_NEUTRAL_CN}>{done}</strong>
      </span>
    </div>
  );
}

/** 卡片 / 列表切换。刻意不受离线门控：列表是纯读视图。 */
export function TaskViewSwitch({
  view,
  onChange,
}: {
  view: PmViewMode;
  onChange: (view: PmViewMode) => void;
}) {
  const { t } = useTranslation();
  return (
    <div
      role="group"
      aria-label={t("pm.view.ariaLabel")}
      className="control-surface mr-1 flex items-center gap-0.5 rounded-md border border-border-outer bg-panel-block p-0.5"
    >
      {VIEW_OPTIONS.map((opt) => {
        const active = view === opt.key;
        return (
          <button
            key={opt.key}
            type="button"
            aria-pressed={active}
            onClick={() => onChange(opt.key)}
            title={t(opt.hintKey)}
            className={cn(
              "control-surface flex h-6 items-center gap-1 rounded px-2 text-11 font-medium transition-colors",
              active
                ? "bg-page-bg text-text shadow-sm"
                : "text-text-tertiary hover:text-text",
            )}
          >
            {opt.icon}
            {t(opt.labelKey)}
          </button>
        );
      })}
    </div>
  );
}