import { Minus, Plus, Search, Square, X } from "lucide-react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { log } from "../../lib/logger";
import { useLayoutStore } from "../../stores/layoutStore";
import { useTranslation } from "../../i18n/useTranslation";
import { ConnectionStatusPill } from "./ConnectionStatusPill";
import { CraftInstallCapsule } from "./CraftInstallCapsule";
import { StatusPill } from "./StatusPill";
import { GatewayOutagePill } from "./GatewayOutagePill";
import { TopContextCapsule } from "./TopContextCapsule";
import { RenderHealthCapsule } from "./RenderHealthCapsule";
import type { NavView } from "../../lib/types";
import { cn } from "../../lib/utils";
import { toolbarIconButton } from "../../lib/ui-styles";

export function TitleBar({
  leftZoneWidth,
  rightZoneWidth,
  view,
}: {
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
          this pane's centre.

          z-10: the content row below is a positioned sibling covering the
          whole bar, so without a rank of its own this layer would paint under
          it — fine while the capsule was display-only, wrong now that the bot
          capsule is a button (its clicks would hit the row). The layer stays
          `pointer-events-none`; the button opts itself back in. */}
      {zonePaint && view && (
        <div
          className="pointer-events-none absolute inset-y-0 z-10 flex items-center justify-center"
          style={{ left: leftZoneWidth, right: rightZoneWidth ?? 0 }}
        >
          <TopContextCapsule view={view} />
        </div>
      )}

      {/* Render-health capsule — left edge of the middle zone, the spot the
          user pointed at. DEBUG BUILDS ONLY, and it renders nothing until
          the monitor is switched on (Settings → General → Log setup).

          The layer is pointer-events-none like the capsule layer above (the
          bar's own row carries "everything clickable" and must keep its
          drag region); the pill opts itself back in for its tooltip. */}
      {zonePaint && (
        <div
          className="pointer-events-none absolute inset-y-0 z-10 flex items-center pl-3"
          style={{ left: leftZoneWidth }}
        >
          {import.meta.env.DEV ? <RenderHealthCapsule /> : null}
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
            className={cn(toolbarIconButton, "h-8 w-8 rounded-full text-text-primary hover:text-text-primary")}
            title={t("agentList.searchPlaceholder")}
            aria-label={t("agentList.searchPlaceholder")}
            onClick={() => setTreePalette({ open: true, mode: "search" })}
          >
            <Search className="h-3.5 w-3.5" />
          </button>
          <button
            type="button"
            className={cn(toolbarIconButton, "h-8 w-8 rounded-full text-text-primary hover:text-text-primary")}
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
        {/* Gateway unreachable — the outage signal that used to ride on the
            gateway switcher icon. Visible on every view, gone the moment
            the server answers again. */}
        <GatewayOutagePill />
        {/* Craft install running in the background — left of the Gateway
            glyph so the cluster grows leftward and existing icons stay put. */}
        <CraftInstallCapsule />
        {/* The gateway switcher and the appearance menu are NOT here any
            more: both moved into the sidebar account menu as two nested
            pages, which keeps the window chrome down to signals and OS
            buttons. */}
        {/* Transient status message (Gateway outage / MQTT loss / debug
            output). It sits next to the Gateway outage pill so both read as
            one family of "something is wrong with the connection" markers
            in the same corner of the title bar. */}
        <StatusPill />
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
