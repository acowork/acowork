/**
 * Apps workbench tab strip — permanent Home + one tab per keep-alive app.
 *
 * Replaces the left-tree per-app list as the open/switch/close surface.
 * Same app id is never duplicated (pool is already a singleton set).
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

export interface AppsTabBarProps {
  /** Home (gallery / installed shelves) is the focused surface. */
  homeActive: boolean;
  /** Open hosted apps in mount order. */
  openApps: AppDto[];
  /** Focused app id when an app tab is active. */
  focusedAppId: string | null;
  galleryIcons?: Readonly<Record<string, string | null | undefined>>;
  localIcons?: Readonly<Record<string, string | null | undefined>>;
  onSelectHome: () => void;
  onSelectApp: (appId: string) => void;
  onCloseApp: (appId: string) => void;
}

export function AppsTabBar({
  homeActive,
  openApps,
  focusedAppId,
  galleryIcons,
  localIcons,
  onSelectHome,
  onSelectApp,
  onCloseApp,
}: AppsTabBarProps) {
  const { t } = useTranslation();
  return (
    <div
      className="flex min-h-[var(--ui-list-header-h)] shrink-0 select-none items-center gap-0.5 border-b border-border-divider px-[var(--tab-px)]"
      data-testid="apps-tab-bar"
    >
      <ScrollableTabBar
        activeItemSelector={
          homeActive
            ? '[data-apps-tab="home"]'
            : focusedAppId
              ? `[data-apps-tab="${focusedAppId}"]`
              : undefined
        }
        activeItemId={homeActive ? "home" : focusedAppId ?? undefined}
      >
        <TabItem
          data-apps-tab="home"
          active={homeActive}
          onClick={onSelectHome}
        >
          <span
            className={cn(
              "min-w-0 flex-1 truncate text-[length:var(--tab-font-size)] leading-[var(--tab-line-height)]",
              homeActive && "text-text-secondary",
            )}
          >
            {t("extensions.homeTab")}
          </span>
        </TabItem>
        {openApps.map((app) => {
          const active = !homeActive && focusedAppId === app.id;
          const iconSrc = hostedAppIconSrc(app, galleryIcons, localIcons);
          return (
            <TabItem
              key={app.id}
              data-apps-tab={app.id}
              active={active}
              onClick={() => onSelectApp(app.id)}
            >
              <span className="flex h-3.5 w-3.5 shrink-0 items-center justify-center overflow-hidden rounded-sm">
                {iconSrc ? (
                  <RemoteArtwork
                    src={iconSrc}
                    className="h-full w-full object-cover"
                    fallback={
                      <span className="text-[9px] font-semibold text-text-tertiary">
                        {hostedAppLetter(app)}
                      </span>
                    }
                  />
                ) : (
                  <span className="text-[9px] font-semibold text-text-tertiary">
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
    </div>
  );
}
