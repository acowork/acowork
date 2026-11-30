/**
 * PmSegmentTabs — 项目 / 工作流分段，嵌在左侧列表胶囊内（搜索框下方、列表上方）。
 *
 * 不要做成整页顶栏：那会拆开「左侧列表胶囊 + 右侧内容」的既有布局语法。
 * 切换只换列表数据源与右侧面板，外壳几何不变。
 *
 * 选中态用列表行的选中语法（solid `accent-strong/90` + 白字，见
 * `SectionPane`）：`bg-surface` 在 `nav-surface` 上只亮一档，读不出「选中」。
 */

import { cn } from "../../lib/utils";
import { useTranslation } from "../../i18n/useTranslation";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";

export function PmSegmentTabs() {
  const { t } = useTranslation();
  const segment = usePmWorkflowStore((s) => s.segment);
  const setSegment = usePmWorkflowStore((s) => s.setSegment);

  const tabs = [
    { id: "projects" as const, label: t("pm.projects") },
    { id: "workflows" as const, label: t("pm.workflows") },
  ];

  return (
    <div
      className="flex shrink-0 items-center gap-1 border-b border-border-divider px-2 py-1.5"
      role="tablist"
      aria-label={tabs.map((tab) => tab.label).join(" / ")}
    >
      {tabs.map((tab) => (
        <button
          key={tab.id}
          type="button"
          role="tab"
          aria-selected={segment === tab.id}
          className={cn(
            "min-w-0 flex-1 truncate rounded-md px-2 py-1 text-xs transition-colors",
            segment === tab.id
              ? "bg-accent-strong/90 font-medium text-white"
              : "text-text-secondary hover:bg-[var(--color-accent)]/10 hover:text-text-primary dark:hover:bg-[var(--color-accent)]/15",
          )}
          onClick={() => setSegment(tab.id)}
        >
          {tab.label}
        </button>
      ))}
    </div>
  );
}