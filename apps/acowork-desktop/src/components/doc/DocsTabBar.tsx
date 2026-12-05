/**
 * Docs workbench tab strip — permanent Home + one tab per open file.
 * Same interaction grammar as AppsTabBar (Home + open apps).
 * Home = docs library landing / folder browser (not a closable file tab).
 */
import { X } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { ScrollableTabBar } from "../common/ScrollableTabBar";
import { TabItem } from "../common/tab";
import { Tooltip } from "../common/Tooltip";

export interface DocsTabBarProps {
  explorerActive: boolean;
  openTabs: Array<{ id: string; label: string; dirty?: boolean }>;
  focusedTabId: string | null;
  onSelectExplorer: () => void;
  onSelectTab: (docId: string) => void;
  onCloseTab: (docId: string) => void;
}

export function DocsTabBar({
  explorerActive,
  openTabs,
  focusedTabId,
  onSelectExplorer,
  onSelectTab,
  onCloseTab,
}: DocsTabBarProps) {
  const { t } = useTranslation();
  return (
    <div
      className="flex min-h-[var(--ui-list-header-h)] shrink-0 select-none items-center gap-0.5 border-b border-border-divider px-[var(--tab-px)]"
      data-testid="docs-tab-bar"
    >
      <ScrollableTabBar
        activeItemSelector={
          explorerActive
            ? '[data-docs-tab="explorer"]'
            : focusedTabId
              ? `[data-docs-tab="${focusedTabId}"]`
              : undefined
        }
        activeItemId={explorerActive ? "explorer" : focusedTabId ?? undefined}
      >
        <TabItem
          data-docs-tab="explorer"
          active={explorerActive}
          onClick={onSelectExplorer}
        >
          <span
            className={cn(
              "min-w-0 flex-1 truncate text-[length:var(--tab-font-size)] leading-[var(--tab-line-height)]",
              explorerActive && "text-text-secondary",
            )}
          >
            {t("doc.explorerTab")}
          </span>
        </TabItem>
        {openTabs.map((tab) => {
          const active = !explorerActive && focusedTabId === tab.id;
          return (
            <TabItem
              key={tab.id}
              data-docs-tab={tab.id}
              active={active}
              onClick={() => onSelectTab(tab.id)}
            >
              <span
                className={cn(
                  "min-w-0 flex-1 truncate text-[length:var(--tab-font-size)] leading-[var(--tab-line-height)]",
                  active && "text-text-secondary",
                )}
              >
                {tab.dirty ? `• ${tab.label}` : tab.label}
              </span>
              <Tooltip content={t("doc.closeFileTab")} variant="plain">
                <button
                  type="button"
                  aria-label={t("doc.closeFileTab")}
                  onClick={(e) => {
                    e.stopPropagation();
                    onCloseTab(tab.id);
                  }}
                  className={cn(
                    "shrink-0 rounded p-0.5 transition-opacity",
                    active
                      ? "opacity-60 hover:bg-[var(--color-accent)]/10 hover:opacity-100"
                      : "opacity-0 group-hover:opacity-60 hover:!opacity-100 hover:bg-[var(--color-accent)]/10",
                  )}
                >
                  <X className="h-3 w-3" />
                </button>
              </Tooltip>
            </TabItem>
          );
        })}
      </ScrollableTabBar>
    </div>
  );
}
