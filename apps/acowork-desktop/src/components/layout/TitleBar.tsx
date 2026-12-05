import { Minus, Plus, Search, Square, X } from "lucide-react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { log } from "../../lib/logger";
import { useLayoutStore } from "../../stores/layoutStore";
import { useTranslation } from "../../i18n/useTranslation";
import { Tooltip } from "../common/Tooltip";
import { GatewaySwitcherMenu } from "./GatewaySwitcherMenu";
import { ConnectionStatusPill } from "./ConnectionStatusPill";
import { CraftInstallCapsule } from "./CraftInstallCapsule";
import { AppearanceMenu } from "./AppearanceMenu";
import { StatusPill } from "./StatusPill";
import { TopContextCapsule } from "./TopContextCapsule";
import type { NavView } from "../../lib/types";
import { cn } from "../../lib/utils";
import { toolbarIconButton } from "../../lib/ui-styles";

/**
 * Right-panel toggle — VS Code's "layout panel" glyph: one outer frame with
 * a tall pane on the right.
 *
 * State is carried by the small pane's *fill*, not an arrow:
 *   - open   → pane filled with the global accent colour, frame stroked
 *   - closed → pane hollow (frame colour), only the outer frame stroked
 * The glyph is drawn in both states rather than swapped between two icons so
 * the frame stays pixel-identical and the button never "jumps" on toggle.
 */
export function RightPanelIcon({ className, open }: { className?: string; open: boolean }) {
  return (
    <svg
      className={className}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.75"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {/* Outer frame */}
      <rect x="2.75" y="4" width="18.5" height="16" rx="2.5" />
      {/* Right pane — the only part that changes between states */}
      {open ? (
        <rect x="14.5" y="4" width="6.75" height="16" rx="2.5" fill="var(--color-accent)" stroke="var(--color-accent)" />
      ) : (
        <rect x="14.5" y="4" width="6.75" height="16" rx="2.5" />
      )}
      {/* Divider between main area and pane */}
      <path d="M14.5 4v16" />
    </svg>
  );
}

export function TitleBar({
  onOpenGatewaySettings,
  leftZoneWidth,
  rightZoneWidth,
  view,
}: {
  /** Title-bar gateway switcher's "Details" button jumps to SettingsPage
   *  with the Gateway tab focused. AppLayout owns currentView /
   *  settingsInitialTab so the callback originates there. */
  onOpenGatewaySettings?: () => void;
  /** The active NavView — the middle capsule names what the middle pane
   *  shows (bot / group / section). AppLayout owns currentView. */
  view?: NavView;
  /**
   * clean-style: paint the title bar in the same zone colours as the
   * panels below (left = nav-surface, centre = chat-body, right =
   * right-panel) so the bar merges into the flush shell instead of
   * reading as a separate chrome strip. Omit both for a full
   * nav-surface bar (settings / hosted-app).
   */
  leftZoneWidth?: number;
  rightZoneWidth?: number;
} = {}) {
  const isMacOS = navigator.platform.includes("Mac");
  const win = getCurrentWindow();
  const { t } = useTranslation();
  // Two stores, already the single source of truth for both actions:
  // ADR-081 search dialog and the chat view's right panel. Reading them here
  // (instead of taking props) keeps the toggle state correct for pm/doc when
  // they grow their own right panel off the same flag.
  const rightPanelCollapsed = useLayoutStore((s) => s.rightPanelCollapsed);
  const setRightPanelCollapsed = useLayoutStore((s) => s.setRightPanelCollapsed);
  // The left tree's Search / + pair lives here now; the palette itself is
  // still rendered by `AgentList`, so the request travels through the store.
  const setTreePalette = useLayoutStore((s) => s.setTreePalette);
  const zonePaint = leftZoneWidth != null;

  const handleMinimize = async () => {
    try {
      await win.minimize();
    } catch (error) {
      log.error("Failed to minimize:", error);
    }
  };

  const handleMaximize = async () => {
    try {
      await win.toggleMaximize();
    } catch (error) {
      log.error("Failed to toggle maximize:", error);
    }
  };

  const handleClose = async () => {
    try {
      await win.close();
    } catch (error) {
      log.error("Failed to close:", error);
    }
  };

  // On macOS, the native traffic lights provide close/minimize/maximize.
  // On Windows/Linux, we render custom buttons.
  //
  // `data-tauri-drag-region` enables native window dragging with zero JS
  // latency — Tauri's webview layer handles mousedown directly, so the
  // cursor stays anchored at the click point.  Double-click to maximize is
  // also handled natively by Tauri, replacing the previous setTimeout-based
  // workaround that caused a 250ms delay and cursor drift on macOS.
  //
  // The value MUST be "deep". A bare attribute means "only clicks on THIS
  // element drag" — and the bar's own children (the row that fills it, the
  // zone paint) sit on top of it, so every blank pixel of the title bar
  // was a dead zone: no drag, no double-click-to-maximize. "deep" makes the
  // whole subtree draggable; buttons still opt out, because Tauri's script
  // treats a clickable element as a drag blocker.
  return (
    <div
      data-tauri-drag-region="deep"
      // z-20: title-bar menus (Appearance / Gateway) paint below this bar
      // into the content area. Apps workbench keep-alive panes also use a
      // positioned z-index; at equal rank DOM order wins and Home covers
      // the open menu. Keep the whole title bar one rung above content.
      className="relative z-20 flex h-9 w-full shrink-0 select-none"
    >
      {/* Zone paint — same surface tokens as the panels under this bar so
          the title strip continues the left / centre / right flush shell
          instead of a flat chrome band. */}
      <div className="pointer-events-none absolute inset-0 flex" aria-hidden>
        {zonePaint ? (
          <>
            <div
              className="h-full shrink-0 bg-nav-surface"
              style={{ width: leftZoneWidth }}
            />
            <div className="h-full min-w-0 flex-1 bg-chat-body" />
            {rightZoneWidth != null && rightZoneWidth > 0 && (
              <div
                className="h-full shrink-0 bg-right-panel"
                style={{ width: rightZoneWidth }}
              />
            )}
          </>
        ) : (
          <div className="h-full w-full bg-nav-surface" />
        )}
      </div>

      {/* Middle zone: the capsule naming what the middle pane shows. It is
          ABSOLUTELY positioned over the zone-paint's centre band (left nav
          edge → right panel edge) instead of being a second flex child: the
          content row is `justify-end` over ONE child, so an extra child
          would push into the anchored toggle cluster instead of occupying
          this pane's centre. */}
      {zonePaint && view && (
        <div
          className="pointer-events-none absolute inset-y-0 flex items-center justify-center"
          style={{ left: leftZoneWidth, right: rightZoneWidth ?? 0 }}
        >
          <TopContextCapsule view={view} />
        </div>
      )}

      {/* Left zone: the left tree's Search / + pair. It used to be the
          wordmark's row inside the tree itself, which cost the L1 roots a
          whole header row; the tree's own actions now sit at the edge of
          the tree's column, and the roots start directly under the bar.

          Absolutely positioned for the same reason the middle capsule is:
          the content row below carries "everything clickable", so a second
          flex child would shove that cluster instead of pinning itself to
          this column's right edge. Buttons are right-aligned
          (`justify-end`) — the user's eye already tracks that edge in the
          rows underneath. */}
      {zonePaint && leftZoneWidth != null && (
        <div
          data-testid="titlebar-tree-actions"
          // z-10: the content row below is a positioned sibling that
          // covers the whole bar, so without a rank of its own this
          // cluster would paint (and hit-test) underneath it.
          className="absolute inset-y-0 left-0 z-10 flex items-center justify-end gap-1 pr-3"
          style={{ width: leftZoneWidth }}
          onMouseDown={(e) => e.stopPropagation()}
        >
          <button
            type="button"
            className={cn(toolbarIconButton, "h-[26px] w-[26px] rounded-full text-text-primary hover:text-text-primary")}
            title={t("agentList.searchPlaceholder")}
            aria-label={t("agentList.searchPlaceholder")}
            onClick={() => setTreePalette({ open: true, mode: "search" })}
          >
            <Search className="h-3.5 w-3.5" />
          </button>
          <button
            type="button"
            className={cn(toolbarIconButton, "h-[26px] w-[26px] rounded-full text-text-primary hover:text-text-primary")}
            title={t("agentList.ariaLabelAddAgent")}
            aria-label={t("agentList.ariaLabelAddAgent")}
            onClick={() => setTreePalette({ open: true, mode: "create" })}
          >
            <Plus className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      {/* The toggles are the ONLY flex child left, so the row is
          `justify-end`: under `justify-between` a lone child sits at the
          start and the whole cluster would jump to the window's left edge.
          `pl-*` still clears the macOS traffic lights / the tree actions. */}
      <div
        data-testid="titlebar-row"
        className={`relative flex h-full w-full items-center justify-end ${
          isMacOS ? "pl-[80px]" : "pl-3"
        }`}
      >

      {/* Right: one cluster — app toggles + window controls.
          The toggles are RIGHT-ALIGNED, never centred. They are the row's
          only flex child now that the wordmark and the tree's actions are
          absolutely positioned, so the row is `justify-end` and nothing
          can drift centre. An earlier revision of the gateway merge split
          the toggles and the window buttons into two sibling groups to get
          the toggles onto macOS, and with `justify-between` over three
          children that put the toggles dead centre of the title bar — a
          louder mistake than the one it was fixing. One child is the count
          this row carries: everything clickable, right-aligned.

          A right-aligned cluster also survives the outage pill, which
          grows the first toggle from 32px to ~140px. Centred, every
          outage would shove the whole row sideways; right-aligned, only
          the cluster's left edge moves, and the row stays anchored to
          the window controls the eye already tracks.

          The toggles are OUTSIDE the `!isMacOS` guard on purpose — only
          the window controls (which macOS draws natively as traffic
          lights) are platform-conditional. The Gateway button carries
          the outage pill, so hiding it on macOS would leave an outage
          signal with no way to act on it, while Windows had both. */}
      <div
        className="flex items-center gap-1"
        onMouseDown={(e) => e.stopPropagation()}
      >
        {/* MQTT/agent liveness + its Connect/Reconnect action. It used to be a
            full-width amber strip inside the chat composer, where it pushed the
            text field down on every reconnect.
            It goes FIRST in the cluster, left of the Gateway glyph, on purpose:
            the cluster is right-anchored, so a new sibling at the left edge
            grows the row leftward and leaves every existing icon where the eye
            already knows it. Inserted after the glyph it would shove the whole
            cluster sideways for as long as the pill is up. */}
        <ConnectionStatusPill />
        {/* Craft install running in the background — left of the Gateway
            glyph so the cluster grows leftward and existing icons stay put. */}
        <CraftInstallCapsule />
        <GatewaySwitcherMenu onOpenGatewaySettings={onOpenGatewaySettings} />
        {/* Transient status message (Gateway outage / MQTT loss / debug
            output). It sits next to the Gateway outage pill so both read as
            one family of "something is wrong with the connection" markers
            in the same corner of the title bar. */}
        <StatusPill />
        {/* Appearance quick-settings — theme mode + accent color, next to
            the Gateway switcher so the two popovers share one visual
            language in the title bar's right cluster. */}
        <AppearanceMenu />
        <Tooltip
          content={rightPanelCollapsed ? t("titleBar.expandRightPanel") : t("titleBar.collapseRightPanel")}
          position="bottom"
        >
          <button
            // `mr-2` is the ONLY thing separating the app toggles from the
            // OS chrome — it must stay on the last toggle, not on the
            // window-controls group, or the two clusters fuse back into
            // one row of undifferentiated buttons.
            className="mr-2 fixed-radius flex h-8 w-8 items-center justify-center rounded text-text-secondary hover:bg-[var(--color-accent)]/10  dark:hover:bg-[var(--color-accent)]/15"
            onClick={() => setRightPanelCollapsed((prev) => !prev)}
            aria-pressed={!rightPanelCollapsed}
            aria-label={rightPanelCollapsed ? t("titleBar.expandRightPanel") : t("titleBar.collapseRightPanel")}
          >
            {rightPanelCollapsed ? (
              <RightPanelIcon className="h-3.5 w-3.5" open={false} />
            ) : (
              <RightPanelIcon className="h-3.5 w-3.5" open={true} />
            )}
          </button>
        </Tooltip>

        {!isMacOS && (
          <>
            <button
              className="fixed-radius flex h-8 w-8 items-center justify-center rounded text-text-secondary hover:bg-[var(--color-accent)]/10  dark:hover:bg-[var(--color-accent)]/15"
              onClick={handleMinimize}
            >
              <Minus className="h-3.5 w-3.5" />
            </button>
            <button
              className="fixed-radius flex h-8 w-8 items-center justify-center rounded text-text-secondary hover:bg-[var(--color-accent)]/10  dark:hover:bg-[var(--color-accent)]/15"
              onClick={handleMaximize}
            >
              <Square className="h-3 w-3" />
            </button>
            <button
              className="fixed-radius flex h-8 w-8 items-center justify-center rounded text-text-secondary hover:bg-danger-solid hover:text-white "
              onClick={handleClose}
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </>
        )}
      </div>
      </div>
    </div>
  );
}
