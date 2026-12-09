/**
 * Global Docs+Apps tab strip: Docs | Apps | open files | open apps.
 *
 * One strip for both sections so opening a craft file from Docs does not
 * feel like leaving Docs for a different chrome — only the focused pane
 * changes.
 */
import { X } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import type { AppDto } from "../../lib/apps-api";
import { hostedAppIconSrc, hostedAppLetter } from "../../lib/hostedNavApps";
import { ScrollableTabBar } from "../common/ScrollableTabBar";
import { TabItem } from "../common/tab";
import { RemoteArtwork } from "../common/RemoteArtwork";
import { Tooltip } from "../common/Tooltip";
import {
  FilledSettingsIcon,
  OutlineSettingsIcon,
} from "../common/SettingsIcon";

export type GlobalWorkbenchFocus =
  | { kind: "docs" }
  | { kind: "apps" }
  | { kind: "file"; id: string }
  | { kind: "app"; id: string };

export interface GlobalWorkbenchTabBarProps {
  focus: GlobalWorkbenchFocus;
  openFiles: Array<{ id: string; label: string; dirty?: boolean }>;
  openApps: AppDto[];
  galleryIcons?: Readonly<Record<string, string | null | undefined>>;
  localIcons?: Readonly<Record<string, string | null | undefined>>;
  /** Doc Settings right pane pinned open. */
  panelOpen?: boolean;
  onTogglePanel?: () => void;
  onSelectDocs: () => void;
  onSelectApps: () => void;
  onSelectFile: (docId: string) => void;
  onSelectApp: (appId: string) => void;
  onCloseFile: (docId: string) => void;
  onCloseApp: (appId: string) => void;
}

function focusKey(focus: GlobalWorkbenchFocus): string {
  if (focus.kind === "docs") return "docs";
  if (focus.kind === "apps") return "apps";
  if (focus.kind === "file") return `file:${focus.id}`;
  return `app:${focus.id}`;
}

export function GlobalWorkbenchTabBar({
  focus,
  openFiles,
  openApps,
  galleryIcons,
  localIcons,
  panelOpen = false,
  onTogglePanel,
  onSelectDocs,
  onSelectApps,
  onSelectFile,
  onSelectApp,
  onCloseFile,
  onCloseApp,
}: GlobalWorkbenchTabBarProps) {
  const { t } = useTranslation();
  const activeId = focusKey(focus);

  return (
    <div
      // Same band as DocSettingsPanel / PmSettingsPanel (`--ui-list-header-h`)
      // so the hairline meets the right pane header — not the chat
      // `SessionTabBar` strip (`pt-[5px]` + tab + its own border), which is
      // sized to line up with the file pane's strip, in a different column.
      className="flex min-h-[var(--ui-list-header-h)] shrink-0 select-none items-center gap-0.5 border-b border-border-divider px-[var(--tab-px)]"
      data-testid="global-workbench-tab-bar"
    >
      <ScrollableTabBar
        activeItemSelector={`[data-gw-tab="${activeId}"]`}
        activeItemId={activeId}
      >
        <TabItem
          data-gw-tab="docs"
          active={focus.kind === "docs"}
          onClick={onSelectDocs}
        >
          <span
            className={cn(
              "min-w-0 flex-1 truncate text-[length:var(--tab-font-size)] leading-[var(--tab-line-height)]",
              focus.kind === "docs" && "text-text-secondary",
            )}
          >
            {t("workbench.docsTab")}
          </span>
        </TabItem>

        <TabItem
          data-gw-tab="apps"
          active={focus.kind === "apps"}
          onClick={onSelectApps}
        >
          <span
            className={cn(
              "min-w-0 flex-1 truncate text-[length:var(--tab-font-size)] leading-[var(--tab-line-height)]",
              focus.kind === "apps" && "text-text-secondary",
            )}
          >
            {t("workbench.appsTab")}
          </span>
        </TabItem>

        {openFiles.map((tab) => {
          const active = focus.kind === "file" && focus.id === tab.id;
          return (
            <TabItem
              key={`file:${tab.id}`}
              data-gw-tab={`file:${tab.id}`}
              active={active}
              onClick={() => onSelectFile(tab.id)}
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
                    onCloseFile(tab.id);
                  }}
                  className={cn(
                    // Always occupy close-btn width — `hidden`→`flex` on hover
                    // used to widen the tab and jump neighbors.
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

        {openApps.map((app) => {
          const active = focus.kind === "app" && focus.id === app.id;
          const iconSrc = hostedAppIconSrc(app, galleryIcons, localIcons);
          return (
            <TabItem
              key={`app:${app.id}`}
              data-gw-tab={`app:${app.id}`}
              active={active}
              onClick={() => onSelectApp(app.id)}
            >
              <span className="flex h-3.5 w-3.5 shrink-0 items-center justify-center overflow-hidden rounded-sm">
                {iconSrc ? (
                  <RemoteArtwork
                    src={iconSrc}
                    className="h-full w-full object-cover"
                    fallback={
                      <span className="text-9 font-semibold text-text-tertiary">
                        {hostedAppLetter(app)}
                      </span>
                    }
                  />
                ) : (
                  <span className="text-9 font-semibold text-text-tertiary">
                    {hostedAppLetter(app)}
                  </span>
                )}
              </span>
              <span
                className={cn(
                  "min-w-0 flex-1 truncate text-[length:var(--tab-font-size)] leading-[var(--tab-line-height)]",
                  active && "text-text-secondary",
                )}
              >
                {app.nav_label || app.name || app.id}
              </span>
              <Tooltip content={t("extensions.closeAppTab")} variant="plain">
                <button
                  type="button"
                  aria-label={t("extensions.closeAppTab")}
                  onClick={(e) => {
                    e.stopPropagation();
                    onCloseApp(app.id);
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

      {onTogglePanel && (
        <Tooltip
          content={
            panelOpen
              ? t("titleBar.collapseRightPanel")
              : t("doc.settingsPanel.title")
          }
          variant="plain"
        >
          <button
            type="button"
            data-testid="global-workbench-panel-toggle"
            aria-pressed={panelOpen}
            aria-label={
              panelOpen
                ? t("titleBar.collapseRightPanel")
                : t("doc.settingsPanel.title")
            }
            onClick={onTogglePanel}
            className={cn(
              "mr-1 flex h-7 w-7 shrink-0 items-center justify-center rounded text-text-tertiary transition-colors",
              "hover:bg-[var(--color-accent)]/10 hover:text-text-secondary",
              panelOpen && "text-text-secondary",
            )}
          >
            {panelOpen ? (
              <FilledSettingsIcon className="h-3.5 w-3.5" />
            ) : (
              <OutlineSettingsIcon className="h-3.5 w-3.5" />
            )}
          </button>
        </Tooltip>
      )}
    </div>
  );
}
